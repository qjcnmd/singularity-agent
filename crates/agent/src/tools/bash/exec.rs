use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use uuid::Uuid;

use crate::session::{BashStatus, CommandOutputSnapshot};
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
#[cfg(windows)]
use process_wrap::tokio::{CreationFlags, JobObject};
use protocol::BackgroundTaskState;
use tokio::process::Command;
use tokio::time::{Instant, Interval};
use tokio_util::sync::CancellationToken;

use crate::tools::output::{CaptureState, SandboxCapture, SizeDisplay};
use crate::tools::registry::{ABORTED_MESSAGE, OutputBudget, ToolExecution};

use super::pump::OutputStreams;
#[cfg(windows)]
use super::shell::augmented_git_bash_path;
use super::shell::bash_path;
use super::spec::RunCommand;

const OUTPUT_DRAIN_GRACE: Duration = Duration::from_millis(250);
// MSYS2 `Git\usr\bin\bash.exe -c <cmd>` silently truncates arguments past ~8,186 bytes
// even when Win32 CreateProcessW succeeds. On Unix, a single `-c` arg past MAX_ARG_STRLEN
// (128 KiB on Linux) fails with E2BIG. Route commands above the threshold via a temp script.
#[cfg(windows)]
pub(super) const INLINE_COMMAND_MAX_BYTES: usize = 4 * 1024;
#[cfg(not(windows))]
pub(super) const INLINE_COMMAND_MAX_BYTES: usize = 64 * 1024;
pub(super) const OUTPUT_TRUNCATED_BACKGROUND_NOTE: &str =
    "[output truncated: a descendant process was still writing when the command exited]";

struct TempScriptFile {
    path: PathBuf,
}

impl TempScriptFile {
    fn create(directory: &Path, command_text: &str) -> Result<Self, String> {
        std::fs::create_dir_all(directory).map_err(|error| {
            format!("failed to create bash script directory {}: {error}", directory.display())
        })?;
        let path = directory.join(format!("cmd-{}.sh", Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(&path)
            .map_err(|error| format!("failed to create temporary bash script {}: {error}", path.display()))?;
        if let Err(error) = file.write_all(command_text.as_bytes()).and_then(|()| file.flush()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(format!("failed to write temporary bash script {}: {error}", path.display()));
        }
        Ok(Self { path })
    }
}

impl Drop for TempScriptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(super) enum ProcessEvent {
    Progress(String),
    Finished(Outcome),
}

pub(super) enum Outcome {
    Exited(i32),
    Stopped,
    Failed(String),
    CleanupFailed(String),
}

impl Outcome {
    pub(super) fn state(&self, duration_ms: u64) -> BackgroundTaskState {
        match self {
            Self::Exited(exit_code) => BackgroundTaskState::Exited { exit_code: *exit_code, duration_ms },
            Self::Stopped => BackgroundTaskState::Stopped { duration_ms },
            Self::Failed(message) | Self::CleanupFailed(message) => {
                BackgroundTaskState::Failed { message: message.clone(), duration_ms }
            }
        }
    }
}

struct ManagedChild {
    inner: Box<dyn ChildWrapper>,
    #[cfg(unix)]
    finished: bool,
}

#[cfg(unix)]
impl Drop for ManagedChild {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.inner.start_kill();
        }
    }
}

pub(super) struct Process {
    child: ManagedChild,
    output: OutputStreams,
    capture: CaptureState,
    progress: Interval,
    started: Instant,
    timeout: Option<(Instant, u64)>,
    // Dropped last so `ManagedChild` (`JobObject` / `KillOnDrop`) terminates the process tree
    // before deleting the temporary script file.
    _script_file: Option<TempScriptFile>,
}

fn run_blocking_inline<R>(operation: impl FnOnce() -> R) -> R {
    let is_multi_thread = tokio::runtime::Handle::try_current()
        .is_ok_and(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    if is_multi_thread {
        tokio::task::block_in_place(operation)
    } else {
        operation()
    }
}

impl Process {
    pub(super) fn persist_output(&mut self) {
        run_blocking_inline(|| self.capture.persist());
    }

    pub(super) fn discard_sandbox_raw(&mut self) {
        self.capture.discard_sandbox_raw();
    }

    fn ingest(&mut self, chunk: &str) {
        if self.capture.will_write_disk(chunk) {
            run_blocking_inline(|| self.capture.ingest(chunk));
        } else {
            self.capture.ingest(chunk);
        }
    }

    pub(super) async fn spawn(
        run: &RunCommand,
        cwd: &Path,
        output_directory: &Path,
        output_budget: OutputBudget,
        signal: CancellationToken,
    ) -> Result<Self, String> {
        let command_text = run.command.clone();
        let cwd = cwd.to_path_buf();
        let script_directory = output_directory.to_path_buf();
        let timeout_ms = run.timeout_ms.map(std::num::NonZeroU64::get);
        let (mut child, started, timeout, script_file) = tokio::task::spawn_blocking(move || {
            let shell = bash_path()?;
            let started = Instant::now();
            let timeout = timeout_ms.map(|ms| (started + Duration::from_millis(ms), ms));
            let script_file = if command_text.len() > INLINE_COMMAND_MAX_BYTES {
                Some(TempScriptFile::create(&script_directory, &command_text)?)
            } else {
                None
            };
            let mut command = Command::new(&shell);
            if let Some(script) = &script_file {
                command.arg("--").arg(&script.path);
            } else {
                command.args(["-c", &command_text]);
            }
            command
                .current_dir(&cwd)
                .env_remove("BASH_ENV")
                .env_remove("ENV")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                if let Some(path_env) = augmented_git_bash_path(&shell) {
                    command.env("PATH", path_env);
                }
                // Windows Python defaults to the ANSI code page (e.g. CP936) on piped stdio; force UTF-8 unless overridden.
                if std::env::var_os("PYTHONUTF8").is_none() {
                    command.env("PYTHONUTF8", "1");
                }
            }
            let mut wrapped = CommandWrap::from(command);
            #[cfg(windows)]
            wrapped
                .wrap(CreationFlags(windows::Win32::System::Threading::CREATE_NO_WINDOW))
                .wrap(JobObject)
                .wrap(KillOnDrop);
            #[cfg(unix)]
            wrapped.wrap(ProcessGroup::leader()).wrap(KillOnDrop);
            // The blocking pool can queue launches past cancellation.
            if signal.is_cancelled() {
                return Err(ABORTED_MESSAGE.to_owned());
            }
            let child = wrapped
                .spawn()
                .map_err(|error| format!("failed to spawn shell {}: {error}", shell.display()))?;
            Ok::<_, String>((child, started, timeout, script_file))
        })
        .await
        .expect("bash process spawn completes while the runtime is running")?;
        let output = OutputStreams::new(
            child.stdout().take().expect("bash stdout is piped"),
            child.stderr().take().expect("bash stderr is piped"),
        );
        let mut progress = tokio::time::interval(Duration::from_millis(100));
        progress.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        Ok(Self {
            child: ManagedChild {
                inner: child,
                #[cfg(unix)]
                finished: false,
            },
            output,
            capture: CaptureState::new_for_budget(output_directory.to_path_buf(), output_budget),
            progress,
            started,
            timeout,
            _script_file: script_file,
        })
    }

    pub(super) async fn next(&mut self, signal: &CancellationToken) -> ProcessEvent {
        loop {
            tokio::select! {
                biased;
                () = signal.cancelled() => return ProcessEvent::Finished(Outcome::Stopped),
                ms = wait_deadline(self.timeout) => return ProcessEvent::Finished(Outcome::Failed(format!(
                    "Command timed out after {ms} ms and was terminated"
                ))),
                status = self.child.inner.inner_mut().wait() => return ProcessEvent::Finished(match status {
                    Ok(status) => match status.code() {
                        Some(code) => Outcome::Exited(code),
                        None => Outcome::Failed("Command terminated without an exit code".to_string()),
                    },
                    Err(error) => Outcome::Failed(format!("failed to wait for the command process: {error}")),
                }),
                _ = self.progress.tick(), if self.capture.has_pending_output() => {},
                chunk = self.output.next(), if self.output.is_open() => match chunk {
                    Some(Ok(chunk)) => self.ingest(&chunk),
                    Some(Err(error)) => return ProcessEvent::Finished(Outcome::Failed(error.to_string())),
                    None => {},
                }
            }
            if self.capture.progress_due() {
                let display = if self.capture.has_buffered_spill() {
                    run_blocking_inline(|| self.capture.take_progress())
                } else {
                    self.capture.take_progress()
                };
                return ProcessEvent::Progress(display);
            }
        }
    }

    pub(super) fn display_output(&self) -> String {
        self.capture.display_output()
    }

    pub(super) fn model_output(&self) -> CommandOutputSnapshot {
        self.capture.model_snapshot()
    }

    pub(super) async fn finish(
        mut self,
        mut outcome: Outcome,
    ) -> (ToolExecution, Outcome, CommandOutputSnapshot) {
        #[cfg(unix)]
        {
            self.child.finished = true;
        }
        let mut failures = Vec::new();
        if let Err(error) = self.child.inner.start_kill()
            && !is_already_gone(&error)
        {
            failures.push(format!("failed to terminate the command process tree: {error}"));
        }
        // 包装层的 wait 等待整个作业退出，包括主进程留下的后代。
        match tokio::time::timeout(Duration::from_secs(5), self.child.inner.wait()).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => failures.push(format!("failed to wait for the command process tree: {error}")),
            Err(_) => failures.push("the command process tree did not exit within 5000 ms".into()),
        }
        let drain = tokio::time::sleep(OUTPUT_DRAIN_GRACE);
        tokio::pin!(drain);
        let mut truncated = false;
        while self.output.is_open() {
            tokio::select! {
                biased;
                () = &mut drain => { truncated = true; break; }
                chunk = self.output.next() => match chunk {
                    Some(Ok(chunk)) => self.ingest(&chunk),
                    Some(Err(error)) => failures.push(error.to_string()),
                    None => {},
                }
            }
        }
        if !failures.is_empty() {
            let primary = match &outcome {
                Outcome::Failed(message) => format!("{message}; "),
                _ => String::new(),
            };
            outcome = Outcome::CleanupFailed(format!("{primary}{}", failures.join("; ")));
        }
        let capture = self.capture;
        let finished = tokio::task::spawn_blocking(move || capture.finish_with_model(truncated))
            .await
            .expect("bash output capture completes while the runtime is running");
        let (execution, model_snapshot) =
            build_finished_execution(finished, &outcome, truncated, self.started);
        (execution, outcome, model_snapshot)
    }
}

fn build_finished_execution(
    finished: crate::tools::output::FinishedCapture,
    outcome: &Outcome,
    truncated: bool,
    started: Instant,
) -> (ToolExecution, CommandOutputSnapshot) {
    let ui_display =
        finished_output(finished.display_content, finished.display_spill_note.as_deref(), outcome, truncated);
    let (model_text, force_error) = match finished.sandbox_raw {
        None => (
            finished_output(finished.model_content, finished.model_spill_note.as_deref(), outcome, truncated),
            false,
        ),
        Some(SandboxCapture::Ok(raw)) => (finished_sandbox_output(raw, outcome, truncated), false),
        Some(SandboxCapture::Overflowed { total_bytes, max_bytes }) => {
            let mut msg = format!(
                "Command output exceeded sandbox limit ({}; {} total).",
                SizeDisplay(max_bytes as u64, ""),
                SizeDisplay(total_bytes as u64, ""),
            );
            append_outcome_status(&mut msg, outcome);
            if truncated {
                append_status(&mut msg, OUTPUT_TRUNCATED_BACKGROUND_NOTE);
            }
            if let Some(note) = finished.model_spill_note.as_deref() {
                append_status(&mut msg, note);
            }
            (msg, true)
        }
    };
    let bash_status = match outcome {
        Outcome::Exited(code) => BashStatus::Exited { code: *code },
        Outcome::Stopped => BashStatus::Stopped,
        Outcome::Failed(_) | Outcome::CleanupFailed(_) => BashStatus::Failed,
    };
    let mut execution = if matches!(outcome, Outcome::Exited(0)) && !force_error {
        ToolExecution::text(model_text)
    } else {
        ToolExecution::error(model_text)
    }
    .with_bash_status(bash_status)
    .with_spill_path(finished.model_snapshot.full_output.clone())
    .with_display(ui_display, None);
    execution.set_duration_ms(app_core::duration_millis(started.elapsed()));
    (execution, finished.model_snapshot)
}

fn append_outcome_status(content: &mut String, outcome: &Outcome) {
    match outcome {
        Outcome::Exited(0) => {}
        Outcome::Exited(code) => append_status(content, &format!("Command exited with code {code}")),
        Outcome::Stopped => append_status(content, ABORTED_MESSAGE),
        Outcome::Failed(message) | Outcome::CleanupFailed(message) => append_status(content, message),
    }
}

fn finished_sandbox_output(mut content: String, outcome: &Outcome, truncated: bool) -> String {
    append_outcome_status(&mut content, outcome);
    if truncated {
        append_status(&mut content, OUTPUT_TRUNCATED_BACKGROUND_NOTE);
    }
    content
}

fn finished_output(
    mut content: String,
    spill_note: Option<&str>,
    outcome: &Outcome,
    truncated: bool,
) -> String {
    append_outcome_status(&mut content, outcome);
    if content.is_empty() {
        content = "(no output)".to_string();
    }
    if truncated {
        append_status(&mut content, OUTPUT_TRUNCATED_BACKGROUND_NOTE);
    }
    if let Some(note) = spill_note {
        append_status(&mut content, note);
    }
    content
}

async fn wait_deadline(timeout: Option<(Instant, u64)>) -> u64 {
    match timeout {
        Some((deadline, ms)) => {
            tokio::time::sleep_until(deadline).await;
            ms
        }
        None => std::future::pending().await,
    }
}

fn is_already_gone(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        // POSIX ESRCH: process group already has no live members (normal exit without descendants).
        const ESRCH: i32 = 3;
        error.raw_os_error() == Some(ESRCH)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

fn append_status(content: &mut String, status: &str) {
    if !content.is_empty() {
        content.push_str("\n\n");
    }
    content.push_str(status);
}
