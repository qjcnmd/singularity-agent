use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent::session::SessionStore;
use model::ModelConfigManager;
use protocol::StreamEnvelope;
use tokio::sync::mpsc;

use crate::desktop::AppServer;

const STREAM_CHANNEL_CAPACITY: usize = 4096;

pub(crate) fn init(
    interactive_ui: bool,
    startup_log: &'static str,
) -> Result<(File, AppServer, mpsc::Receiver<StreamEnvelope>), String> {
    let home = data_directory()?;
    init_in(&home, interactive_ui, startup_log)
}

pub(crate) fn init_in(
    home: &Path,
    interactive_ui: bool,
    startup_log: &'static str,
) -> Result<(File, AppServer, mpsc::Receiver<StreamEnvelope>), String> {
    fs::create_dir_all(home).map_err(|error| format!("failed to create {}: {error}", home.display()))?;
    let data_lock = lock(home).map_err(|error| lock_message(home, &error))?;
    crate::logging::init(home);
    tracing::info!(home = %home.display(), app = app_core::identity::APP_NAME, "{startup_log}");
    let store = open_store(home)?;
    store.recover_staged_deletions();
    let (server, events) = start(home, store, interactive_ui);
    Ok((data_lock, server, events))
}

fn data_directory() -> Result<PathBuf, String> {
    let home = app_core::resolve_home()?;
    fs::create_dir_all(&home).map_err(|error| format!("failed to create {}: {error}", home.display()))?;
    Ok(home)
}

fn lock(home: &Path) -> Result<File, TryLockError> {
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

fn lock_message(home: &Path, error: &TryLockError) -> String {
    match error {
        TryLockError::WouldBlock => {
            format!("数据目录已被另一个 {} 程序使用：{}", app_core::identity::APP_NAME, home.display())
        }
        TryLockError::Error(error) => format!("cannot lock data directory {}: {error}", home.display()),
    }
}

fn open_store(home: &Path) -> Result<SessionStore, String> {
    SessionStore::open(home).map_err(|error| error.to_string())
}

fn start(
    home: &Path,
    store: SessionStore,
    interactive_ui: bool,
) -> (AppServer, mpsc::Receiver<StreamEnvelope>) {
    let models = Arc::new(ModelConfigManager::open(home.to_path_buf()));
    let config_epoch = app_core::ConfigEpoch::default();
    let mcp = Arc::new(mcp::McpManager::open_with_epoch(home.to_path_buf(), config_epoch.clone()));
    let (stream, events) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
    (
        AppServer::new(store, models, mcp, home.to_path_buf(), config_epoch, stream, interactive_ui),
        events,
    )
}
