use super::request::LoadedPrefix;
use super::{Agent, AgentEvent, Result, TurnEvent};
use crate::message::tool_result_message;
use crate::tools::{PreparedTool, ToolConcurrency, ToolExecution, error_result};
use model::ModelToolCall;
use std::{collections::HashMap, sync::Arc, time::Instant};
use tokio::{sync::mpsc, task::JoinSet};
use tokio_util::sync::CancellationToken;

const MAX_PARALLEL_TOOLS: usize = 8;
const QUESTION_SKIP_MESSAGE: &str =
    "Skipped because ask_user_question was just answered; inspect the user's answer before continuing.";
const BASH_YIELD_SKIP_MESSAGE: &str = "Skipped because an earlier bash command yielded to the background; wait for it to finish or inspect its status before continuing.";

fn can_start_tool(
    next: &ToolConcurrency,
    in_flight: &HashMap<tokio::task::Id, (String, String, ToolConcurrency)>,
) -> bool {
    if in_flight.values().any(|(_, _, active)| matches!(active, ToolConcurrency::GlobalBarrier)) {
        return false;
    }
    match next {
        ToolConcurrency::GlobalBarrier => in_flight.is_empty(),
        ToolConcurrency::Parallel => true,
        ToolConcurrency::PathRead(path) => !in_flight.values().any(|(_, _, active)| {
            matches!(active, ToolConcurrency::PathWrite(paths) if paths.iter().any(|p| p == path))
        }),
        ToolConcurrency::WorkspaceRead => {
            !in_flight.values().any(|(_, _, active)| matches!(active, ToolConcurrency::PathWrite(_)))
        }
        ToolConcurrency::Serial => {
            !in_flight.values().any(|(_, _, active)| matches!(active, ToolConcurrency::Serial))
        }
        ToolConcurrency::PathWrite(paths) => !in_flight.values().any(|(_, _, active)| match active {
            ToolConcurrency::PathRead(read_path) => paths.iter().any(|p| p == read_path),
            ToolConcurrency::WorkspaceRead => true,
            ToolConcurrency::PathWrite(write_paths) => {
                paths.iter().any(|p| write_paths.iter().any(|w| w == p))
            }
            ToolConcurrency::Parallel | ToolConcurrency::Serial | ToolConcurrency::GlobalBarrier => false,
        }),
    }
}

fn planned_concurrency(
    tool: &std::result::Result<PreparedTool, ToolExecution>,
    cwd: &std::path::Path,
    signal: &CancellationToken,
    question_answered: bool,
    bash_yielded: bool,
) -> ToolConcurrency {
    if question_answered
        || signal.is_cancelled()
        || (bash_yielded && matches!(tool, Ok(tool) if !tool.is_read_only()))
    {
        return ToolConcurrency::Parallel;
    }
    match tool {
        Ok(tool) => tool.concurrency(cwd),
        Err(_) => ToolConcurrency::Parallel,
    }
}

fn apply_dispatch_barriers(
    tool: std::result::Result<PreparedTool, ToolExecution>,
    signal: &CancellationToken,
    question_answered: bool,
    bash_yielded: bool,
) -> std::result::Result<PreparedTool, ToolExecution> {
    if signal.is_cancelled() {
        Err(error_result(crate::tools::ABORTED_MESSAGE))
    } else if question_answered {
        Err(error_result(QUESTION_SKIP_MESSAGE))
    } else if bash_yielded && matches!(&tool, Ok(tool) if !tool.is_read_only()) {
        Err(error_result(BASH_YIELD_SKIP_MESSAGE))
    } else {
        tool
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
        let mut pending = tool_calls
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
            .peekable();
        let mut workers = JoinSet::new();
        let mut in_flight: HashMap<tokio::task::Id, (String, String, ToolConcurrency)> = HashMap::new();
        let (progress, mut updates) = mpsc::channel::<(String, String)>(32);
        let signal = cancellation.child_token();
        let mut save_error = None;
        let mut question_answered = false;
        let mut bash_yielded = false;
        loop {
            while save_error.is_none() && workers.len() < MAX_PARALLEL_TOOLS {
                let Some((_, _, next)) = pending.peek() else { break };
                let next_concurrency =
                    planned_concurrency(next, &cwd, &signal, question_answered, bash_yielded);
                if !can_start_tool(&next_concurrency, &in_flight) {
                    break;
                }
                let (item_id, call, tool) = pending.next().expect("pending tool exists");
                on_event(AgentEvent::Turn(TurnEvent::ItemUpdated {
                    item: protocol::HistoryItem::Tool {
                        id: item_id.clone(),
                        name: call.tool_name,
                        args: call.arguments,
                        result: None,
                        status: protocol::ToolStatus::Running,
                    },
                }));
                let tool = apply_dispatch_barriers(tool, &signal, question_answered, bash_yielded);
                let tool = match tool {
                    Err(execution) if workers.is_empty() => {
                        if let Err(error) =
                            self.finish_tool(item_id, call.tool_call_id, execution, on_event).await
                        {
                            save_error = Some(error);
                            signal.cancel();
                        }
                        continue;
                    }
                    Ok(PreparedTool::Question(args)) => {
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
                            question_answered = true;
                        }
                        continue;
                    }
                    other => other,
                };
                let context = crate::tools::ToolContext {
                    cwd: cwd.clone(),
                    output_directory: output_directory.clone(),
                    signal: signal.clone(),
                    bash_tasks: Arc::clone(&self.requests.handles.bash_tasks),
                    file_reads: Arc::clone(&self.requests.handles.file_reads),
                };
                let progress = progress.clone();
                let tracked_item_id = item_id.clone();
                let tracked_call_id = call.tool_call_id.clone();
                let handle = workers.spawn(async move {
                    let started = Instant::now();
                    let execution = match tool {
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
            tokio::select! {
                Some((item_id, partial_result)) = updates.recv() => {
                    on_event(AgentEvent::Turn(TurnEvent::ToolOutput { item_id, output: partial_result }));
                }
                completed = workers.join_next_with_id() => {
                    let (item_id, call_id, execution) = resolve_completed_worker(completed, &mut in_flight);
                    while let Ok((item_id, partial_result)) = updates.try_recv() {
                        on_event(AgentEvent::Turn(TurnEvent::ToolOutput { item_id, output: partial_result }));
                    }
                    if execution.yielded_to_background() {
                        bash_yielded = true;
                    }
                    if save_error.is_none()
                        && let Err(error) = self.finish_tool(item_id, call_id, execution, on_event).await
                    {
                        save_error = Some(error);
                        signal.cancel();
                    }
                }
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
        let (message, display) = tool_result_message(&call_id, &execution);
        let result = crate::message::public_tool_result(&message, display.as_ref())
            .expect("tool execution produces a tool result");
        self.append_message(&item_id, message, display, execution.images()).await?;
        on_event(AgentEvent::Turn(TurnEvent::ToolFinished { item_id, result }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_classes() -> Vec<(&'static str, ToolConcurrency)> {
        vec![
            ("Parallel", ToolConcurrency::Parallel),
            ("PathRead(a)", ToolConcurrency::PathRead("a".into())),
            ("PathRead(b)", ToolConcurrency::PathRead("b".into())),
            ("WorkspaceRead", ToolConcurrency::WorkspaceRead),
            ("PathWrite([a])", ToolConcurrency::PathWrite(vec!["a".into()])),
            ("PathWrite([b])", ToolConcurrency::PathWrite(vec!["b".into()])),
            ("Serial", ToolConcurrency::Serial),
            ("GlobalBarrier", ToolConcurrency::GlobalBarrier),
        ]
    }

    #[tokio::test]
    async fn can_start_tool_pairwise_compatibility_is_symmetric() {
        let dummy_id = tokio::spawn(async {}).id();
        let classes = sample_classes();
        for (name_a, class_a) in &classes {
            for (name_b, class_b) in &classes {
                let mut only_a = HashMap::new();
                only_a.insert(dummy_id, ("i".into(), "c".into(), class_a.clone()));
                let mut only_b = HashMap::new();
                only_b.insert(dummy_id, ("i".into(), "c".into(), class_b.clone()));
                let ab = can_start_tool(class_b, &only_a);
                let ba = can_start_tool(class_a, &only_b);
                assert_eq!(ab, ba, "can_start_tool must be symmetric for ({name_a}, {name_b}): {ab} != {ba}");
            }
        }
    }
}
