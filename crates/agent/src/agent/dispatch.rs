use super::{Agent, AgentError, AgentEvent, Result, TurnEvent};
use crate::message::tool_result_message;
use crate::session::with_writer;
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

impl Agent {
    pub(super) async fn dispatch_tools(
        &mut self,
        tool_calls: Vec<ModelToolCall>,
        assistant_result_entry_id: &str,
        length_truncated: bool,
        cancellation: &CancellationToken,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<()> {
        let session = Arc::clone(&self.requests.session);
        let (cwd, output_directory) = tokio::task::spawn_blocking(move || {
            with_writer(&session, |writer| {
                (writer.data().cwd().to_path_buf(), writer.data().output_directory())
            })
        })
        .await
        .map_err(|error| {
            AgentError::Context(std::io::Error::other(format!("session path lookup failed: {error}")))
        })?;
        let mut pending = tool_calls
            .into_iter()
            .enumerate()
            .map(|(index, call)| {
                let tool = if length_truncated {
                    Err(error_result(
                        "tool execution failed: model output was truncated before the tool call completed",
                    ))
                } else {
                    self.requests.registry.preflight(&call.tool_name, &call.arguments)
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
                let next_concurrency = if question_answered
                    || signal.is_cancelled()
                    || (bash_yielded && matches!(next, Ok(tool) if !tool.is_read_only()))
                {
                    ToolConcurrency::Parallel
                } else {
                    match next {
                        Ok(tool) => tool.concurrency(&cwd),
                        Err(_) => ToolConcurrency::Parallel,
                    }
                };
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
                let tool = if signal.is_cancelled() {
                    Err(error_result(crate::tools::ABORTED_MESSAGE))
                } else if question_answered {
                    Err(error_result(QUESTION_SKIP_MESSAGE))
                } else if bash_yielded && matches!(&tool, Ok(tool) if !tool.is_read_only()) {
                    Err(error_result(BASH_YIELD_SKIP_MESSAGE))
                } else {
                    tool
                };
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
                        execution.duration_ms = Some(app_core::duration_millis(started.elapsed()));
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
                    bash_tasks: Arc::clone(&self.bash_tasks),
                    file_reads: Arc::clone(&self.file_reads),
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
                            execution.duration_ms = Some(app_core::duration_millis(started.elapsed()));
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
                    let (item_id, call_id, execution) = match completed.expect("workers are running") {
                        Ok((id, result)) => {
                            in_flight.remove(&id);
                            result
                        }
                        Err(join_error) => {
                            let (item_id, call_id, _) = in_flight
                                .remove(&join_error.id())
                                .expect("in-flight tool worker tracked");
                            tracing::error!(%item_id, %call_id, error = %join_error, "tool worker task failed");
                            let message = if join_error.is_panic() {
                                "tool execution failed: internal worker panic"
                            } else {
                                "tool execution failed: worker task cancelled"
                            };
                            (item_id, call_id, error_result(message))
                        }
                    };
                    while let Ok((item_id, partial_result)) = updates.try_recv() {
                        on_event(AgentEvent::Turn(TurnEvent::ToolOutput { item_id, output: partial_result }));
                    }
                    if execution.yielded_to_background {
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
        self.append_message(&item_id, message, display, &execution.images).await?;
        on_event(AgentEvent::Turn(TurnEvent::ToolFinished { item_id, result }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentConfig, PrefixCache, RequestContext, SteeringInbox, UserQuestions};
    use crate::session::SessionStore;
    use crate::tools::{
        BashTasks, FileReadTracker, ToolRegistrySnapshot, bash_tool, edit_tool, question_tool, read_tool,
        write_tool,
    };
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Mutex;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("singularity-dispatch-{tag}-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_agent(tag: &str) -> (TempDir, PathBuf, Agent, Arc<UserQuestions>, Arc<BashTasks>) {
        let tmp = TempDir::new(tag);
        let (home, ws) = (tmp.0.join("home"), tmp.0.join("ws"));
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&ws).expect("ws");
        std::fs::write(
            home.join("config.json"),
            r#"{"providers":{"p":{"api_protocol":"messages","base_url":"http://127.0.0.1:1","models":{"m":{"max_context_tokens":8000,"max_output_tokens":1000}}}}}"#,
        )
        .expect("config");
        let models = Arc::new(model::ModelConfigManager::open(home.clone()));
        let sel = protocol::ModelSelection {
            provider: "p".into(),
            model: "m".into(),
            reasoning: None,
        };
        let client = model::ModelClient::new(&models, &sel).expect("model client");
        let mgr = SessionStore::open(&home)
            .expect("session store")
            .create(&ws, uuid::Uuid::now_v7(), sel, vec![])
            .expect("session");
        let session = Arc::new(Mutex::new(mgr));
        let inbox = Arc::new(Mutex::new(SteeringInbox::default()));
        let questions = Arc::new(UserQuestions::default());
        let file_reads = Arc::new(FileReadTracker::default());
        let bash_tasks = BashTasks::new(Arc::clone(&session), Arc::clone(&inbox), Arc::new(|_| {}));
        let mut requests = RequestContext::new(
            client,
            models,
            AgentConfig {
                instruction_home: home.clone(),
                initial_instructions: vec![],
                disabled_modules: vec![],
                interactive_ui: true,
            },
            session,
            Arc::new(mcp::McpManager::open(home)),
            Arc::new(PrefixCache::default()),
            Arc::clone(&bash_tasks),
            Arc::clone(&file_reads),
            Some(0),
        );
        let mut registry = ToolRegistrySnapshot::default();
        registry.add_builtin([
            question_tool(),
            read_tool(),
            edit_tool(),
            write_tool(),
            bash_tool(),
        ]);
        requests.registry = registry;
        let agent = Agent::new(requests, inbox, Arc::clone(&questions), Arc::clone(&bash_tasks), file_reads);
        (tmp, ws, agent, questions, bash_tasks)
    }

    fn call(id: &str, name: &str, arguments: serde_json::Value) -> ModelToolCall {
        ModelToolCall {
            tool_call_id: id.into(),
            tool_name: name.into(),
            arguments,
            metadata: None,
        }
    }

    #[tokio::test]
    async fn question_barrier_skips_trailing_calls_and_keeps_events_balanced() {
        let (_tmp, ws, mut agent, questions, _tasks) = make_agent("q-barrier");
        std::fs::write(ws.join("ok.txt"), "hello\n").expect("write ok");
        let q = Arc::clone(&questions);
        let answerer = tokio::spawn(async move {
            loop {
                if let Some(pending) = q.pending() {
                    q.answer(
                        &pending.item_id,
                        vec![protocol::UserQuestionAnswer {
                            id: "q1".into(),
                            selected: vec![],
                            text: "yes".into(),
                            skipped: false,
                        }],
                    )
                    .expect("answer");
                    break;
                }
                tokio::task::yield_now().await;
            }
        });
        let mut finished = Vec::new();
        let mut updated = 0usize;
        agent
            .dispatch_tools(
                vec![
                    call(
                        "c1",
                        "ask_user_question",
                        json!({ "questions": [{ "id": "q1", "question": "Go?" }] }),
                    ),
                    call("c2", "read", json!({ "path": "ok.txt" })),
                    call("c3", "write", json!({ "path": "blocked.txt", "content": "nope" })),
                ],
                "a1",
                false,
                &CancellationToken::new(),
                &mut |event| match event {
                    AgentEvent::Turn(TurnEvent::ItemUpdated { .. }) => updated += 1,
                    AgentEvent::Turn(TurnEvent::ToolFinished { result, .. }) => finished.push(result),
                    _ => {}
                },
            )
            .await
            .expect("dispatch");
        answerer.await.expect("answerer");
        assert_eq!((updated, finished.len()), (3, 3));
        assert!(!finished[0].is_error && finished[0].output.contains("yes"));
        assert!(finished[1].is_error && finished[1].output.contains("ask_user_question"));
        assert!(finished[2].is_error && finished[2].output.contains("ask_user_question"));
        assert!(!ws.join("blocked.txt").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bash_yield_barrier_skips_mutating_but_allows_read_only_and_sync_bash() {
        let (_tmp, ws, mut agent, _q, tasks) = make_agent("bash-barrier");
        std::fs::write(ws.join("keep.txt"), "readable\n").expect("write keep");
        let mut finished = Vec::new();
        agent
            .dispatch_tools(
                vec![
                    call("b1", "bash", json!({ "command": "sleep 5", "yield_time_ms": 0 })),
                    call("b2", "write", json!({ "path": "blocked.txt", "content": "no" })),
                    call("b3", "read", json!({ "path": "keep.txt" })),
                ],
                "a2",
                false,
                &CancellationToken::new(),
                &mut |event| {
                    if let AgentEvent::Turn(TurnEvent::ToolFinished { item_id, result }) = event {
                        finished.push((item_id, result));
                    }
                },
            )
            .await
            .expect("dispatch bg");
        tasks.shutdown().await.expect("shutdown bg");
        assert_eq!(finished.len(), 3);
        let by_idx =
            |i: usize| &finished.iter().find(|(id, _)| id.ends_with(&format!(":{i}"))).expect("item").1;
        assert!(!by_idx(0).is_error && by_idx(0).background_task_id.is_some());
        assert!(by_idx(1).is_error && by_idx(1).output.contains("yielded to the background"));
        assert!(!by_idx(2).is_error && by_idx(2).output.contains("readable"));
        assert!(!ws.join("blocked.txt").exists());

        agent
            .dispatch_tools(
                vec![
                    call("s1", "bash", json!({ "command": "echo fast" })),
                    call("s2", "write", json!({ "path": "allowed.txt", "content": "ok\n" })),
                ],
                "a3",
                false,
                &CancellationToken::new(),
                &mut |_| {},
            )
            .await
            .expect("dispatch sync");
        assert_eq!(std::fs::read_to_string(ws.join("allowed.txt")).expect("allowed"), "ok\n");
    }
}
