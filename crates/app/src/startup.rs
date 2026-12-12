use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent::session::SessionStore;
use model::ModelConfigManager;
use protocol::StreamEnvelope;
use tokio::sync::mpsc;

use crate::desktop::AppServer;

const STREAM_CHANNEL_CAPACITY: usize = 4096;

pub(crate) fn data_directory() -> Result<PathBuf, String> {
    let home = app_core::resolve_home()?;
    fs::create_dir_all(&home).map_err(|error| format!("failed to create {}: {error}", home.display()))?;
    Ok(home)
}

pub(crate) fn lock(home: &Path) -> Result<File, TryLockError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(home.join("instance.lock"))
        .map_err(TryLockError::Error)?;
    file.try_lock()?;
    Ok(file)
}

pub(crate) fn lock_message(home: &Path, error: &TryLockError) -> String {
    match error {
        TryLockError::WouldBlock => {
            format!("数据目录已被另一个 {} 程序使用：{}", app_core::identity::APP_NAME, home.display())
        }
        TryLockError::Error(error) => format!("cannot lock data directory {}: {error}", home.display()),
    }
}

pub(crate) fn open_store(home: &Path) -> Result<SessionStore, String> {
    SessionStore::open(home).map_err(|error| error.to_string())
}

pub(crate) fn start(
    home: &Path,
    store: SessionStore,
    interactive_ui: bool,
) -> (Arc<AppServer>, mpsc::Receiver<StreamEnvelope>) {
    let models = Arc::new(ModelConfigManager::open(home.to_path_buf()));
    let mcp = Arc::new(mcp::McpManager::open(home.to_path_buf()));
    let (stream, events) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
    (AppServer::new(store, models, mcp, home.to_path_buf(), stream, interactive_ui), events)
}
