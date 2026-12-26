pub(super) mod parse;

use std::borrow::Cow;
use std::collections::BTreeMap;
#[cfg(windows)]
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use protocol::{ChangedFile, ChangedFileStatus};
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use self::parse::{
    MAX_DIFF_BYTES, NO_CHANGES_MESSAGE, finalize_line_count, format_git_diff, format_untracked_bytes,
    normalize_git_path, parse_raw_numstat, scan_text_newlines,
};

const NOT_GIT_REPO_MESSAGE: &str = "当前目录不是 Git 仓库。";
const MAX_UNTRACKED_BYTES: usize = 1024 * 1024;
const PARALLEL_UNTRACKED_THRESHOLD: usize = 16;
const MAX_UNTRACKED_WORKERS: usize = 2;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const OPEN_NO_FOLLOW_FLAGS: u32 = 0x0020_0000 | 0x0200_0000; // FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS
const MAX_PATCH_STDOUT_BYTES: usize = MAX_DIFF_BYTES + 64 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const GIT_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

const DIFF_COMMON_ARGS: &[&str] = &[
    "--literal-pathspecs",
    "-c",
    "core.quotepath=false",
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "-c",
    "diff.relative=false",
    "diff",
    "--relative",
    // The UI requests one path per patch, so summary and detail must use the same path granularity.
    "--no-renames",
    "--no-textconv",
    "--no-ext-diff",
];
const DIFF_PATCH_ARGS: &[&str] = &["--no-color", "-U3"];
const DIFF_SUMMARY_ARGS: &[&str] = &["--raw", "--numstat", "-z"];
const LS_UNTRACKED_ARGS: &[&str] = &[
    "--literal-pathspecs",
    "-c",
    "core.quotepath=false",
    "ls-files",
    "--others",
    "--exclude-standard",
    "-z",
];

static GIT_BINARY: OnceLock<PathBuf> = OnceLock::new();

enum DiffStderr {
    NotGitRepo,
    UnbornHead,
}

struct GitOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    success: bool,
    truncated: bool,
}

pub(crate) async fn changed_files(cwd: &Path, shutdown: &CancellationToken) -> io::Result<Vec<ChangedFile>> {
    if shutdown.is_cancelled() {
        return Err(cancelled_error());
    }
    let Some(git) = git_binary().await else {
        return Ok(Vec::new());
    };
    let (untracked_res, diff_res) = tokio::join!(
        ls_untracked(git, cwd, ".", shutdown),
        run_git_diff(git, cwd, DIFF_SUMMARY_ARGS, &["--", "."], None, shutdown),
    );
    let Some(untracked_out) = untracked_res? else {
        return Ok(Vec::new());
    };
    let mut files = BTreeMap::<String, ChangedFile>::new();
    if let Some((raw_numstat, _)) = diff_res? {
        parse_raw_numstat(&raw_numstat, &mut files);
    }

    if !untracked_out.is_empty() {
        let (cwd, shutdown) = (cwd.to_path_buf(), shutdown.clone());
        files = tokio::task::spawn_blocking(move || {
            append_untracked_files(&cwd, &untracked_out, files, &shutdown)
        })
        .await
        .map_err(io::Error::other)??;
    }
    Ok(files.into_values().collect())
}

fn append_untracked_files(
    cwd: &Path,
    untracked_out: &[u8],
    mut files: BTreeMap<String, ChangedFile>,
    shutdown: &CancellationToken,
) -> io::Result<BTreeMap<String, ChangedFile>> {
    #[cfg(windows)]
    let mut tracked_lower: Option<HashSet<String>> = None;
    #[cfg(windows)]
    let mut lower_buf = String::new();
    let mut pending: Vec<Cow<'_, str>> = Vec::new();

    for raw in untracked_out.split(|&b| b == 0) {
        if shutdown.is_cancelled() {
            return Err(cancelled_error());
        }
        if raw.is_empty() {
            continue;
        }
        let rel = normalize_git_path(raw);
        if rel.is_empty() || files.contains_key(rel.as_ref()) {
            continue;
        }
        #[cfg(windows)]
        if !files.is_empty() {
            let lower_set =
                tracked_lower.get_or_insert_with(|| files.keys().map(|key| key.to_lowercase()).collect());
            lowercase_into(&mut lower_buf, &rel);
            if lower_set.contains(lower_buf.as_str()) {
                continue;
            }
        }
        pending.push(rel);
    }
    if pending.is_empty() {
        return Ok(files);
    }
    let workers = if pending.len() >= PARALLEL_UNTRACKED_THRESHOLD {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .clamp(1, MAX_UNTRACKED_WORKERS.min(pending.len()))
    } else {
        1
    };
    let next = AtomicUsize::new(0);
    let batches = std::thread::scope(|scope| {
        let extra: Vec<_> = (1..workers)
            .map(|_| scope.spawn(|| scan_untracked(cwd, &pending, &next, shutdown)))
            .collect();
        let mut out = vec![scan_untracked(cwd, &pending, &next, shutdown)];
        for handle in extra {
            out.push(handle.join().map_err(|_| io::Error::other("untracked scan worker panicked"))?);
        }
        io::Result::Ok(out)
    })?;
    if shutdown.is_cancelled() {
        return Err(cancelled_error());
    }
    for (idx, added) in batches.into_iter().flatten() {
        let path = pending[idx].clone().into_owned();
        files.insert(
            path.clone(),
            ChangedFile {
                path,
                added,
                deleted: 0,
                status: ChangedFileStatus::Added,
            },
        );
    }
    Ok(files)
}

fn scan_untracked(
    cwd: &Path,
    pending: &[Cow<'_, str>],
    next: &AtomicUsize,
    shutdown: &CancellationToken,
) -> Vec<(usize, u32)> {
    let mut path_buf = PathBuf::new();
    let mut read_buf = vec![0u8; 64 * 1024];
    let mut local = Vec::new();
    while !shutdown.is_cancelled() {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        let Some(rel) = pending.get(idx) else {
            break;
        };
        path_buf.clear();
        path_buf.push(cwd);
        path_buf.push(rel.as_ref());
        if let Ok(Some(added)) = count_lines_in_file(&path_buf, MAX_UNTRACKED_BYTES, &mut read_buf) {
            local.push((idx, added));
        }
    }
    local
}

#[cfg(windows)]
fn lowercase_into(buf: &mut String, text: &str) {
    buf.clear();
    buf.extend(text.chars().flat_map(char::to_lowercase));
}

pub(crate) async fn file_diff(
    cwd: &Path,
    rel_path: &str,
    shutdown: &CancellationToken,
) -> io::Result<String> {
    if shutdown.is_cancelled() {
        return Err(cancelled_error());
    }
    let Some(git) = git_binary().await else {
        return Ok(NOT_GIT_REPO_MESSAGE.to_owned());
    };
    match single_file_diff(git, cwd, rel_path, shutdown).await? {
        SingleDiff::NotGitRepo => return Ok(NOT_GIT_REPO_MESSAGE.to_owned()),
        SingleDiff::Output(text) => return Ok(text),
        SingleDiff::Empty => {}
    }
    #[cfg(windows)]
    {
        let disk_rel = tokio::task::spawn_blocking({
            let (cwd, rel) = (cwd.to_path_buf(), rel_path.to_owned());
            move || resolve_disk_relative_case(&cwd, &rel)
        })
        .await
        .map_err(io::Error::other)?;
        // When the file already exists on disk with exact matching case and had no diff,
        // skip the full-repository `git diff --name-only` case-mismatch scan.
        if disk_rel.as_deref() == Some(rel_path) {
            return Ok(NO_CHANGES_MESSAGE.to_owned());
        }
        let tried_disk = disk_rel.filter(|disk| disk != rel_path);
        if let Some(disk_rel) = &tried_disk
            && let SingleDiff::Output(text) = single_file_diff(git, cwd, disk_rel, shutdown).await?
        {
            return Ok(text);
        }
        if let Some(matched) =
            resolve_tracked_diff_case(git, cwd, rel_path, tried_disk.as_deref(), shutdown).await?
            && let SingleDiff::Output(text) = single_file_diff(git, cwd, &matched, shutdown).await?
        {
            return Ok(text);
        }
    }
    Ok(NO_CHANGES_MESSAGE.to_owned())
}

enum SingleDiff {
    NotGitRepo,
    Empty,
    Output(String),
}

async fn single_file_diff(
    git: &Path,
    cwd: &Path,
    rel: &str,
    shutdown: &CancellationToken,
) -> io::Result<SingleDiff> {
    let tail = ["--", rel];
    let (untracked_res, diff_res) = tokio::join!(
        ls_untracked(git, cwd, rel, shutdown),
        run_git_diff(git, cwd, DIFF_PATCH_ARGS, &tail, Some(MAX_PATCH_STDOUT_BYTES), shutdown),
    );
    // Check ls-files first: outside a repo, `git diff HEAD` can error with "Could not access 'HEAD'".
    let Some(untracked) = untracked_res? else {
        return Ok(SingleDiff::NotGitRepo);
    };
    let Some((out, truncated)) = diff_res? else {
        return Ok(SingleDiff::NotGitRepo);
    };
    if !out.is_empty() || truncated {
        return Ok(SingleDiff::Output(format_git_diff(&String::from_utf8_lossy(&out), truncated)));
    }
    if !untracked.is_empty() {
        let path = cwd.join(rel);
        let read = tokio::task::spawn_blocking(move || read_regular_bounded(&path, MAX_UNTRACKED_BYTES))
            .await
            .map_err(io::Error::other)??;
        return match read {
            Some((bytes, truncated)) => Ok(SingleDiff::Output(format_untracked_bytes(&bytes, truncated))),
            None => Ok(SingleDiff::Empty),
        };
    }
    Ok(SingleDiff::Empty)
}

#[cfg(windows)]
async fn resolve_tracked_diff_case(
    git: &Path,
    cwd: &Path,
    rel_path: &str,
    tried_disk: Option<&str>,
    shutdown: &CancellationToken,
) -> io::Result<Option<String>> {
    let Some((names_out, _)) =
        run_git_diff(git, cwd, &["--name-only", "-z"], &["--", "."], None, shutdown).await?
    else {
        return Ok(None);
    };
    let target = rel_path.to_lowercase();
    let mut lower_buf = String::new();
    for raw in names_out.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let candidate = normalize_git_path(raw);
        if candidate != rel_path && tried_disk != Some(candidate.as_ref()) {
            lowercase_into(&mut lower_buf, &candidate);
            if lower_buf == target {
                return Ok(Some(candidate.into_owned()));
            }
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn resolve_disk_relative_case(cwd: &Path, rel_path: &str) -> Option<String> {
    let target_canon = std::fs::canonicalize(cwd.join(rel_path)).ok()?;
    let cwd_canon = std::fs::canonicalize(cwd).ok()?;
    let stripped = target_canon.strip_prefix(&cwd_canon).ok()?;
    let normalized = stripped.to_string_lossy().replace('\\', "/");
    (!normalized.is_empty()).then_some(normalized)
}

async fn git_binary() -> Option<&'static Path> {
    if let Some(path) = GIT_BINARY.get() {
        return Some(path.as_path());
    }
    tokio::task::spawn_blocking(resolve_git_binary).await.ok().flatten()
}

fn resolve_git_binary() -> Option<&'static Path> {
    if let Some(path) = GIT_BINARY.get() {
        return Some(path.as_path());
    }
    let exe = if cfg!(windows) { "git.exe" } else { "git" };
    let found = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(exe))
        .find(|p| is_executable_file(p))
        .or_else(find_git_fallback)?;
    let resolved = resolve_direct_git(found);
    Some(GIT_BINARY.get_or_init(|| resolved).as_path())
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(windows)]
fn find_git_fallback() -> Option<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|root| {
            let base = PathBuf::from(root);
            [
                "Git\\mingw64\\bin\\git.exe",
                "Git\\cmd\\git.exe",
                "Git\\bin\\git.exe",
            ]
            .into_iter()
            .map(move |rel| base.join(rel))
        })
        .find(|p| p.is_file())
}

#[cfg(not(windows))]
fn find_git_fallback() -> Option<PathBuf> {
    None
}

fn resolve_direct_git(found: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let parent_is_cmd = found
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name.eq_ignore_ascii_case("cmd"));
        if parent_is_cmd && let Some(root) = found.parent().and_then(Path::parent) {
            for rel in ["mingw64\\bin\\git.exe", "mingw32\\bin\\git.exe"] {
                let direct = root.join(rel);
                if direct.is_file() {
                    return direct;
                }
            }
        }
    }
    found
}

fn cancelled_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "工作台正在退出。")
}

async fn run_git(
    git: &Path,
    cwd: &Path,
    args: &[&str],
    stdout_limit: Option<usize>,
    shutdown: &CancellationToken,
) -> io::Result<GitOutput> {
    if shutdown.is_cancelled() {
        return Err(cancelled_error());
    }
    let mut cmd = Command::new(git);
    cmd.current_dir(cwd)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env("LC_MESSAGES", "C")
        .env_remove("LANGUAGE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let child = cmd.spawn()?;
    tokio::select! {
        biased;
        () = shutdown.cancelled() => Err(cancelled_error()),
        result = tokio::time::timeout(GIT_COMMAND_TIMEOUT, collect_git_child(child, stdout_limit)) => {
            result.map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("git 命令超时（超过 {} 秒）。", GIT_COMMAND_TIMEOUT.as_secs()),
                )
            })?
        }
    }
}

async fn collect_git_child(
    mut child: tokio::process::Child,
    stdout_limit: Option<usize>,
) -> io::Result<GitOutput> {
    let mut child_stdout = child.stdout.take().expect("git stdout piped");
    let child_stderr = child.stderr.take().expect("git stderr piped");
    let read_stdout = async {
        let mut buf = Vec::new();
        let truncated = if let Some(limit) = stdout_limit {
            child_stdout.take((limit + 1) as u64).read_to_end(&mut buf).await?;
            let truncated = buf.len() > limit;
            buf.truncate(limit);
            truncated
        } else {
            child_stdout.read_to_end(&mut buf).await?;
            drop(child_stdout);
            false
        };
        Ok::<(Vec<u8>, bool), io::Error>((buf, truncated))
    };
    let read_stderr = async {
        let mut buf = Vec::new();
        let _ = child_stderr.take(MAX_STDERR_BYTES as u64).read_to_end(&mut buf).await;
        buf
    };
    tokio::pin!(read_stdout);
    tokio::pin!(read_stderr);
    let mut stderr = None;
    let (stdout, truncated) = loop {
        tokio::select! {
            res = &mut read_stdout => break res?,
            buf = &mut read_stderr, if stderr.is_none() => stderr = Some(buf),
        }
    };
    if truncated {
        let _ = child.start_kill();
    }
    let stderr = match stderr {
        Some(buf) => buf,
        None => read_stderr.await,
    };
    let status = child.wait().await?;
    Ok(GitOutput {
        stdout,
        stderr,
        success: truncated || status.success(),
        truncated,
    })
}

async fn ls_untracked(
    git: &Path,
    cwd: &Path,
    target: &str,
    shutdown: &CancellationToken,
) -> io::Result<Option<Vec<u8>>> {
    let args: Vec<&str> = LS_UNTRACKED_ARGS.iter().copied().chain(["--", target]).collect();
    let out = run_git(git, cwd, &args, None, shutdown).await?;
    if out.success {
        return Ok(Some(out.stdout));
    }
    let (kind, error) = git_error("git ls-files", &out.stderr);
    if matches!(kind, Some(DiffStderr::NotGitRepo)) {
        Ok(None)
    } else {
        Err(error)
    }
}

fn git_error(label: &str, stderr: &[u8]) -> (Option<DiffStderr>, io::Error) {
    let text = String::from_utf8_lossy(stderr);
    let lower = text.to_ascii_lowercase();
    let kind = if lower.contains("not a git repository") || lower.contains("must be run in a work tree") {
        Some(DiffStderr::NotGitRepo)
    } else if lower.contains("bad revision 'head'") || lower.contains("ambiguous argument 'head'") {
        Some(DiffStderr::UnbornHead)
    } else {
        None
    };
    (kind, io::Error::other(format!("{label} 失败：{}", text.trim())))
}

async fn run_git_diff(
    git: &Path,
    cwd: &Path,
    mode_args: &[&str],
    tail_args: &[&str],
    stdout_limit: Option<usize>,
    shutdown: &CancellationToken,
) -> io::Result<Option<(Vec<u8>, bool)>> {
    let mut base = String::from("HEAD");
    loop {
        let args: Vec<&str> = DIFF_COMMON_ARGS
            .iter()
            .copied()
            .chain(mode_args.iter().copied())
            .chain([base.as_str()])
            .chain(tail_args.iter().copied())
            .collect();
        let out = run_git(git, cwd, &args, stdout_limit, shutdown).await?;
        if out.success {
            return Ok(Some((out.stdout, out.truncated)));
        }
        let (kind, error) = git_error("git diff", &out.stderr);
        match kind {
            Some(DiffStderr::NotGitRepo) => return Ok(None),
            Some(DiffStderr::UnbornHead) if base == "HEAD" => {
                // Null stdin gives the empty tree in this repository's object format.
                let hash =
                    run_git(git, cwd, &["hash-object", "-t", "tree", "--stdin"], None, shutdown).await?;
                if !hash.success {
                    return Err(git_error("git hash-object", &hash.stderr).1);
                }
                base = String::from_utf8(hash.stdout).map_err(io::Error::other)?.trim().to_owned();
            }
            _ => return Err(error),
        }
    }
}

fn open_regular_file(path: &Path) -> io::Result<Option<(std::fs::File, u64)>> {
    #[cfg(windows)]
    let (file, meta) = {
        use std::os::windows::fs::OpenOptionsExt as _;
        let file = std::fs::OpenOptions::new().read(true).custom_flags(OPEN_NO_FOLLOW_FLAGS).open(path)?;
        let meta = file.metadata()?;
        (file, meta)
    };
    #[cfg(not(windows))]
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Ok(None);
    }
    #[cfg(not(windows))]
    let file = std::fs::File::open(path)?;
    Ok(Some((file, meta.len())))
}

fn count_lines_in_file(path: &Path, limit: usize, buf: &mut [u8]) -> io::Result<Option<u32>> {
    let Some((mut file, _)) = open_regular_file(path)? else {
        return Ok(None);
    };
    let mut remaining = limit;
    let mut total_bytes = 0usize;
    let mut newlines = 0usize;
    let mut last_byte = 0u8;
    while remaining > 0 {
        let max_read = buf.len().min(remaining);
        let read = match file.read(&mut buf[..max_read]) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let chunk = &buf[..read];
        let Some(chunk_newlines) = scan_text_newlines(chunk) else {
            return Ok(Some(0));
        };
        newlines += chunk_newlines;
        total_bytes += read;
        last_byte = chunk[read - 1];
        remaining -= read;
    }
    Ok(Some(finalize_line_count(newlines, total_bytes, last_byte)))
}

fn read_regular_bounded(path: &Path, limit: usize) -> io::Result<Option<(Vec<u8>, bool)>> {
    let Some((mut file, len)) = open_regular_file(path)? else {
        return Ok(None);
    };
    let cap = usize::try_from(len.min(limit as u64)).unwrap_or(limit).saturating_add(1);
    let mut buf = Vec::with_capacity(cap);
    file.by_ref().take((limit + 1) as u64).read_to_end(&mut buf)?;
    let truncated = buf.len() > limit;
    buf.truncate(limit);
    Ok(Some((buf, truncated)))
}
