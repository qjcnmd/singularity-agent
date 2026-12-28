use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agent::session::SessionStore;
use model::ModelConfigManager;
use protocol::StreamEnvelope;
use tokio::sync::mpsc;

use crate::desktop::{AppServer, stream_hub::StreamHub};

const STREAM_CHANNEL_CAPACITY: usize = 4096;

pub(crate) struct AppServices {
    pub(crate) store: SessionStore,
    pub(crate) home: PathBuf,
    pub(crate) models: Arc<ModelConfigManager>,
    pub(crate) mcp: Arc<mcp::McpManager>,
    pub(crate) config_epoch: app_core::ConfigEpoch,
    pub(crate) hub: Arc<StreamHub>,
    pub(crate) interactive_ui: bool,
}

impl AppServices {
    pub(crate) fn new(store: SessionStore, home: PathBuf, hub: Arc<StreamHub>, interactive_ui: bool) -> Self {
        let config_epoch = app_core::ConfigEpoch::default();
        Self {
            store,
            models: Arc::new(ModelConfigManager::open(home.clone())),
            mcp: Arc::new(mcp::McpManager::open_with_epoch(home.clone(), config_epoch.clone())),
            config_epoch,
            home,
            hub,
            interactive_ui,
        }
    }
}

pub(crate) fn init(
    home: Option<&Path>,
    interactive_ui: bool,
    startup_log: &'static str,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<(File, AppServer, mpsc::Receiver<StreamEnvelope>), String> {
    let home = home.map_or_else(app_core::resolve_home, |path| Ok(path.to_path_buf()))?;
    fs::create_dir_all(&home).map_err(|error| format!("failed to create {}: {error}", home.display()))?;
    let data_lock = lock(&home).map_err(|error| lock_message(&home, &error))?;
    crate::logging::init(&home);
    tracing::info!(home = %home.display(), app = app_core::identity::APP_NAME, "{startup_log}");
    let store = SessionStore::open(&home).map_err(|error| error.to_string())?;
    store.recover_staged_deletions();
    let (stream, events) = mpsc::channel(STREAM_CHANNEL_CAPACITY);
    let hub = StreamHub::new(stream, wake);
    let server = AppServer::new(AppServices::new(store, home, hub, interactive_ui));
    Ok((data_lock, server, events))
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
