#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    app::run_gui();
}

#[cfg(not(windows))]
#[expect(
    clippy::print_stderr,
    reason = "unsupported-platform entry point reports to stderr"
)]
fn main() {
    eprintln!("Singularity Desktop requires Windows and Microsoft Edge WebView2.");
    std::process::exit(1);
}
