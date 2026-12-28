use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use agent::agent::{AgentEvent, PrefixCache, QueuedInput, SessionHandles, SteeringInboxHandle, UserInput};
use agent::session::{SessionStore, SessionWriter};
use mcp::McpManager;
use model::ModelConfigManager;
use protocol::{
    ContextGroup, ContextModule, ModelSelection, ProviderApiProtocol, RedactedModel, RedactedModelCatalog,
    RedactedProvider, RedactedWebSearchConfig, SessionOperation, StreamEnvelope, StreamEvent, TurnEvent,
    TurnStatus,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::activity::Activity;
use super::actor::{ConversationResources, LifecyclePhase, SessionActor, WorkerKind};
use super::state::{ConversationState, TurnLifecycle};
use super::turn::OperationSettlement;
use super::view::ConversationView;
use super::{Command, SessionCommand};
use crate::desktop::stream_hub::{LIFECYCLE_RESERVE, StreamHub};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-conv-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sample_module(id: &str) -> ContextModule {
    ContextModule {
        id: id.into(),
        group: ContextGroup::Instructions,
        label: id.into(),
        detail: id.into(),
        tokens: 10,
        locked: false,
        enabled: true,
    }
}

struct TestActor {
    _tmp: TempDir,
    home: PathBuf,
    thread_id: String,
    writer: SessionWriter,
    prefix_cache: Arc<PrefixCache>,
    mailbox: mpsc::UnboundedSender<Command>,
    mailbox_rx: mpsc::UnboundedReceiver<Command>,
    stream_rx: mpsc::Receiver<StreamEnvelope>,
    actor: SessionActor,
}

fn build_actor(tag: &str, selection: ModelSelection) -> TestActor {
    let tmp = TempDir::new(tag);
    let home = tmp.0.join("home");
    let cwd = tmp.0.join("workspace");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&cwd).expect("create workspace");

    let store = SessionStore::open(&home).expect("open session store");
    let session = store
        .create(&cwd, uuid::Uuid::now_v7(), selection.clone(), Vec::new())
        .expect("create session");
    let data = session.data();
    let thread_id = data.session_id().to_owned();
    let cwd_string = data.cwd_string();
    let view = ConversationView::from_session(data, 0);
    let writer = SessionWriter::new(session);
    let prefix_cache = Arc::new(PrefixCache::default());
    let steering_inbox = SteeringInboxHandle::default();
    let handles = SessionHandles {
        collaboration: Default::default(),
        bash_tasks: agent::tools::BashTasks::new(writer.clone(), Arc::new(|_| {}), Arc::new(|_| {})),
        session: writer.clone(),
        models: Arc::new(ModelConfigManager::open(home.clone())),
        mcp: Arc::new(McpManager::open(home.clone())),
        prefix_cache: Arc::clone(&prefix_cache),
        file_reads: Arc::new(agent::tools::FileReadTracker::default()),
        steering_inbox: steering_inbox.clone(),
    };
    let resources = Arc::new(ConversationResources {
        cwd: cwd_string,
        disabled_modules: Vec::new(),
        home: home.clone(),
        handles,
        steering_inbox,
        interactive_ui: true,
    });
    let (tx, stream_rx) = mpsc::channel::<StreamEnvelope>(LIFECYCLE_RESERVE + 32);
    let (mailbox, mailbox_rx) = mpsc::unbounded_channel();
    let actor = SessionActor::new(
        thread_id.clone(),
        StreamHub::new(tx, None),
        resources,
        mailbox.clone(),
        Arc::new(AtomicBool::new(true)),
        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        ConversationState::new(selection, Some(32_000)),
        view,
    );
    TestActor {
        _tmp: tmp,
        home,
        thread_id,
        writer,
        prefix_cache,
        mailbox,
        mailbox_rx,
        stream_rx,
        actor,
    }
}

fn queue_user_input(actor: &SessionActor, text: &str) {
    let input = UserInput::from_uploads(
        text.into(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        std::path::Path::new(&actor.resources.cwd),
        &actor.resources.home,
    )
    .expect("build queued input");
    actor.resources.steering_inbox.enqueue(QueuedInput::new(input));
}

#[tokio::test]
async fn failed_manual_compaction_keeps_queued_user_input() {
    let selection = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    let TestActor { mut actor, writer, .. } = build_actor("manual-compaction-failure", selection);
    queue_user_input(&actor, "queued during manual compaction");
    actor.state.auto_resume = true;
    actor.state.turn = TurnLifecycle::ManualCompaction {
        token: CancellationToken::new(),
        user_stopped: Arc::new(AtomicBool::new(false)),
        activity: Activity::default(),
    };
    // Keep the actor from immediately starting the next turn; this test observes the queue only.
    actor.lifecycle = LifecyclePhase::Quiesced;
    let summary_snapshot = writer.read_async(agent::session::SessionData::summary_snapshot).await;
    actor.settle(
        SessionOperation::Compaction,
        OperationSettlement::without_terminal(Err(protocol::TurnErrorDetail {
            message: "manual compaction failed".into(),
            item_id: None,
        })),
        summary_snapshot,
    );
    assert!(
        actor.resources.steering_inbox.has_user_input(),
        "failed manual compaction must keep input queued during the operation"
    );
    assert!(actor.state.auto_resume, "queued input stays eligible to resume");
}

#[tokio::test]
async fn abort_keeps_queued_input_during_manual_compaction_and_pauses_resume_during_a_turn() {
    let selection = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    let TestActor { mut actor, .. } = build_actor("manual-compaction-abort", selection);
    queue_user_input(&actor, "queued while compacting");
    actor.state.auto_resume = true;
    let token = CancellationToken::new();
    actor.state.turn = TurnLifecycle::ManualCompaction {
        token: token.clone(),
        user_stopped: Arc::new(AtomicBool::new(false)),
        activity: Activity::default(),
    };
    actor.abort().expect("abort manual compaction");
    assert!(token.is_cancelled());
    assert!(
        actor.resources.steering_inbox.has_user_input(),
        "aborting manual compaction must not discard queued user input"
    );
    assert!(actor.state.auto_resume);

    actor.state.turn = TurnLifecycle::Turn {
        turn_id: "turn".into(),
        compacting: false,
        token: CancellationToken::new(),
        user_stopped: Arc::default(),
        questions: Arc::default(),
        activity: Activity::default(),
    };
    actor.abort().expect("abort main turn");
    let inbox = &actor.resources.steering_inbox;
    assert!(!inbox.has_user_input());
    inbox.enqueue(QueuedInput::background("late-result".into()));
    actor.state.turn = TurnLifecycle::Idle;
    actor.begin_pending_operation();
    assert!(!actor.state.turn.is_busy());
    assert!(!actor.resources.steering_inbox.is_empty());
}

#[tokio::test]
async fn shutdown_waits_for_auxiliary_workers_to_finish() {
    let selection = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    let TestActor { _tmp, mailbox, mailbox_rx, actor, .. } = build_actor("quiesce-auxiliary", selection);
    let (started_tx, started_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    mailbox
        .send(Command::Internal(Box::new(move |actor| {
            actor.spawn_worker(WorkerKind::Auxiliary, async move {
                let _ = started_tx.send(());
                let _ = release_rx.await;
            });
        })))
        .expect("spawn auxiliary worker");
    let actor_task = tokio::spawn(actor.run(mailbox_rx));
    started_rx.await.expect("auxiliary worker started");

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    mailbox
        .send(Command::Domain(SessionCommand::Shutdown { exit: true, reply: Some(shutdown_tx) }))
        .expect("request shutdown");
    let early = tokio::time::timeout(std::time::Duration::from_millis(120), &mut shutdown_rx).await;
    assert!(early.is_err(), "quiesce must not finish while an auxiliary worker still holds files");

    release_tx.send(()).expect("release auxiliary worker");
    let reply = tokio::time::timeout(std::time::Duration::from_secs(2), shutdown_rx)
        .await
        .expect("shutdown completes once auxiliary worker drains")
        .expect("shutdown reply");
    assert!(reply.is_ok(), "shutdown failed: {reply:?}");
    tokio::time::timeout(std::time::Duration::from_secs(2), actor_task)
        .await
        .expect("actor exits")
        .expect("actor task");
    let _ = _tmp;
}

#[tokio::test]
async fn stale_context_loaded_event_is_dropped_after_prefix_invalidation() {
    let selection = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    let TestActor {
        _tmp,
        prefix_cache,
        mut stream_rx,
        mut actor,
        ..
    } = build_actor("stale-context", selection);

    let gen0 = prefix_cache.generation();
    let v1 = vec![sample_module("v1")];
    actor.on_event(AgentEvent::ContextLoaded { generation: gen0, context: v1.clone() });
    assert_eq!(actor.view.context.as_deref(), Some(v1.as_slice()));
    let frame = stream_rx.try_recv().expect("initial ContextLoaded emitted");
    assert!(matches!(
        frame.event,
        StreamEvent::TurnEvent { payload, .. } if matches!(payload.event, TurnEvent::ContextLoaded { .. })
    ));

    prefix_cache.invalidate();
    actor.invalidate_context_view();
    assert!(actor.view.context.is_none());
    let frame = stream_rx.try_recv().expect("ContextInvalidated emitted");
    assert!(matches!(
        frame.event,
        StreamEvent::TurnEvent { payload, .. } if matches!(payload.event, TurnEvent::ContextInvalidated)
    ));

    actor.on_event(AgentEvent::ContextLoaded { generation: gen0, context: v1 });
    assert!(actor.view.context.is_none(), "stale ContextLoaded must not repopulate invalidated view");
    assert!(stream_rx.try_recv().is_err(), "stale ContextLoaded must not emit a stream event");

    let gen1 = prefix_cache.generation();
    assert_ne!(gen0, gen1);
    let v2 = vec![sample_module("v2")];
    actor.on_event(AgentEvent::ContextLoaded { generation: gen1, context: v2.clone() });
    assert_eq!(actor.view.context.as_deref(), Some(v2.as_slice()));
    let frame = stream_rx.try_recv().expect("fresh ContextLoaded emitted");
    assert!(matches!(
        frame.event,
        StreamEvent::TurnEvent { payload, .. }
            if matches!(payload.event, TurnEvent::ContextLoaded { ref context } if context == &v2)
    ));
}

#[tokio::test]
async fn queued_model_selection_while_busy_commits_on_settle_and_cancels_when_reverted() {
    let initial = ModelSelection {
        provider: "local".into(),
        model: "m1".into(),
        reasoning: Some("medium".into()),
    };
    let next_a = ModelSelection {
        provider: "local".into(),
        model: "m2".into(),
        reasoning: Some("high".into()),
    };
    let next_b = ModelSelection {
        provider: "local".into(),
        model: "m3".into(),
        reasoning: None,
    };

    let TestActor {
        _tmp,
        home,
        thread_id,
        writer,
        prefix_cache,
        mailbox,
        mailbox_rx,
        actor,
        ..
    } = build_actor("queued-model", initial.clone());
    let actor_task = tokio::spawn(actor.run(mailbox_rx));

    let read_runtime = || {
        let mailbox = mailbox.clone();
        async move {
            let (tx, rx) = oneshot::channel();
            mailbox.send(Command::Domain(SessionCommand::Read { reply: tx })).expect("read");
            rx.await.expect("recv").expect("read ok").runtime
        }
    };
    let update = |selection: ModelSelection, context_window: u64| {
        let mailbox = mailbox.clone();
        async move {
            let (tx, rx) = oneshot::channel();
            mailbox
                .send(Command::Domain(SessionCommand::UpdateSettings {
                    selection,
                    context_window,
                    reply: tx,
                }))
                .expect("update");
            rx.await.expect("recv").expect("update ok");
        }
    };

    let (busy_tx, busy_rx) = oneshot::channel();
    mailbox
        .send(Command::Internal(Box::new(move |actor| {
            actor.state.turn = TurnLifecycle::Turn {
                turn_id: "turn-1".into(),
                compacting: false,
                token: CancellationToken::new(),
                user_stopped: Arc::new(AtomicBool::new(false)),
                questions: Arc::default(),
                activity: Activity::default(),
            };
            let _ = busy_tx.send(());
        })))
        .expect("mark busy");
    busy_rx.await.expect("busy applied");

    update(next_a.clone(), 64_000).await;
    let rt = read_runtime().await;
    assert_eq!(rt.selection, initial);
    assert_eq!(rt.pending_selection.as_ref(), Some(&next_a));

    update(initial.clone(), 32_000).await;
    assert_eq!(read_runtime().await.pending_selection, None);

    update(next_a.clone(), 64_000).await;
    let catalog = |effort: &str| {
        Arc::new(RedactedModelCatalog {
            error: None,
            default_selection: Some(initial.clone()),
            providers: vec![RedactedProvider {
                api_protocol: ProviderApiProtocol::Messages,
                provider_id: "local".into(),
                display_name: None,
                base_url: "http://127.0.0.1".into(),
                credential_configured: false,
                models: vec![
                    RedactedModel {
                        model_id: "m1".into(),
                        max_context_tokens: 32_000,
                        max_output_tokens: 4_096,
                        reasoning_variants: Some(vec!["medium".into()]),
                        icon: None,
                    },
                    RedactedModel {
                        model_id: "m2".into(),
                        max_context_tokens: 64_000,
                        max_output_tokens: 4_096,
                        reasoning_variants: Some(vec![effort.into()]),
                        icon: None,
                    },
                    RedactedModel {
                        model_id: "m3".into(),
                        max_context_tokens: 128_000,
                        max_output_tokens: 4_096,
                        reasoning_variants: None,
                        icon: None,
                    },
                ],
            }],
            web_search: RedactedWebSearchConfig {
                base_url: String::new(),
                credential_configured: false,
            },
        })
    };
    mailbox
        .send(Command::Domain(SessionCommand::InvalidatePrefix { catalog: Some(catalog("high")) }))
        .expect("refresh keyless provider");
    assert_eq!(read_runtime().await.pending_selection.as_ref(), Some(&next_a));
    mailbox
        .send(Command::Domain(SessionCommand::InvalidatePrefix { catalog: Some(catalog("low")) }))
        .expect("invalidate catalog with dropped reasoning variant");
    assert_eq!(read_runtime().await.pending_selection, None);

    update(next_a.clone(), 64_000).await;
    let invalidated = catalog("low");
    let queued = next_b.clone();
    let (update_tx, update_rx) = oneshot::channel();
    let summary_snapshot = writer.read_async(agent::session::SessionData::summary_snapshot).await;
    let gen_before = prefix_cache.generation();
    let (rename_tx, rename_rx) = oneshot::channel();
    mailbox
        .send(Command::Internal(Box::new(move |actor| {
            actor.handle_command(SessionCommand::Rename {
                name: "Renamed while busy".into(),
                reply: rename_tx,
            });
            assert!(actor.is_writing());
            actor.handle_command(SessionCommand::InvalidatePrefix { catalog: Some(invalidated) });
            assert!(actor.state.pending_model.is_none());
            actor.handle_command(SessionCommand::UpdateSettings {
                selection: queued,
                context_window: 128_000,
                reply: update_tx,
            });
            actor.settle(
                SessionOperation::Turn,
                OperationSettlement::without_terminal(Ok(TurnStatus::Stopped)),
                summary_snapshot,
            );
        })))
        .expect("overlap rename and settle");
    update_rx.await.expect("update recv").expect("update ok");
    rename_rx.await.expect("rename recv").expect("rename ok");

    let rt = read_runtime().await;
    assert_eq!(rt.selection, next_b);
    assert_eq!(rt.pending_selection, None);
    assert_ne!(prefix_cache.generation(), gen_before);

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    mailbox
        .send(Command::Domain(SessionCommand::Shutdown { exit: true, reply: Some(shutdown_tx) }))
        .expect("shutdown");
    shutdown_rx.await.expect("shutdown recv").expect("shutdown ok");
    actor_task.await.expect("actor exits cleanly");

    let reopened = SessionStore::open(&home).expect("reopen").open_session(&thread_id).expect("open session");
    assert_eq!(reopened.data().latest_selection(), &next_b);
    assert_eq!(reopened.data().summary().title.as_deref(), Some("Renamed while busy"));
}

#[tokio::test]
async fn history_projector_tracks_successful_todo_results_only() {
    use agent::session::{LedgerRecord, SessionEntry};
    use model::{ContentBlock, Message, ModelToolCall};
    use protocol::{HistoryItem, ThreadSummary, TodoItem, TodoStatus};
    use serde_json::json;

    use crate::runtime::history::HistoryProjector;

    let record = |id: &str, record| SessionEntry::Record {
        id: id.into(),
        timestamp: "2026-12-27T00:00:00Z".into(),
        record,
    };
    let message = |id: &str, message| SessionEntry::Message {
        id: id.into(),
        timestamp: "2026-12-27T00:00:00Z".into(),
        message,
        observation: None,
        display: None,
    };
    let todo_call = |id: &str, args| {
        message(
            &format!("assistant-{id}"),
            Message::assistant(
                String::new(),
                String::new(),
                vec![ModelToolCall {
                    tool_call_id: id.into(),
                    tool_name: "todo".into(),
                    arguments: args,
                    metadata: None,
                }],
                None,
            ),
        )
    };
    let todo_result = |id: &str, is_error: bool| {
        message(
            &format!("result-{id}"),
            Message::ToolResult {
                content: vec![ContentBlock::text(if is_error { "failed" } else { "ok" })],
                tool_call_id: id.into(),
                is_error,
            },
        )
    };
    let snapshot = |projector: &HistoryProjector| {
        let summary = ThreadSummary {
            thread_id: "todo-test".into(),
            cwd: "/repo".into(),
            created_at: "2026-12-27T00:00:00Z".into(),
            updated_at: "2026-12-27T00:00:00Z".into(),
            title: None,
            status: None,
        };
        let history = projector.snapshot(&summary);
        history
            .turns
            .iter()
            .flat_map(|turn| &turn.items)
            .rev()
            .find_map(|item| match item {
                HistoryItem::Tool { todos, status, .. } => Some((todos.clone(), *status)),
                _ => None,
            })
            .expect("expected projected tool item")
    };

    let mut projector = HistoryProjector::default();
    projector
        .apply_committed_entry(&record("turn-todo", LedgerRecord::OperationStarted))
        .expect("turn start");

    let first = json!({
        "todos": [
            { "content": "verify tools", "status": "in_progress" },
            { "content": "wrap up", "status": "pending" }
        ]
    });
    projector.apply_committed_entry(&todo_call("call-1", first)).expect("call");
    assert!(projector.todos().is_empty(), "todo list updates only after its result commits");
    projector.apply_committed_entry(&todo_result("call-1", false)).expect("success result");
    assert_eq!(
        projector.todos(),
        &[
            TodoItem {
                content: "verify tools".into(),
                status: TodoStatus::InProgress,
            },
            TodoItem {
                content: "wrap up".into(),
                status: TodoStatus::Pending,
            },
        ]
    );
    let (first_todos, first_status) = snapshot(&projector);
    assert_eq!(first_todos.as_deref(), Some(projector.todos()));
    assert_eq!(first_status, protocol::ToolStatus::Completed);
    let expected = projector.todos().to_vec();

    let next = json!({
        "todos": [{ "content": "must not replace", "status": "completed" }]
    });
    projector.apply_committed_entry(&todo_call("call-2", next)).expect("failed call");
    projector.apply_committed_entry(&todo_result("call-2", true)).expect("failed result");
    assert_eq!(projector.todos(), expected.as_slice());

    let malformed = json!({
        "todos": [{ "content": "missing status" }]
    });
    projector.apply_committed_entry(&todo_call("call-3", malformed)).expect("malformed call");
    projector.apply_committed_entry(&todo_result("call-3", false)).expect("malformed result");
    assert_eq!(projector.todos(), expected.as_slice());

    projector
        .apply_committed_entry(&todo_call("call-4", json!({ "todos": [] })))
        .expect("clear call");
    projector.apply_committed_entry(&todo_result("call-4", false)).expect("clear result");
    assert!(projector.todos().is_empty(), "successful empty todo list clears the projection");
    let (cleared_todos, _) = snapshot(&projector);
    assert_eq!(cleared_todos, Some(Vec::new()));

    let selection = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    let TestActor { mut actor, mut stream_rx, .. } = build_actor("live-todos", selection);
    actor.apply_committed_entry(&record("turn-todo", LedgerRecord::OperationStarted), None);
    for (id, items, changed) in [
        ("create", expected.clone(), true),
        ("repeat", expected, false),
        ("clear", Vec::new(), true),
    ] {
        actor.apply_committed_entry(&todo_call(id, json!({ "todos": items })), None);
        assert!(stream_rx.try_recv().is_err());
        let entry = todo_result(id, false);
        let SessionEntry::Message { message, .. } = &entry else {
            unreachable!()
        };
        let result = agent::message::public_tool_result(message, None).expect("tool result");
        actor.on_event(AgentEvent::TurnCommitted {
            entry: Box::new(entry),
            summary: None,
            event: TurnEvent::ToolFinished { item_id: id.into(), result },
        });
        let mut updates = Vec::new();
        while let Ok(frame) = stream_rx.try_recv() {
            if let StreamEvent::SessionChanged { payload, .. } = frame.event {
                updates.push(payload.todos);
            }
        }
        assert_eq!(updates, changed.then_some(items).into_iter().collect::<Vec<_>>());
    }
}
