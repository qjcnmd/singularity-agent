use std::collections::{BTreeMap, BTreeSet};

use protocol::{ChangedFile, SessionFileDiffResult, ThreadSummary};

use crate::state::copy::{CHANGED_FILES_TAB_TITLE, NEW_TASK_TITLE};

const MAX_DIFF_CACHE_ENTRIES: usize = 80;
const MAX_CHANGED_FILES_CACHE_ENTRIES: usize = 20;

pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

pub fn workspace_key(root: &str) -> String {
    normalize_path(root).to_lowercase()
}

pub fn workspace_relative_path(path: &str, cwd: &str) -> Option<String> {
    let root = normalize_path(cwd).trim_end_matches('/').to_owned();
    let mut normalized = normalize_path(path).trim().to_owned();
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_owned();
    }
    if normalized.is_empty() || normalized == "~" || normalized.starts_with("~/") {
        return None;
    }
    let is_abs = has_windows_drive_prefix(&normalized) || normalized.starts_with('/');
    if is_abs {
        let prefix = format!("{}/", root.to_lowercase());
        if !normalized.to_lowercase().starts_with(&prefix) {
            return None;
        }
        let byte_start = prefix.len();
        normalized = normalized.get(byte_start..)?.to_owned();
    }
    if normalized.is_empty()
        || normalized == ".."
        || normalized.starts_with("../")
        || normalized.contains("/../")
        || normalized.ends_with("/..")
    {
        return None;
    }
    Some(normalized)
}

pub fn path_base_name(path: &str) -> String {
    let normalized = normalize_path(path);
    let trimmed = normalized.trim_end_matches('/');
    match trimmed.rsplit_once('/') {
        Some((_, base)) if !base.is_empty() => base.to_owned(),
        _ if !trimmed.is_empty() => trimmed.to_owned(),
        _ => path.to_owned(),
    }
}

pub fn split_path_name_dir(path: &str) -> (String, String) {
    let normalized = normalize_path(path);
    match normalized.rsplit_once('/') {
        Some((dir, name)) => (name.to_owned(), dir.to_owned()),
        None => (normalized, String::new()),
    }
}

pub fn path_extension(path: &str) -> String {
    let base = path_base_name(path);
    match base.rsplit_once('.') {
        Some((_, ext))
            if !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') =>
        {
            ext.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

pub fn display_path(path: &str, cwd: &str, user_home: Option<&str>) -> String {
    let normalized = normalize_path(path);
    let normalized_lower = normalized.to_lowercase();
    let root = normalize_path(cwd).trim_end_matches('/').to_lowercase();
    let root_prefix = format!("{root}/");
    if !root.is_empty() && normalized_lower.starts_with(&root_prefix) {
        return normalized.get(root_prefix.len()..).unwrap_or(path).to_owned();
    }
    if let Some(home_raw) = user_home {
        let home = normalize_path(home_raw).trim_end_matches('/').to_owned();
        let home_lower = home.to_lowercase();
        if !home.is_empty() {
            if normalized_lower == home_lower {
                return "~".to_owned();
            }
            let home_prefix = format!("{home_lower}/");
            if normalized_lower.starts_with(&home_prefix) {
                return format!("~{}", normalized.get(home.len()..).unwrap_or(""));
            }
        }
    }
    path.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownLinkTarget {
    External(String),
    File(String),
    None,
}

pub fn classify_markdown_href(raw_href: &str) -> MarkdownLinkTarget {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.chars().any(|c| c < '\x20' || c == '\x7f') {
        return MarkdownLinkTarget::None;
    }
    let slash = normalize_path(trimmed).replace("%5c", "/").replace("%5C", "/");
    if slash.starts_with("//") {
        return MarkdownLinkTarget::None;
    }
    if has_windows_drive_prefix(&slash) {
        return local_file_target(strip_query_hash_and_line(&slash));
    }
    let before_qh = slash.split(['?', '#']).next().unwrap_or("");
    if is_bare_file_with_line(before_qh) {
        return local_file_target(strip_query_hash_and_line(trimmed));
    }
    if let Some(colon) = slash.find(':') {
        let boundary = slash.find(['/', '?', '#']).unwrap_or(slash.len());
        if colon < boundary {
            let scheme = slash.get(..colon).unwrap_or("").to_ascii_lowercase();
            if scheme == "file" {
                let raw = slash.get(colon + 1..).unwrap_or("");
                let rest = raw.strip_prefix("//localhost/").or_else(|| raw.strip_prefix("///"));
                return match rest {
                    Some(p) if !p.starts_with('/') => local_file_target(strip_query_hash_and_line(p)),
                    _ => MarkdownLinkTarget::None,
                };
            }
            if matches!(scheme.as_str(), "http" | "https" | "mailto" | "irc" | "ircs" | "xmpp") {
                if (scheme == "http" || scheme == "https")
                    && !trimmed.to_ascii_lowercase().starts_with(&format!("{scheme}://"))
                {
                    return MarkdownLinkTarget::None;
                }
                if let Some(host) = extract_http_host(trimmed)
                    && host.eq_ignore_ascii_case("tauri.localhost")
                {
                    return MarkdownLinkTarget::None;
                }
                return MarkdownLinkTarget::External(trimmed.to_owned());
            }
            return MarkdownLinkTarget::None;
        }
    }
    local_file_target(strip_query_hash_and_line(&slash))
}

fn has_windows_drive_prefix(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

fn is_bare_file_with_line(s: &str) -> bool {
    let mut parts = s.split(':');
    let Some(file) = parts.next() else {
        return false;
    };
    if file.contains(['\\', '/', '?', '#']) {
        return false;
    }
    let Some((_, ext)) = file.rsplit_once('.') else {
        return false;
    };
    if ext.is_empty() || ext.len() > 10 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    let nums: Vec<&str> = parts.collect();
    (1..=2).contains(&nums.len())
        && nums.iter().all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn strip_query_hash_and_line(value: &str) -> String {
    let without_qh = value.split(['?', '#']).next().unwrap_or("");
    let normalized = normalize_path(without_qh);
    let mut parts: Vec<&str> = normalized.split(':').collect();
    let mut stripped = 0;
    while stripped < 2 && parts.len() > 1 {
        if let Some(last) = parts.last()
            && !last.is_empty()
            && last.chars().all(|c| c.is_ascii_digit())
        {
            parts.pop();
            stripped += 1;
        } else {
            break;
        }
    }
    parts.join(":")
}

fn local_file_target(path: String) -> MarkdownLinkTarget {
    if path.is_empty() || path.starts_with("//") {
        MarkdownLinkTarget::None
    } else {
        MarkdownLinkTarget::File(path)
    }
}

fn extract_http_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map(|(_, r)| r)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some(host_port.split(':').next().unwrap_or(host_port))
}

pub fn resolve_tab_id(path: &str, cwd: &str, user_home: Option<&str>) -> Option<String> {
    let mut target = normalize_path(path.trim());
    if target.is_empty() {
        return None;
    }
    if let Some(rest) = target.strip_prefix("~/")
        && let Some(home) = user_home
    {
        target = format!("{}/{}", normalize_path(home).trim_end_matches('/'), rest);
    }
    let abs = if has_windows_drive_prefix(&target) || target.starts_with('/') {
        target
    } else {
        format!("{}/{}", normalize_path(cwd).trim_end_matches('/'), target)
    };
    Some(format!("file:{}", abs.to_lowercase()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTab {
    File {
        id: String,
        path: String,
        cwd: String,
        title: String,
        opened: u64,
    },
    Changes {
        id: String,
        cwd: String,
        title: String,
        focus_path: Option<String>,
        opened: u64,
    },
}

impl FileTab {
    pub fn id(&self) -> &str {
        match self {
            Self::File { id, .. } | Self::Changes { id, .. } => id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::File { title, .. } | Self::Changes { title, .. } => title,
        }
    }

    pub fn cwd(&self) -> &str {
        match self {
            Self::File { cwd, .. } | Self::Changes { cwd, .. } => cwd,
        }
    }

    pub fn is_changes(&self) -> bool {
        matches!(self, Self::Changes { .. })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileTabState {
    pub tabs: Vec<FileTab>,
    pub active_id: Option<String>,
}

impl FileTabState {
    pub fn open_file(&mut self, path: &str, cwd: &str, user_home: Option<&str>, title: Option<&str>) -> bool {
        let Some(id) = resolve_tab_id(path, cwd, user_home) else {
            return false;
        };
        let norm_path = normalize_path(path);
        let label = title.map_or_else(|| path_base_name(&norm_path), str::to_owned);
        self.upsert(FileTab::File {
            id,
            path: norm_path,
            cwd: normalize_path(cwd),
            title: label,
            opened: 0,
        });
        true
    }

    pub fn open_changed_files(&mut self, cwd: &str, focus_path: Option<String>) {
        let id = format!("changes:{}", workspace_key(cwd));
        self.upsert(FileTab::Changes {
            id,
            cwd: cwd.to_owned(),
            title: CHANGED_FILES_TAB_TITLE.to_owned(),
            focus_path,
            opened: 0,
        });
    }

    pub fn select(&mut self, id: &str) {
        self.active_id = Some(id.to_owned());
    }

    pub fn close(&mut self, id: &str) -> bool {
        self.retain_where(|tab| tab.id() != id)
    }

    pub fn close_workspace_changes(&mut self, workspace_root: &str) -> bool {
        let key = workspace_key(workspace_root);
        self.retain_where(|tab| !matches!(tab, FileTab::Changes { cwd, .. } if workspace_key(cwd) == key))
    }

    pub fn retain_existing_workspaces(&mut self, existing: &BTreeSet<String>) -> bool {
        if !self.tabs.iter().any(FileTab::is_changes) {
            return false;
        }
        self.retain_where(|tab| match tab {
            FileTab::Changes { cwd, .. } => existing.contains(&workspace_key(cwd)),
            FileTab::File { .. } => true,
        })
    }

    pub fn active_tab(&self) -> Option<&FileTab> {
        let active = self.active_id.as_deref()?;
        self.tabs.iter().find(|tab| tab.id() == active)
    }

    fn upsert(&mut self, tab: FileTab) {
        let tab_id = tab.id().to_owned();
        if let Some(existing) = self.tabs.iter_mut().find(|item| item.id() == tab_id) {
            match (existing, tab) {
                (
                    FileTab::Changes { focus_path, opened, .. },
                    FileTab::Changes { focus_path: next_focus, .. },
                ) => {
                    *focus_path = next_focus;
                    *opened += 1;
                }
                (FileTab::File { opened, .. }, _) | (FileTab::Changes { opened, .. }, _) => {
                    *opened += 1;
                }
            }
        } else {
            self.tabs.push(tab);
        }
        self.active_id = Some(tab_id);
    }

    fn retain_where(&mut self, keep: impl Fn(&FileTab) -> bool) -> bool {
        let previous_active = self.active_id.clone();
        let previous_index =
            previous_active.as_deref().and_then(|id| self.tabs.iter().position(|tab| tab.id() == id));
        let original_len = self.tabs.len();
        let fallback_id = previous_index.and_then(|idx| {
            self.tabs
                .get(idx + 1..)
                .and_then(|tail| tail.iter().find(|tab| keep(tab)))
                .or_else(|| self.tabs.get(..idx).and_then(|head| head.iter().rev().find(|tab| keep(tab))))
                .map(|tab| tab.id().to_owned())
        });
        self.tabs.retain(|tab| keep(tab));
        if self.tabs.len() == original_len {
            return false;
        }
        if let Some(active) = previous_active
            && self.tabs.iter().any(|tab| tab.id() == active)
        {
            return true;
        }
        self.active_id = fallback_id;
        true
    }
}

/// Bounded cache for workspace changed files and file diffs with monotonic clear-seq guards.
#[derive(Debug, Default)]
pub struct WorkspaceChangesCache {
    next_seq: u64,
    cleared_all_seq: u64,
    cleared_seq: BTreeMap<String, u64>,
    latest_seq: BTreeMap<String, u64>,
    latest_files: BTreeMap<String, Vec<ChangedFile>>,
    files_by_version: BTreeMap<String, Vec<ChangedFile>>,
    files_order: Vec<String>,
    diffs: BTreeMap<String, SessionFileDiffResult>,
    diffs_order: Vec<String>,
}

impl WorkspaceChangesCache {
    pub fn begin_request(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    pub fn clear(&mut self, workspace_root: Option<&str>) {
        let clear_seq = self.begin_request();
        match workspace_root {
            None => {
                self.cleared_all_seq = clear_seq;
                self.cleared_seq.clear();
                self.latest_seq.clear();
                self.latest_files.clear();
                self.files_by_version.clear();
                self.files_order.clear();
                self.diffs.clear();
                self.diffs_order.clear();
            }
            Some(root) => {
                let ws_key = workspace_key(root);
                let prefix = format!("{ws_key}\0");
                self.latest_files.remove(&ws_key);
                self.cleared_seq.insert(ws_key.clone(), clear_seq);
                self.latest_seq.insert(ws_key, clear_seq);
                remove_prefixed(&mut self.files_by_version, &mut self.files_order, &prefix);
                remove_prefixed(&mut self.diffs, &mut self.diffs_order, &prefix);
            }
        }
    }

    pub fn store_changed_files(
        &mut self,
        workspace_root: &str,
        version: &str,
        seq: u64,
        files: Vec<ChangedFile>,
    ) -> bool {
        let ws_key = workspace_key(workspace_root);
        let floor = self.cleared_all_seq.max(self.latest_seq.get(&ws_key).copied().unwrap_or(0));
        if seq <= floor {
            return false;
        }
        self.latest_seq.insert(ws_key.clone(), seq);
        let key = format!("{ws_key}\0{version}");
        insert_bounded(
            &mut self.files_by_version,
            &mut self.files_order,
            key,
            files.clone(),
            MAX_CHANGED_FILES_CACHE_ENTRIES,
        );
        self.latest_files.insert(ws_key, files);
        true
    }

    pub fn store_diff(
        &mut self,
        workspace_root: &str,
        path: &str,
        version: &str,
        seq: u64,
        diff: SessionFileDiffResult,
    ) -> bool {
        let ws_key = workspace_key(workspace_root);
        let floor = self.cleared_all_seq.max(self.cleared_seq.get(&ws_key).copied().unwrap_or(0));
        if seq <= floor {
            return false;
        }
        let key = format!("{ws_key}\0{}\0{version}", normalize_path(path));
        insert_bounded(&mut self.diffs, &mut self.diffs_order, key, diff, MAX_DIFF_CACHE_ENTRIES);
        true
    }

    pub fn latest_changed_files(&self, workspace_root: &str) -> Option<&[ChangedFile]> {
        self.latest_files.get(&workspace_key(workspace_root)).map(Vec::as_slice)
    }

    pub fn cached_changed_files(&self, workspace_root: &str, version: &str) -> Option<&[ChangedFile]> {
        let key = format!("{}\0{version}", workspace_key(workspace_root));
        self.files_by_version.get(&key).map(Vec::as_slice)
    }

    pub fn cached_diff(
        &self,
        workspace_root: &str,
        path: &str,
        version: &str,
    ) -> Option<&SessionFileDiffResult> {
        let key = format!("{}\0{}\0{version}", workspace_key(workspace_root), normalize_path(path));
        self.diffs.get(&key)
    }
}

fn insert_bounded<V>(
    map: &mut BTreeMap<String, V>,
    order: &mut Vec<String>,
    key: String,
    value: V,
    limit: usize,
) {
    if !map.contains_key(&key) {
        if map.len() >= limit && !order.is_empty() {
            let oldest = order.remove(0);
            map.remove(&oldest);
        }
        order.push(key.clone());
    }
    map.insert(key, value);
}

fn remove_prefixed<V>(map: &mut BTreeMap<String, V>, order: &mut Vec<String>, prefix: &str) {
    map.retain(|k, _| !k.starts_with(prefix));
    order.retain(|k| !k.starts_with(prefix));
}

pub fn session_titles(sessions: &[ThreadSummary]) -> BTreeMap<String, String> {
    let mut untitled: Vec<&ThreadSummary> = sessions
        .iter()
        .filter(|s| s.title.as_deref().is_none_or(|t| t.trim().is_empty()))
        .collect();
    untitled.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.thread_id.cmp(&b.thread_id)));
    let untitled_len = untitled.len();
    let order: BTreeMap<&str, usize> =
        untitled.into_iter().enumerate().map(|(idx, s)| (s.thread_id.as_str(), idx)).collect();

    let mut result = BTreeMap::new();
    for session in sessions {
        let title = session
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let idx = order.get(session.thread_id.as_str()).copied().unwrap_or(0);
                if untitled_len > 1 {
                    format!("{NEW_TASK_TITLE} {}", idx + 1)
                } else {
                    NEW_TASK_TITLE.to_owned()
                }
            });
        result.insert(session.thread_id.clone(), title);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ChangedFileStatus;

    #[test]
    fn path_and_tab_helpers_match_expected_behavior() {
        assert_eq!(workspace_relative_path("./src/lib.rs", "C:\\Repo"), Some("src/lib.rs".into()));
        assert_eq!(workspace_relative_path("../outside.rs", "C:/Repo"), None);
        assert_eq!(display_path("C:/Users/me/proj/a.rs", "C:/other", Some("C:/Users/me")), "~/proj/a.rs");
        assert_eq!(
            classify_markdown_href("https://example.com/a"),
            MarkdownLinkTarget::External("https://example.com/a".into())
        );
        assert_eq!(classify_markdown_href("http://tauri.localhost/foo"), MarkdownLinkTarget::None);
        assert_eq!(classify_markdown_href("main.rs:12:4"), MarkdownLinkTarget::File("main.rs".into()));

        let mut tabs = FileTabState::default();
        assert!(tabs.open_file("src/a.rs", "C:/repo", None, None));
        tabs.open_changed_files("C:/repo", Some("src/a.rs".into()));
        assert_eq!(tabs.tabs.len(), 2);
        assert!(tabs.active_tab().is_some_and(FileTab::is_changes));
        assert!(tabs.close_workspace_changes("c:\\repo"));
        assert_eq!(tabs.tabs.len(), 1);
        assert!(tabs.active_tab().is_some_and(|t| !t.is_changes()));
    }

    #[test]
    fn changes_cache_respects_clear_seq_and_bounds() {
        let mut cache = WorkspaceChangesCache::default();
        let stale = cache.begin_request();
        cache.clear(Some("C:/repo"));
        assert!(!cache.store_changed_files(
            "c:\\repo",
            "v1",
            stale,
            vec![ChangedFile {
                path: "a.rs".into(),
                added: 1,
                deleted: 0,
                status: ChangedFileStatus::Modified,
            }],
        ));
        let fresh = cache.begin_request();
        assert!(cache.store_changed_files("c:\\repo", "v1", fresh, Vec::new()));
        assert!(cache.latest_changed_files("C:/repo").is_some());
    }

    #[test]
    fn store_diff_survives_newer_changed_files_seq_but_respects_clear() {
        let mut cache = WorkspaceChangesCache::default();
        let diff_seq = cache.begin_request();
        let files_seq = cache.begin_request();
        assert!(cache.store_changed_files("C:/repo", "", files_seq, Vec::new()));
        let sample = SessionFileDiffResult {
            path: "readme.md".into(),
            output: "+1 -0\n@@ -1,0 +1,1 @@\n+# hi\n".into(),
        };
        assert!(cache.store_diff("C:/repo", "readme.md", "", diff_seq, sample.clone()));
        assert!(cache.cached_diff("C:/repo", "readme.md", "").is_some());

        let stale_seq = cache.begin_request();
        cache.clear(Some("C:/repo"));
        assert!(!cache.store_diff("C:/repo", "readme.md", "", stale_seq, sample));
    }

    #[test]
    fn open_file_normalizes_and_deduplicates_windows_and_posix_paths() {
        let mut tabs = FileTabState::default();
        assert!(tabs.open_file("src\\ui\\mod.rs", "C:\\Repo\\", None, None));
        assert_eq!(tabs.tabs.len(), 1);
        assert!(tabs.open_file("src/ui/mod.rs", "c:/repo", None, None));
        assert_eq!(tabs.tabs.len(), 1);
        match tabs.active_tab() {
            Some(FileTab::File { cwd, path, .. }) => {
                assert_eq!(path, "src/ui/mod.rs");
                assert!(!cwd.contains('\\'));
            }
            other => panic!("expected File tab, got {other:?}"),
        }
    }
}
