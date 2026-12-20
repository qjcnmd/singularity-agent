//! Hosts the workbench server and its desktop and stdio entry points.

mod desktop;
#[cfg(windows)]
mod gui;
mod logging;
mod runtime;
mod startup;

#[cfg(windows)]
pub use gui::run as run_gui;

/// In-process backend handle for alternate native frontends (e.g. Rune desktop PoC).
pub struct EmbeddedServer {
    _data_lock: std::fs::File,
    server: std::sync::Arc<desktop::AppServer>,
    events: Option<tokio::sync::mpsc::Receiver<protocol::StreamEnvelope>>,
}

impl EmbeddedServer {
    /// Open and lock `SINGULARITY_HOME` (or `~/.singularity`) and start the in-process server.
    ///
    /// # Errors
    ///
    /// Returns directory, lock, or database initialization errors.
    pub fn start(interactive_ui: bool) -> Result<Self, String> {
        let home = startup::data_directory()?;
        let data_lock = startup::lock(&home).map_err(|error| startup::lock_message(&home, &error))?;
        logging::init(&home);
        tracing::info!(home = %home.display(), app = app_core::identity::APP_NAME, "embedded backend starting");
        let (server, events) = startup::start(&home, startup::open_store(&home)?, interactive_ui);
        Ok(Self { _data_lock: data_lock, server, events: Some(events) })
    }

    /// Fetch initial workspace, session, model, and draft state directly in-process.
    ///
    /// # Errors
    ///
    /// Returns an RPC error if bootstrap fails.
    pub async fn bootstrap(&self) -> Result<protocol::AppBootstrap, protocol::RpcError> {
        self.server.bootstrap().await
    }

    /// Take the bounded `StreamHub` event receiver for forwarding into the UI loop.
    pub fn take_events(&mut self) -> Option<tokio::sync::mpsc::Receiver<protocol::StreamEnvelope>> {
        self.events.take()
    }

    /// Gracefully stop all sessions and MCP connections in architecture shutdown order.
    pub async fn shutdown(&self) {
        self.server.shutdown().await;
    }
}

/// Run the headless JSON-RPC server until stdin closes.
///
/// # Errors
///
/// Returns startup, transport, and output failures.
pub fn run_headless() -> Result<(), String> {
    let home = startup::data_directory()?;
    let _data_lock = startup::lock(&home).map_err(|error| startup::lock_message(&home, &error))?;
    logging::init(&home);
    tracing::info!(home = %home.display(), app = app_core::identity::APP_NAME, "backend starting");
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let interactive_ui = std::env::var_os("SINGULARITY_INTERACTIVE_UI").is_some_and(|v| v == "1");
    let result = runtime.block_on(async {
        let (app, events) = startup::start(&home, startup::open_store(&home)?, interactive_ui);
        desktop::run(app, events).await
    });
    runtime.shutdown_background();
    tracing::info!(ok = result.is_ok(), app = app_core::identity::APP_NAME, "backend stopped");
    result
}
