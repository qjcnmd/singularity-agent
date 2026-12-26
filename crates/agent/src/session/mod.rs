mod clearing;
pub(crate) mod compaction;
pub(crate) mod context;
mod format;
mod ledger;
mod manager;
#[cfg(test)]
mod property_tests;
mod search;
mod store;
mod subagents;

use format::Result;

pub use crate::image::SavedImage;
pub use format::{
    BashStatus, CompactionEntry, LedgerRecord, MessageDisplay, SessionEntry, SessionError, SessionMetadata,
    ToolDisplayRecord, is_streaming_item_of,
};
pub(crate) use format::{text_item_id, thinking_item_id, tool_item_id, user_visible_text};
pub(crate) use ledger::CommandOutputSnapshot;
pub use ledger::{BackgroundTask, ProviderAttemptStatus, RequestObservation, RequestPurpose};
pub use manager::{RewindMessage, SessionData, SessionManager};
pub use store::SessionStore;
pub(crate) use subagents::{SubagentDelivery, SubagentMeta, SubagentStatus};

pub(super) const ATTACHMENT_CATEGORIES: [&str; 2] = ["images", "outputs"];

fn session_images_directory(sessions_dir: &std::path::Path, session_id: &str) -> std::path::PathBuf {
    sessions_dir.join(ATTACHMENT_CATEGORIES[0]).join(session_id)
}

fn session_outputs_directory(sessions_dir: &std::path::Path, session_id: &str) -> std::path::PathBuf {
    sessions_dir.join(ATTACHMENT_CATEGORIES[1]).join(session_id)
}

pub(crate) fn new_entry_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[derive(Clone, Debug)]
pub struct SessionWriter {
    manager: std::sync::Arc<std::sync::Mutex<SessionManager>>,
}

impl SessionWriter {
    pub fn new(manager: SessionManager) -> Self {
        Self {
            manager: std::sync::Arc::new(std::sync::Mutex::new(manager)),
        }
    }

    pub fn with_sync<R>(&self, operation: impl FnOnce(&mut SessionManager) -> R) -> R {
        let mut guard = self.manager.lock().expect("session writer lock poisoned");
        operation(&mut guard)
    }

    pub async fn write_async<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut SessionManager) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let writer = self.clone();
        tokio::task::spawn_blocking(move || writer.with_sync(operation))
            .await
            .expect("session writer completes while the runtime is running")
    }

    pub async fn read_async<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&SessionData) -> T + Send + 'static,
    ) -> T {
        let writer = self.clone();
        tokio::task::spawn_blocking(move || writer.with_sync(|manager| operation(manager.data())))
            .await
            .expect("session reader completes while the runtime is running")
    }
}
