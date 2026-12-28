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

async fn refresh_pending_concurrencies(
    mut pending: VecDeque<PendingTool>,
    cwd: std::path::PathBuf,
) -> VecDeque<PendingTool> {
    if pending.is_empty() {
        return pending;
    }
    tokio::task::spawn_blocking(move || {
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

struct RunningTool {
    item_id: String,
    call_id: String,
    concurrency: ToolConcurrency,
}

type WorkerOutput = (String, String, ToolExecution);

fn resolve_completed_worker(
    completed: Option<std::result::Result<(tokio::task::Id, ToolExecution), tokio::task::JoinError>>,
    in_flight: &mut HashMap<tokio::task::Id, RunningTool>,
) -> (WorkerOutput, bool) {
    let completed = completed.expect("workers are running");
    let id = match &completed {
        Ok((id, _)) => *id,
        Err(error) => error.id(),
    };
    let RunningTool { item_id, call_id, concurrency } =
        in_flight.remove(&id).expect("in-flight tool worker tracked");
    let execution = match completed {
        Ok((_, execution)) => execution,
        Err(error) => {
            tracing::error!(%item_id, %call_id, %error, "tool worker task failed");
            error_result(if error.is_panic() {
                "tool execution failed: internal worker panic"
            } else {
                "tool execution failed: worker task cancelled"
            })
        }
    };
    ((item_id, call_id, execution), !concurrency.is_read_only())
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
        let pending = tool_calls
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
                PendingTool {
                    item_id: crate::session::tool_item_id(assistant_result_entry_id, index),
                    call,
                    tool,
                    concurrency: ToolConcurrency::Parallel,
                }
            })
            .collect();
        let mut pending = refresh_pending_concurrencies(pending, cwd.clone()).await;
        let mut workers = JoinSet::new();
        let mut in_flight = HashMap::<tokio::task::Id, RunningTool>::new();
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
                let active: Vec<_> = in_flight.values().map(|tool| &tool.concurrency).collect();
                let Some(index) = select_next_ready_index(candidates, &active) else {
                    break;
                };
                let PendingTool { item_id, call, tool, concurrency } =
                    pending.remove(index).expect("chosen pending tool exists");
                on_event(AgentEvent::Turn(TurnEvent::ItemUpdated {
                    item: crate::message::tool_item(
                        item_id.clone(),
                        call.tool_name,
                        call.arguments,
                        protocol::ToolStatus::Running,
                    ),
                }));
                let (concurrency, tool) = match skip_reason(&concurrency, cancelled, barrier) {
                    None => (concurrency, tool),
                    Some(reason) => (ToolConcurrency::Parallel, Err(error_result(reason))),
                };
                let call_id = call.tool_call_id;
                let execution = match tool {
                    Ok(DispatchedTool::Worker(worker)) => {
                        let context = crate::tools::ToolContext {
                            cwd: cwd.clone(),
                            output_directory: output_directory.clone(),
                            output_budget: crate::tools::OutputBudget::Model,
                            signal: signal.clone(),
                            bash_tasks: Arc::clone(&self.requests.handles.bash_tasks),
                            file_reads: Arc::clone(&self.requests.handles.file_reads),
                        };
                        let progress = progress.clone();
                        let progress_id = item_id.clone();
                        let handle = workers.spawn(async move {
                            let started = Instant::now();
                            let mut execution = worker
                                .execute(context, move |text| {
                                    let progress = progress.clone();
                                    let id = progress_id.clone();
                                    async move {
                                        let _ = progress.send((id, text)).await;
                                    }
                                })
                                .await;
                            execution.set_duration_ms(app_core::duration_millis(started.elapsed()));
                            execution
                        });
                        in_flight.insert(handle.id(), RunningTool { item_id, call_id, concurrency });
                        continue;
                    }
                    Err(execution) if !workers.is_empty() => {
                        let handle = workers.spawn(async move { execution });
                        in_flight.insert(handle.id(), RunningTool { item_id, call_id, concurrency });
                        continue;
                    }
                    Err(execution) => execution,
                    Ok(DispatchedTool::Collaboration(name, args)) => {
                        let started = Instant::now();
                        let mut execution = self.collaborate(name, args, loaded, &signal).await;
                        if name == BuiltinToolName::WaitAgent {
                            barrier = BatchBarrier::AwaitingModel;
                        }
                        execution.set_duration_ms(app_core::duration_millis(started.elapsed()));
                        execution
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
                        barrier = BatchBarrier::QuestionAnswered;
                        execution
                    }
                };
                if let Err(error) =
                    self.finish_tools_batch(vec![(item_id, call_id, execution)], on_event).await
                {
                    save_error = Some(error);
                    signal.cancel();
                }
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
            if needs_refresh {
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
        let mut prepared = Vec::with_capacity(batch.len());
        let mut all_images = Vec::new();
        let mut invalidate_prefix = false;
        for (item_id, call_id, execution) in batch {
            invalidate_prefix |= execution.should_invalidate_prefix();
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
