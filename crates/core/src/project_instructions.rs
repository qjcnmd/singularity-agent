use std::io;
use std::path::{Path, PathBuf};

pub const PROJECT_INSTRUCTIONS_FILE_NAME: &str = "AGENTS.md";

pub fn load_agent_instructions(cwd: &Path, home: &Path) -> Result<Vec<InstructionFile>, String> {
    load_agent_instructions_selected(cwd, home, true, true)
}

/// Loads only the requested instruction scopes so disabled modules never touch unreadable files.
pub fn load_agent_instructions_selected(
    cwd: &Path,
    home: &Path,
    include_global: bool,
    include_project: bool,
) -> Result<Vec<InstructionFile>, String> {
    if !include_global && !include_project {
        return Ok(Vec::new());
    }
    let cwd = crate::canonicalize_workspace(cwd)?;
    let root = crate::workspace::project_root(&cwd)?;
    let global_dir = match std::fs::canonicalize(home) {
        Ok(canonical_home) => canonical_home,
        Err(error) if error.kind() == io::ErrorKind::NotFound => home.to_path_buf(),
        Err(error) => {
            return Err(format!(
                "cannot inspect project instruction directory ({}): {error}",
                crate::display_path(home),
            ));
        }
    };
    let directories = instruction_directories(&root, &cwd, &global_dir, include_global, include_project);
    let mut files = Vec::new();
    for (directory, global) in directories {
        let path = directory.join(PROJECT_INSTRUCTIONS_FILE_NAME);
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "cannot read project instruction file ({}): {error}",
                    crate::display_path(&path),
                ));
            }
        };
        let stripped = crate::strip_utf8_bom(&content);
        if !stripped.trim().is_empty() {
            let content = if stripped.len() == content.len() {
                content
            } else {
                stripped.to_owned()
            };
            files.push(InstructionFile { path, content, global });
        }
    }
    Ok(files)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFile {
    pub path: PathBuf,
    pub content: String,
    pub global: bool,
}

fn instruction_directories<'a>(
    workspace_root: &Path,
    cwd: &'a Path,
    home: &'a Path,
    include_global: bool,
    include_project: bool,
) -> Vec<(&'a Path, bool)> {
    let mut directories = Vec::new();
    if include_project {
        let home_key = crate::WorkspaceKey::from_path(home);
        for directory in cwd.ancestors() {
            if crate::WorkspaceKey::from_path(directory) != home_key {
                directories.push((directory, false));
            }
            if directory == workspace_root {
                break;
            }
        }
    }
    if include_global {
        directories.push((home, true));
    }
    directories.reverse();
    directories
}
