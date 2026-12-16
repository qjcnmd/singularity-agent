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

use format::Result;

pub use crate::image::SavedImage;
pub use format::{
    BashStatus, CompactionEntry, LedgerRecord, MessageDisplay, SessionEntry, SessionError, SessionMetadata,
    is_streaming_item_of,
};
pub(crate) use format::{text_item_id, thinking_item_id, tool_item_id, user_visible_text};
pub use ledger::{
    BackgroundTask, CommandOutputSnapshot, ModelUsage, ProviderAttemptStatus, RequestObservation,
    RequestPurpose,
};
pub use manager::{RewindMessage, SessionData, SessionManager};
pub use store::SessionStore;

fn session_images_directory(sessions_dir: &std::path::Path, session_id: &str) -> std::path::PathBuf {
    sessions_dir.join("images").join(session_id)
}

fn session_outputs_directory(sessions_dir: &std::path::Path, session_id: &str) -> std::path::PathBuf {
    sessions_dir.join("outputs").join(session_id)
}

pub(crate) fn new_entry_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[derive(Clone, Debug)]
pub struct SessionWriter {
    manager: std::sync::Arc<std::sync::Mutex<SessionManager>>,
    ledger_version: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl SessionWriter {
    pub fn new(manager: SessionManager) -> Self {
        let ledger_version = manager.ledger_version_handle();
        Self {
            manager: std::sync::Arc::new(std::sync::Mutex::new(manager)),
            ledger_version,
        }
    }

    pub fn ledger_version(&self) -> u64 {
        self.ledger_version.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn with_sync<R>(&self, operation: impl FnOnce(&mut SessionManager) -> R) -> R {
        let mut guard = self.manager.lock().expect("session writer lock poisoned");
        operation(&mut guard)
    }

    pub fn try_with_data<R>(&self, operation: impl FnOnce(&SessionData) -> R) -> Option<R> {
        let guard = match self.manager.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::WouldBlock) => None,
            Err(std::sync::TryLockError::Poisoned(_)) => {
                Some(self.manager.lock().expect("session writer lock poisoned"))
            }
        };
        guard.map(|guard| operation(guard.data()))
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
