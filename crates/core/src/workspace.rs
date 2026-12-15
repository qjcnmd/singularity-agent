use std::path::{Path, PathBuf};

use crate::display_path;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceKey(String);

impl WorkspaceKey {
    pub fn from_path(path: &Path) -> Self {
        let normalized: PathBuf = path.components().collect();
        #[cfg(windows)]
        let mut key = display_path(&normalized).to_lowercase();
        #[cfg(not(windows))]
        let mut key = display_path(&normalized);
        if key.starts_with("//") && key.len() > 2 && key.ends_with('/') {
            key.pop();
        }
        Self(key)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for WorkspaceKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

pub fn workspace_key(path: &Path) -> String {
    WorkspaceKey::from_path(path).0
}

pub fn canonicalize_workspace(path: impl AsRef<Path>) -> Result<PathBuf, String> {
    let requested = path.as_ref();
    let native = std::fs::canonicalize(requested)
        .map_err(|error| format!("workspace directory is unavailable ({}): {error}", requested.display()))?;
    let metadata = std::fs::metadata(&native).map_err(|error| {
        format!("workspace directory cannot be inspected ({}): {error}", requested.display())
    })?;
    if !metadata.is_dir() {
        return Err(format!("workspace path is not a directory: {}", requested.display()));
    }
    Ok(native)
}

pub(crate) fn project_root(cwd: &Path) -> Result<PathBuf, String> {
    for ancestor in cwd.ancestors() {
        let marker = ancestor.join(crate::PROJECT_ROOT_MARKER);
        match std::fs::symlink_metadata(&marker) {
            Ok(_) => return Ok(ancestor.to_path_buf()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("cannot inspect project root marker ({}): {error}", marker.display()));
            }
        }
    }
    Ok(cwd.to_path_buf())
}
