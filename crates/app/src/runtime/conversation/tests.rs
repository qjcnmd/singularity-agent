use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use agent::agent::{AgentEvent, PrefixCache, SessionHandles, SteeringInboxHandle};
use agent::session::{SessionStore, SessionWriter};
use mcp::McpManager;
use model::ModelConfigManager;
use protocol::{ContextGroup, ContextModule, ModelSelection, StreamEnvelope, StreamEvent, TurnEvent};
use tokio::sync::mpsc;

use super::actor::{ConversationResources, SessionActor};
use super::state::ConversationState;
use super::view::ConversationView;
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

#[tokio::test]
async fn stale_context_loaded_event_is_dropped_after_prefix_invalidation() {
    let tmp = TempDir::new("stale-context");
    let home = tmp.0.join("home");
    let cwd = tmp.0.join("workspace");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&cwd).expect("create workspace");

    let selection = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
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
        bash_tasks: agent::tools::BashTasks::new(writer.clone(), Arc::new(|_| {}), Arc::new(|_| {})),
        session: writer,
        models: Arc::new(ModelConfigManager::open(home.clone())),
        mcp: Arc::new(McpManager::open(home.clone())),
        prefix_cache: Arc::clone(&prefix_cache),
        file_reads: Arc::new(agent::tools::FileReadTracker::default()),
        steering_inbox: steering_inbox.clone(),
    };
    let resources = Arc::new(ConversationResources {
        cwd: cwd_string,
        disabled_modules: Vec::new(),
        home,
        handles,
        steering_inbox,
        interactive_ui: true,
    });
    let (tx, mut rx) = mpsc::channel::<StreamEnvelope>(LIFECYCLE_RESERVE + 16);
    let hub = StreamHub::new(tx);
    let (mailbox, _mailbox_rx) = mpsc::unbounded_channel();
    let mut actor = SessionActor::new(
        thread_id,
        hub,
        resources,
        mailbox,
        Arc::new(AtomicBool::new(true)),
        ConversationState::new(selection, Some(32_000)),
        view,
    );

    let gen0 = prefix_cache.generation();
    let v1 = vec![sample_module("v1")];
    actor.on_event(AgentEvent::ContextLoaded { generation: gen0, context: v1.clone() });
    assert_eq!(actor.view.context.as_deref(), Some(v1.as_slice()));
    let frame = rx.try_recv().expect("initial ContextLoaded emitted");
    assert!(matches!(
        frame.event,
        StreamEvent::TurnEvent { payload, .. } if matches!(payload.event, TurnEvent::ContextLoaded { .. })
    ));

    // Invalidate PrefixCache + view (matching SessionCommand::InvalidatePrefix).
    prefix_cache.invalidate();
    actor.invalidate_context_view();
    assert!(actor.view.context.is_none());
    let frame = rx.try_recv().expect("ContextInvalidated emitted");
    assert!(matches!(
        frame.event,
        StreamEvent::TurnEvent { payload, .. } if matches!(payload.event, TurnEvent::ContextInvalidated)
    ));

    // A stale in-flight ContextLoaded from gen0 must be silently dropped and not overwrite invalidated UI state.
    actor.on_event(AgentEvent::ContextLoaded { generation: gen0, context: v1 });
    assert!(actor.view.context.is_none(), "stale ContextLoaded must not repopulate invalidated view");
    assert!(rx.try_recv().is_err(), "stale ContextLoaded must not emit a stream event");

    // Fresh generation succeeds and publishes the new context.
    let gen1 = prefix_cache.generation();
    assert_ne!(gen0, gen1);
    let v2 = vec![sample_module("v2")];
    actor.on_event(AgentEvent::ContextLoaded { generation: gen1, context: v2.clone() });
    assert_eq!(actor.view.context.as_deref(), Some(v2.as_slice()));
    let frame = rx.try_recv().expect("fresh ContextLoaded emitted");
    assert!(matches!(
        frame.event,
        StreamEvent::TurnEvent { payload, .. }
            if matches!(payload.event, TurnEvent::ContextLoaded { ref context } if context == &v2)
    ));
}
