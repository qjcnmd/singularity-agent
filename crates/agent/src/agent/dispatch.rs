use super::request::LoadedPrefix;
use super::{Agent, AgentEvent, Result, TurnEvent};
use crate::message::tool_result_message;
use crate::tools::{DispatchedTool, ToolConcurrency, ToolExecution, error_result};
use model::ModelToolCall;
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
const BASH_YIELD_SKIP_MESSAGE: &str = "Skipped because an earlier bash command yielded to the background; wait for it to finish or inspect its status before continuing.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchBarrier {
    None,
    BashYielded,
    QuestionAnswered,
}

enum DispatchPlan {
    Run(ToolConcurrency),
    Skip(ToolExecution),
}

impl DispatchPlan {
    fn concurrency(&self) -> &ToolConcurrency {
        match self {
            Self::Run(concurrency) => concurrency,
            Self::Skip(_) => &ToolConcurrency::Parallel,
        }
    }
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

fn plan_next_tool(
    tool: &std::result::Result<DispatchedTool, ToolExecution>,
    cwd: &std::path::Path,
    cancelled: bool,
    barrier: BatchBarrier,
) -> DispatchPlan {
    if cancelled {
        return DispatchPlan::Skip(error_result(crate::tools::ABORTED_MESSAGE));
    }
    match barrier {
        BatchBarrier::QuestionAnswered => DispatchPlan::Skip(error_result(QUESTION_SKIP_MESSAGE)),
        BatchBarrier::BashYielded => match tool {
            Ok(dispatched) => {
                let concurrency = dispatched.concurrency(cwd);
                if concurrency.is_read_only() {
                    DispatchPlan::Run(concurrency)
                } else {
                    DispatchPlan::Skip(error_result(BASH_YIELD_SKIP_MESSAGE))
                }
            }
            Err(_) => DispatchPlan::Run(ToolConcurrency::Parallel),
        },
        BatchBarrier::None => match tool {
            Ok(dispatched) => DispatchPlan::Run(dispatched.concurrency(cwd)),
            Err(_) => DispatchPlan::Run(ToolConcurrency::Parallel),
        },
    }
}

type WorkerOutput = (String, String, ToolExecution);

fn resolve_completed_worker(
    completed: Option<std::result::Result<(tokio::task::Id, WorkerOutput), tokio::task::JoinError>>,
    in_flight: &mut HashMap<tokio::task::Id, (String, String, ToolConcurrency)>,
) -> WorkerOutput {
    match completed.expect("workers are running") {
        Ok((id, result)) => {
            in_flight.remove(&id);
            result
        }
        Err(join_error) => {
            let (item_id, call_id, _) =
                in_flight.remove(&join_error.id()).expect("in-flight tool worker tracked");
            tracing::error!(%item_id, %call_id, error = %join_error, "tool worker task failed");
            let message = if join_error.is_panic() {
                "tool execution failed: internal worker panic"
            } else {
                "tool execution failed: worker task cancelled"
            };
            (item_id, call_id, error_result(message))
        }
    }
}

impl Agent {
    pub(super) async fn dispatch_tools(
        &self,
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
        let mut pending: VecDeque<_> = tool_calls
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
        let mut workers = JoinSet::new();
        let mut in_flight: HashMap<tokio::task::Id, (String, String, ToolConcurrency)> = HashMap::new();
        let (progress, mut updates) = mpsc::channel::<(String, String)>(32);
        let signal = cancellation.child_token();
        let mut save_error = None;
        let mut barrier = BatchBarrier::None;
        loop {
            let mut plans: Option<Vec<DispatchPlan>> = None;
            while save_error.is_none() && workers.len() < MAX_PARALLEL_TOOLS {
                let plans_vec = plans.get_or_insert_with(|| {
                    pending
                        .iter()
                        .map(|(_, _, candidate)| {
                            plan_next_tool(candidate, &cwd, signal.is_cancelled(), barrier)
                        })
                        .collect()
                });
                let active: Vec<&ToolConcurrency> = in_flight.values().map(|(_, _, conc)| conc).collect();
                let Some(index) =
                    select_next_ready_index(plans_vec.iter().map(DispatchPlan::concurrency), &active)
                else {
                    break;
                };
                let plan = plans_vec.remove(index);
                let (item_id, call, tool) = pending.remove(index).expect("chosen pending tool exists");
                on_event(AgentEvent::Turn(TurnEvent::ItemUpdated {
                    item: protocol::HistoryItem::Tool {
                        id: item_id.clone(),
                        name: call.tool_name,
                        args: call.arguments,
                        result: None,
                        status: protocol::ToolStatus::Running,
                    },
                }));
                let (next_concurrency, tool) = match plan {
                    DispatchPlan::Run(concurrency) => (concurrency, tool),
                    DispatchPlan::Skip(execution) => (ToolConcurrency::Parallel, Err(execution)),
                };
                let worker = match tool {
                    Err(execution) if workers.is_empty() => {
                        plans = None;
                        if let Err(error) =
                            self.finish_tool(item_id, call.tool_call_id, execution, on_event).await
                        {
                            save_error = Some(error);
                            signal.cancel();
                        }
                        continue;
                    }
                    Ok(DispatchedTool::Control(args)) => {
                        plans = None;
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
                        if let Err(error) =
                            self.finish_tool(item_id, call.tool_call_id, execution, on_event).await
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
            let (item_id, call_id, execution) = resolve_completed_worker(completed, &mut in_flight);
            while let Ok((item_id, partial_result)) = updates.try_recv() {
                on_event(AgentEvent::Turn(TurnEvent::ToolOutput { item_id, output: partial_result }));
            }
            if execution.yielded_to_background() {
                barrier = BatchBarrier::BashYielded;
            }
            if save_error.is_none()
                && let Err(error) = self.finish_tool(item_id, call_id, execution, on_event).await
            {
                save_error = Some(error);
                signal.cancel();
            }
        }
        save_error.map_or(Ok(()), Err)
    }

    async fn finish_tool(
        &self,
        item_id: String,
        call_id: String,
        execution: ToolExecution,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<()> {
        if execution.should_invalidate_prefix() {
            self.requests.handles.prefix_cache.invalidate();
        }
        let (message, display) = tool_result_message(&call_id, &execution);
        let result = crate::message::public_tool_result(&message, display.as_ref())
            .expect("tool execution produces a tool result");
        let (_, version, summary, entry) =
            self.append_message(&item_id, message, display, execution.images(), false).await?;
        on_event(AgentEvent::TurnCommitted {
            entry: Box::new(entry),
            summary: Some((version, summary)),
            event: TurnEvent::ToolFinished { item_id, result },
        });
        Ok(())
    }
}
