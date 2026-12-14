mod parse;

use std::collections::BTreeMap;
#[cfg(windows)]
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use protocol::{ChangedFile, ChangedFileStatus};

use self::parse::{
    MAX_DIFF_BYTES, count_lines_in_bytes, format_git_diff, format_untracked_bytes, parse_raw_numstat,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_UNTRACKED_BYTES: usize = 1024 * 1024;
const MAX_PATCH_STDOUT_BYTES: usize = MAX_DIFF_BYTES + 64 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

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
];
const DIFF_PATCH_ARGS: &[&str] = &["--no-color", "-U3", "--no-textconv", "--no-ext-diff"];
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

enum DiffAttempt<T> {
    Ok(T),
    NotGitRepo,
    UnbornHead,
}

struct GitOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    success: bool,
    truncated: bool,
}

pub(crate) fn changed_files(cwd: &Path) -> io::Result<Vec<ChangedFile>> {
    let Some(git) = git_binary() else {
        return Ok(Vec::new());
    };
    let DiffAndUntracked { untracked: untracked_res, diff: diff_res } =
        run_diff_and_untracked(git, cwd, DIFF_SUMMARY_ARGS, ".", None);
    let Some(untracked_out) = untracked_res? else {
        return Ok(Vec::new());
    };
    let mut files = BTreeMap::<String, ChangedFile>::new();

    if let Some((raw_numstat, _)) = diff_res? {
        parse_raw_numstat(&raw_numstat, &mut files);
    }

    #[cfg(windows)]
    let tracked_lower: HashSet<String> = if untracked_out.is_empty() {
        HashSet::new()
    } else {
        files.keys().map(|key| key.to_lowercase()).collect()
    };

    for raw in untracked_out.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let rel = String::from_utf8_lossy(raw).replace('\\', "/");
        if rel.is_empty() || files.contains_key(&rel) {
            continue;
        }
        #[cfg(windows)]
        if tracked_lower.contains(&rel.to_lowercase()) {
            continue;
        }
        let Ok(Some((bytes, _))) = read_regular_bounded(&cwd.join(&rel), MAX_UNTRACKED_BYTES) else {
            continue;
        };
        let added = count_lines_in_bytes(&bytes);
        files.insert(
            rel.clone(),
            ChangedFile {
                path: rel,
                added,
                deleted: 0,
                status: ChangedFileStatus::Added,
            },
        );
    }
    Ok(files.into_values().collect())
}

pub(crate) fn file_diff(cwd: &Path, rel_path: &str) -> io::Result<String> {
    let Some(git) = git_binary() else {
        return Ok("当前目录不是 Git 仓库。".to_owned());
    };
    match single_file_diff(git, cwd, rel_path)? {
        SingleDiff::NotGitRepo => return Ok("当前目录不是 Git 仓库。".to_owned()),
        SingleDiff::Output(text) => return Ok(text),
        SingleDiff::Empty => {}
    }
    #[cfg(windows)]
    {
        let tried_disk = match resolve_disk_relative_case(cwd, rel_path) {
            Some(disk_rel) if disk_rel != rel_path => {
                if let SingleDiff::Output(text) = single_file_diff(git, cwd, &disk_rel)? {
                    return Ok(text);
                }
                Some(disk_rel)
            }
            _ => None,
        };
        if let Some(matched) = resolve_tracked_diff_case(git, cwd, rel_path, tried_disk.as_deref())?
            && let SingleDiff::Output(text) = single_file_diff(git, cwd, &matched)?
        {
            return Ok(text);
        }
    }
    Ok("该文件当前无改动。".to_owned())
}

enum SingleDiff {
    NotGitRepo,
    Empty,
    Output(String),
}

fn single_file_diff(git: &Path, cwd: &Path, rel: &str) -> io::Result<SingleDiff> {
    let DiffAndUntracked { untracked: untracked_res, diff: diff_res } =
        run_diff_and_untracked(git, cwd, DIFF_PATCH_ARGS, rel, Some(MAX_PATCH_STDOUT_BYTES));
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
        return match read_regular_bounded(&cwd.join(rel), MAX_UNTRACKED_BYTES)? {
            Some((bytes, truncated)) => Ok(SingleDiff::Output(format_untracked_bytes(&bytes, truncated))),
            None => Ok(SingleDiff::Empty),
        };
    }
    Ok(SingleDiff::Empty)
}

struct DiffAndUntracked {
    untracked: io::Result<Option<Vec<u8>>>,
    diff: io::Result<Option<(Vec<u8>, bool)>>,
}

fn run_diff_and_untracked(
    git: &Path,
    cwd: &Path,
    mode_args: &[&str],
    target: &str,
    stdout_limit: Option<usize>,
) -> DiffAndUntracked {
    std::thread::scope(|scope| {
        let diff_handle = scope.spawn(|| {
            run_git_diff_with_empty_tree_fallback(git, cwd, mode_args, &["--", target], stdout_limit)
        });
        let untracked = ls_untracked(git, cwd, target);
        let diff = diff_handle.join().expect("git diff worker thread completes");
        DiffAndUntracked { untracked, diff }
    })
}

#[cfg(windows)]
fn resolve_tracked_diff_case(
    git: &Path,
    cwd: &Path,
    rel_path: &str,
    tried_disk: Option<&str>,
) -> io::Result<Option<String>> {
    let Some((names_out, _)) =
        run_git_diff_with_empty_tree_fallback(git, cwd, &["--name-only", "-z"], &["--", "."], None)?
    else {
        return Ok(None);
    };
    let target = rel_path.to_lowercase();
    for raw in names_out.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let candidate = String::from_utf8_lossy(raw).replace('\\', "/");
        if candidate != rel_path
            && tried_disk != Some(candidate.as_str())
            && candidate.to_lowercase() == target
        {
            return Ok(Some(candidate));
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

fn git_binary() -> Option<&'static Path> {
    if let Some(path) = GIT_BINARY.get() {
        return Some(path.as_path());
    }
    let exe = if cfg!(windows) { "git.exe" } else { "git" };
    let mut path_hits = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(exe));
    let found = path_hits.find(|p| is_executable_file(p)).or_else(find_git_fallback)?;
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
                base.join("Git\\mingw64\\bin\\git.exe"),
                base.join("Git\\cmd\\git.exe"),
                base.join("Git\\bin\\git.exe"),
            ]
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

fn run_git(git: &Path, cwd: &Path, args: &[&str], stdout_limit: Option<usize>) -> io::Result<GitOutput> {
    let mut cmd = Command::new(git);
    cmd.current_dir(cwd)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_MESSAGES", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let Some(limit) = stdout_limit else {
        let out = cmd.output()?;
        return Ok(GitOutput {
            stdout: out.stdout,
            stderr: out.stderr,
            success: out.status.success(),
            truncated: false,
        });
    };
    let mut child = cmd.spawn()?;
    let mut child_stdout = child.stdout.take().expect("git stdout piped");
    let mut child_stderr = child.stderr.take().expect("git stderr piped");
    let mut stdout = Vec::new();
    let (stdout_res, stderr) = std::thread::scope(|scope| {
        let stderr_handle = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = child_stderr.by_ref().take(MAX_STDERR_BYTES as u64).read_to_end(&mut buf);
            buf
        });
        let stdout_res = child_stdout.by_ref().take((limit + 1) as u64).read_to_end(&mut stdout);
        drop(child_stdout);
        let truncated = stdout.len() > limit;
        if truncated {
            stdout.truncate(limit);
            let _ = child.kill();
        }
        let stderr = stderr_handle.join().expect("git stderr reader thread completes");
        (stdout_res.map(|_| truncated), stderr)
    });
    let truncated = stdout_res?;
    let status = child.wait()?;
    Ok(GitOutput {
        stdout,
        stderr,
        success: truncated || status.success(),
        truncated,
    })
}

fn ls_untracked(git: &Path, cwd: &Path, target: &str) -> io::Result<Option<Vec<u8>>> {
    let args: Vec<&str> = LS_UNTRACKED_ARGS.iter().copied().chain(["--", target]).collect();
    let out = run_git(git, cwd, &args, None)?;
    if out.success {
        return Ok(Some(out.stdout));
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    match classify_diff_stderr(&stderr) {
        Some(DiffAttempt::NotGitRepo) => Ok(None),
        _ => Err(io::Error::other(format!("git ls-files 失败：{}", stderr.trim()))),
    }
}

fn classify_diff_stderr(stderr: &str) -> Option<DiffAttempt<()>> {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("not a git repository") || lower.contains("must be run in a work tree") {
        Some(DiffAttempt::NotGitRepo)
    } else if lower.contains("bad revision 'head'") || lower.contains("ambiguous argument 'head'") {
        Some(DiffAttempt::UnbornHead)
    } else {
        None
    }
}

fn run_git_diff_with_empty_tree_fallback(
    git: &Path,
    cwd: &Path,
    mode_args: &[&str],
    tail_args: &[&str],
    stdout_limit: Option<usize>,
) -> io::Result<Option<(Vec<u8>, bool)>> {
    let run_with_base = |base: &str| -> io::Result<DiffAttempt<(Vec<u8>, bool)>> {
        let args: Vec<&str> = DIFF_COMMON_ARGS
            .iter()
            .copied()
            .chain(mode_args.iter().copied())
            .chain([base])
            .chain(tail_args.iter().copied())
            .collect();
        let out = run_git(git, cwd, &args, stdout_limit)?;
        if out.success {
            return Ok(DiffAttempt::Ok((out.stdout, out.truncated)));
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        match classify_diff_stderr(&stderr) {
            Some(DiffAttempt::NotGitRepo) => Ok(DiffAttempt::NotGitRepo),
            Some(DiffAttempt::UnbornHead) => Ok(DiffAttempt::UnbornHead),
            _ => Err(io::Error::other(format!("git diff 失败：{}", stderr.trim()))),
        }
    };
    match run_with_base("HEAD")? {
        DiffAttempt::Ok(out) => Ok(Some(out)),
        DiffAttempt::NotGitRepo => Ok(None),
        DiffAttempt::UnbornHead => match run_with_base(EMPTY_TREE_SHA1)? {
            DiffAttempt::Ok(out) => Ok(Some(out)),
            DiffAttempt::NotGitRepo => Ok(None),
            DiffAttempt::UnbornHead => Ok(Some((Vec::new(), false))),
        },
    }
}

fn read_regular_bounded(path: &Path, limit: usize) -> io::Result<Option<(Vec<u8>, bool)>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Ok(None);
    }
    let mut file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.by_ref().take((limit + 1) as u64).read_to_end(&mut buf)?;
    let truncated = buf.len() > limit;
    if truncated {
        buf.truncate(limit);
    }
    Ok(Some((buf, truncated)))
}
