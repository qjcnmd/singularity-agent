use super::request::LoadedPrefix;
use super::{Agent, AgentEvent, Result, TurnEvent};
use crate::message::tool_result_message;
use crate::tools::{DispatchedTool, ToolConcurrency, ToolExecution, error_result};
use model::ModelToolCall;
use protocol::BuiltinToolName;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Instant,
};
use tokio::{sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;

const MAX_PARALLEL_TOOLS: usize = 8;
const QUESTION_SKIP_MESSAGE: &str =
    "Skipped because ask_user_question was just answered; inspect the user's answer before continuing.";
const INPUT_SKIP_MESSAGE: &str =
    "Skipped. Review the preceding tool result and any new input before continuing.";
const BASH_YIELD_SKIP_MESSAGE: &str = "Skipped because an earlier bash command yielded to the background; wait for it to finish or inspect its status before continuing.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchBarrier {
    None,
    BashYielded,
    AwaitingModel,
    QuestionAnswered,
}

pub(super) fn select_next_ready_index<'a>(
    candidates: impl IntoIterator<Item = &'a ToolConcurrency>,
    in_flight: &[&ToolConcurrency],
) -> Option<usize> {
    let mut waiting: Vec<&ToolConcurrency> = Vec::new();
    for (index, conc) in candidates.into_iter().enumerate() {
        if in_flight.iter().all(|active| active.is_compatible_with(conc))
            && waiting.iter().all(|prev| prev.is_compatible_with(conc))
        {
            return Some(index);
        }
        if matches!(conc, ToolConcurrency::GlobalBarrier) {
            break;
        }
        waiting.push(conc);
    }
    None
}

#[cfg(test)]
pub(super) fn can_start_tool(
    next: &ToolConcurrency,
    in_flight: &HashMap<tokio::task::Id, (String, String, ToolConcurrency)>,
) -> bool {
    in_flight.values().all(|(_, _, active)| active.is_compatible_with(next))
}

fn skip_reason(
    concurrency: &ToolConcurrency,
    cancelled: bool,
    barrier: BatchBarrier,
) -> Option<&'static str> {
    if cancelled {
        return Some(crate::tools::ABORTED_MESSAGE);
    }
    match barrier {
        BatchBarrier::QuestionAnswered => Some(QUESTION_SKIP_MESSAGE),
        BatchBarrier::AwaitingModel => Some(INPUT_SKIP_MESSAGE),
        BatchBarrier::BashYielded if !concurrency.is_read_only() => Some(BASH_YIELD_SKIP_MESSAGE),
        _ => None,
    }
}

struct PendingTool {
    item_id: String,
    call: ModelToolCall,
    tool: std::result::Result<DispatchedTool, ToolExecution>,
    concurrency: ToolConcurrency,
}

async fn resolve_pending_concurrencies(
    items: Vec<(String, ModelToolCall, std::result::Result<DispatchedTool, ToolExecution>)>,
    cwd: std::path::PathBuf,
) -> VecDeque<PendingTool> {
    tokio::task::spawn_blocking(move || {
        items
            .into_iter()
            .map(|(item_id, call, tool)| {
                let concurrency = match &tool {
                    Ok(dispatched) => dispatched.concurrency(&cwd),
                    Err(_) => ToolConcurrency::Parallel,
                };
                PendingTool { item_id, call, tool, concurrency }
            })
            .collect()
    })
    .await
    .expect("tool concurrency precomputation completes while the runtime is running")
}

async fn refresh_pending_concurrencies(
    pending: VecDeque<PendingTool>,
    cwd: std::path::PathBuf,
) -> VecDeque<PendingTool> {
    if pending.is_empty() {
        return pending;
    }
    tokio::task::spawn_blocking(move || {
        let mut pending = pending;
        for item in &mut pending {
            if let Ok(dispatched) = &item.tool {
                item.concurrency = dispatched.concurrency(&cwd);
            }
        }
        pending
    })
    .await
    .expect("tool concurrency refresh completes while the runtime is running")
}

type WorkerOutput = (String, String, ToolExecution);

fn resolve_completed_worker(
    completed: Option<std::result::Result<(tokio::task::Id, WorkerOutput), tokio::task::JoinError>>,
    in_flight: &mut HashMap<tokio::task::Id, (String, String, ToolConcurrency)>,
) -> (WorkerOutput, bool) {
    match completed.expect("workers are running") {
        Ok((id, result)) => {
            let needs_refresh = in_flight.remove(&id).is_some_and(|(_, _, conc)| !conc.is_read_only());
            (result, needs_refresh)
        }
        Err(join_error) => {
            let (item_id, call_id, conc) =
                in_flight.remove(&join_error.id()).expect("in-flight tool worker tracked");
            tracing::error!(%item_id, %call_id, error = %join_error, "tool worker task failed");
            let message = if join_error.is_panic() {
                "tool execution failed: internal worker panic"
            } else {
                "tool execution failed: worker task cancelled"
            };
            ((item_id, call_id, error_result(message)), !conc.is_read_only())
        }
    }
}

impl Agent {
    pub(super) async fn dispatch_tools(
        &mut self,
        loaded: &LoadedPrefix,
        tool_calls: Vec<ModelToolCall>,
        assistant_result_entry_id: &str,
        length_truncated: bool,
        cancellation: &CancellationToken,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<()> {
        let (cwd, output_directory) = self
            .requests
            .handles
            .session
            .read_async(|data| (data.cwd().to_path_buf(), data.output_directory()))
            .await;
        let raw_pending: Vec<_> = tool_calls
            .into_iter()
            .enumerate()
            .map(|(index, call)| {
                let tool = if length_truncated {
                    Err(error_result(
                        "tool execution failed: model output was truncated before the tool call completed",
                    ))
                } else {
                    loaded.registry.preflight(&call.tool_name, &call.arguments)
                };
                (crate::session::tool_item_id(assistant_result_entry_id, index), call, tool)
            })
            .collect();
        let mut pending = resolve_pending_concurrencies(raw_pending, cwd.clone()).await;
        let mut workers = JoinSet::new();
        let mut in_flight: HashMap<tokio::task::Id, (String, String, ToolConcurrency)> = HashMap::new();
        let (progress, mut updates) = mpsc::channel::<(String, String)>(32);
        let signal = cancellation.child_token();
        let mut save_error = None;
        let mut barrier = BatchBarrier::None;
        loop {
            while save_error.is_none() && workers.len() < MAX_PARALLEL_TOOLS {
                let cancelled = signal.is_cancelled();
                let candidates = pending.iter().map(|candidate| {
                    if skip_reason(&candidate.concurrency, cancelled, barrier).is_some() {
                        &ToolConcurrency::Parallel
                    } else {
                        &candidate.concurrency
                    }
                });
                let active: Vec<_> = in_flight.values().map(|(_, _, conc)| conc).collect();
                let Some(index) = select_next_ready_index(candidates, &active) else {
                    break;
                };
                let PendingTool { item_id, call, tool, concurrency } =
                    pending.remove(index).expect("chosen pending tool exists");
                let todos = (BuiltinToolName::from_name(&call.tool_name) == Some(BuiltinToolName::Todo))
                    .then(|| protocol::TodoItem::parse_list(&call.arguments))
                    .flatten();
                on_event(AgentEvent::Turn(TurnEvent::ItemUpdated {
                    item: protocol::HistoryItem::Tool {
                        id: item_id.clone(),
                        name: call.tool_name,
                        args: call.arguments,
                        result: None,
                        status: protocol::ToolStatus::Running,
                        todos,
                    },
                }));
                let (next_concurrency, tool) = match skip_reason(&concurrency, cancelled, barrier) {
                    None => (concurrency, tool),
                    Some(reason) => (ToolConcurrency::Parallel, Err(error_result(reason))),
                };
                let worker = match tool {
                    Err(execution) if workers.is_empty() => {
                        if let Err(error) = self
                            .finish_tools_batch(vec![(item_id, call.tool_call_id, execution)], on_event)
                            .await
                        {
                            save_error = Some(error);
                            signal.cancel();
                        }
                        continue;
                    }
                    Ok(DispatchedTool::Collaboration(name, args)) => {
                        let started = Instant::now();
                        let mut execution = self.collaborate(name, args, loaded, &signal).await;
                        if name == BuiltinToolName::WaitAgent
                            || (name == BuiltinToolName::SendMessage && execution.is_error())
                        {
                            barrier = BatchBarrier::AwaitingModel;
                        }
                        execution.set_duration_ms(app_core::duration_millis(started.elapsed()));
                        if let Err(error) = self
                            .finish_tools_batch(vec![(item_id, call.tool_call_id, execution)], on_event)
                            .await
                        {
                            save_error = Some(error);
                            signal.cancel();
                        }
                        continue;
                    }
                    Ok(DispatchedTool::Control(args)) => {
                        let started = Instant::now();
                        let mut execution = self
                            .questions
                            .ask(
                                protocol::PendingQuestion {
                                    item_id: item_id.clone(),
                                    questions: args.questions,
                                },
                                &signal,
                                on_event,
                            )
                            .await;
                        execution.set_duration_ms(app_core::duration_millis(started.elapsed()));
                        if let Err(error) = self
                            .finish_tools_batch(vec![(item_id, call.tool_call_id, execution)], on_event)
                            .await
                        {
                            save_error = Some(error);
                            signal.cancel();
                        } else {
                            barrier = BatchBarrier::QuestionAnswered;
                        }
                        continue;
                    }
                    Ok(DispatchedTool::Worker(worker)) => Ok(worker),
                    Err(execution) => Err(execution),
                };
                let context = crate::tools::ToolContext {
                    cwd: cwd.clone(),
                    output_directory: output_directory.clone(),
                    output_budget: crate::tools::OutputBudget::Model,
                    signal: signal.clone(),
                    bash_tasks: Arc::clone(&self.requests.handles.bash_tasks),
                    file_reads: Arc::clone(&self.requests.handles.file_reads),
                };
                let progress = progress.clone();
                let tracked_item_id = item_id.clone();
                let tracked_call_id = call.tool_call_id.clone();
                let handle = workers.spawn(async move {
                    let started = Instant::now();
                    let execution = match worker {
                        Err(execution) => execution,
                        Ok(tool) => {
                            let id = item_id.clone();
                            let mut execution = tool
                                .execute(context, move |text| {
                                    let progress = progress.clone();
                                    let id = id.clone();
                                    async move {
                                        let _ = progress.send((id, text)).await;
                                    }
                                })
                                .await;
                            execution.set_duration_ms(app_core::duration_millis(started.elapsed()));
                            execution
                        }
                    };
                    (item_id, call.tool_call_id, execution)
                });
                in_flight.insert(handle.id(), (tracked_item_id, tracked_call_id, next_concurrency));
            }
            if workers.is_empty() {
                break;
            }
            let completed = loop {
                tokio::select! {
                    Some((item_id, partial_result)) = updates.recv() => {
                        on_event(AgentEvent::Turn(TurnEvent::ToolOutput { item_id, output: partial_result }));
                    }
                    completed = workers.join_next_with_id() => break completed,
                }
            };
            let mut finished_batch = Vec::with_capacity(1 + workers.len());
            let (first_done, mut needs_refresh) = resolve_completed_worker(completed, &mut in_flight);
            finished_batch.push(first_done);
            while let Some(next_done) = workers.try_join_next_with_id() {
                let (done, refresh) = resolve_completed_worker(Some(next_done), &mut in_flight);
                needs_refresh |= refresh;
                finished_batch.push(done);
            }
            while let Ok((item_id, partial_result)) = updates.try_recv() {
                on_event(AgentEvent::Turn(TurnEvent::ToolOutput { item_id, output: partial_result }));
            }
            if finished_batch.iter().any(|(_, _, exec)| exec.yielded_to_background()) {
                barrier = BatchBarrier::BashYielded;
            }
            if save_error.is_none()
                && let Err(error) = self.finish_tools_batch(finished_batch, on_event).await
            {
                save_error = Some(error);
                signal.cancel();
            }
            if needs_refresh && !pending.is_empty() {
                pending = refresh_pending_concurrencies(pending, cwd.clone()).await;
            }
        }
        save_error.map_or(Ok(()), Err)
    }

    async fn finish_tools_batch(
        &mut self,
        batch: Vec<WorkerOutput>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let mut prepared = Vec::with_capacity(batch.len());
        let mut all_images = Vec::new();
        let mut invalidate_prefix = false;
        for (item_id, call_id, execution) in batch {
            if execution.should_invalidate_prefix() {
                invalidate_prefix = true;
            }
            let (message, display, images) = tool_result_message(call_id, execution);
            let result = crate::message::public_tool_result(&message, display.as_ref())
                .expect("tool execution produces a tool result");
            all_images.extend(images);
            let entry = crate::session::SessionEntry::Message {
                id: item_id.clone(),
                timestamp: app_core::now_iso(),
                message,
                observation: None,
                display,
            };
            prepared.push((item_id, result, entry));
        }
        if invalidate_prefix {
            self.requests.invalidate_context(on_event);
        }
        let entries_to_save: Vec<_> = prepared.iter().map(|(_, _, e)| e.clone()).collect();
        let (version, summary) = self
            .requests
            .handles
            .session
            .write_async(move |manager| {
                let staged =
                    crate::image::StagedImages::stage(&manager.data().image_directory(), &all_images)?;
                manager.append_entries(entries_to_save)?;
                staged.commit();
                Ok(manager.data().summary_snapshot())
            })
            .await?;
        let last_idx = prepared.len() - 1;
        for (idx, (item_id, result, entry)) in prepared.into_iter().enumerate() {
            on_event(AgentEvent::TurnCommitted {
                entry: Box::new(entry),
                summary: (idx == last_idx).then(|| (version, summary.clone())),
                event: TurnEvent::ToolFinished { item_id, result },
            });
        }
        Ok(())
    }
}
