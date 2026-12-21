//! Hosts the workbench server and its embedded and stdio entry points.

mod desktop;
mod embedded;
#[cfg(windows)]
mod local_ops;
mod logging;
mod runtime;
mod startup;

pub use embedded::*;

/// Run the headless JSON-RPC server until stdin closes.
///
/// # Errors
///
/// Returns startup, transport, and output failures.
pub fn run_headless() -> Result<(), String> {
    let interactive_ui = std::env::var_os("SINGULARITY_INTERACTIVE_UI").is_some_and(|v| v == "1");
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let (_data_lock, app, events) = {
        let _enter = runtime.enter();
        startup::init(interactive_ui, "backend starting")?
    };
    let result = runtime.block_on(desktop::run(app, events));
    runtime.shutdown_background();
    tracing::info!(ok = result.is_ok(), app = app_core::identity::APP_NAME, "backend stopped");
    result
}
