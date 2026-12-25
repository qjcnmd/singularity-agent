#[cfg(windows)]
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub(super) fn bash_path() -> Result<PathBuf, String> {
    find_bash_on_windows().ok_or_else(|| {
        "Git Bash is required but bash.exe was not found. Install Git for Windows from https://git-scm.com/install/windows, or add the Git bin directory containing bash.exe to PATH."
            .to_string()
    })
}

#[cfg(unix)]
pub(super) fn bash_path() -> Result<PathBuf, String> {
    find_bash_on_unix()
        .ok_or_else(|| "Bash is required but `bash` was not found at /bin/bash or in PATH.".to_string())
}

#[cfg(unix)]
fn find_bash_on_unix() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;

    static BASH_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(cached) = BASH_PATH.get() {
        return Some(cached.clone());
    }
    let is_executable = |candidate: &Path| {
        std::fs::metadata(candidate)
            .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
    };
    let mut candidates = vec![PathBuf::from("/bin/bash"), PathBuf::from("/usr/bin/bash")];
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if !dir.as_os_str().is_empty() {
                candidates.push(dir.join("bash"));
            }
        }
    }
    let found = candidates.into_iter().find(|candidate| is_executable(candidate))?;
    let _ = BASH_PATH.set(found.clone());
    Some(found)
}

// System32 下的 bash.exe 是 WSL 启动器。
#[cfg(windows)]
fn is_system32_bash_launcher(candidate: &Path, system_root: &str) -> bool {
    if !system_root.is_empty() && !starts_with_ignore_ascii_case(candidate, Path::new(system_root)) {
        return false;
    }
    let Some(file_name) = candidate.file_name() else {
        return false;
    };
    let Some(directory) = candidate.parent().and_then(Path::file_name) else {
        return false;
    };
    file_name.eq_ignore_ascii_case("bash.exe") && directory.eq_ignore_ascii_case("System32")
}

#[cfg(windows)]
fn starts_with_ignore_ascii_case(path: &Path, prefix: &Path) -> bool {
    let mut components = path.components();
    prefix.components().all(|expected| {
        components
            .next()
            .is_some_and(|actual| expected.as_os_str().eq_ignore_ascii_case(actual.as_os_str()))
    })
}

#[cfg(windows)]
fn find_bash_on_windows() -> Option<PathBuf> {
    static BASH_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(cached) = BASH_PATH.get() {
        return Some(cached.clone());
    }
    let mut candidates = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(program_files) = std::env::var_os(var) {
            let root = PathBuf::from(program_files);
            // Tier 2a: probe direct MSYS2 usr\bin\bash.exe BEFORE the 47KB bin\bash.exe launcher shim.
            candidates.push(root.join("Git\\usr\\bin\\bash.exe"));
            candidates.push(root.join("Git\\bin\\bash.exe"));
        }
    }
    let system_root = std::env::var("SystemRoot").unwrap_or_default();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join("bash.exe");
            if is_system32_bash_launcher(&candidate, &system_root) {
                continue;
            }
            candidates.push(candidate);
        }
    }
    let found = candidates.into_iter().find(|candidate| candidate.is_file())?;
    let _ = BASH_PATH.set(found.clone());
    Some(found)
}

/// Prepend `Git\mingw64\bin` and `Git\usr\bin` ahead of `PATH` when invoking `Git\usr\bin\bash.exe`
/// directly so Unix utilities (`find`, `sort`, `ls`, ...) take precedence over `C:\Windows\System32`.
#[cfg(windows)]
pub(super) fn augmented_git_bash_path(bash_exe: &Path) -> Option<OsString> {
    use std::sync::{Mutex, OnceLock};

    struct CachedPath {
        bash_exe: PathBuf,
        raw_path: OsString,
        augmented: Option<OsString>,
    }

    static CACHE: OnceLock<Mutex<Option<CachedPath>>> = OnceLock::new();
    let current = std::env::var_os("PATH").unwrap_or_default();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some(entry) = guard.as_ref()
        && entry.bash_exe == bash_exe
        && entry.raw_path == current
    {
        return entry.augmented.clone();
    }
    let computed = compute_augmented_git_bash_path(bash_exe, &current);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(CachedPath {
            bash_exe: bash_exe.to_path_buf(),
            raw_path: current,
            augmented: computed.clone(),
        });
    }
    computed
}

#[cfg(windows)]
fn compute_augmented_git_bash_path(bash_exe: &Path, current: &OsString) -> Option<OsString> {
    let usr_bin = bash_exe.parent()?;
    if !usr_bin.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin")) {
        return None;
    }
    let usr_dir = usr_bin.parent()?;
    if !usr_dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("usr")) {
        return None;
    }
    let mingw_bin = usr_dir.parent()?.join("mingw64").join("bin");
    let mut dirs = Vec::new();
    if mingw_bin.is_dir() {
        dirs.push(mingw_bin);
    }
    if usr_bin.is_dir() {
        dirs.push(usr_bin.to_path_buf());
    }
    if dirs.is_empty() {
        return None;
    }
    let prefix_keys: Vec<String> = dirs.iter().map(|d| app_core::workspace_key(d)).collect();
    for dir in std::env::split_paths(current) {
        if !dir.as_os_str().is_empty() {
            let key = app_core::workspace_key(&dir);
            if !prefix_keys.iter().any(|p| p == &key) {
                dirs.push(dir);
            }
        }
    }
    std::env::join_paths(dirs).ok()
}
