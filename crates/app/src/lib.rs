//! Hosts the workbench server and its desktop and stdio entry points.

mod desktop;
mod embedded;
#[cfg(windows)]
mod gui;
mod logging;
mod runtime;
mod startup;

pub use embedded::*;
#[cfg(windows)]
pub use gui::run as run_gui;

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
