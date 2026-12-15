#[expect(clippy::print_stderr, reason = "CLI fatal startup failure reports to stderr")]
fn main() {
    if let Err(message) = app::run_headless() {
        tracing::error!(error = %message, "backend exited with error");
        eprintln!("{}: {message}", env!("CARGO_BIN_NAME"));
        std::process::exit(1);
    }
}
