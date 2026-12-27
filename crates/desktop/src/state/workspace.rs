use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use protocol::{ChangedFile, SessionFileDiffResult, ThreadSummary};

use crate::state::copy::{CHANGED_FILES_TAB_TITLE, NEW_TASK_TITLE};

const MAX_DIFF_CACHE_ENTRIES: usize = 80;
const MAX_DIFF_CACHE_BYTES: usize = 4 * 1024 * 1024;
const TRIM_DIFF_CACHE_BYTES_REST: usize = 2 * 1024 * 1024;
const TRIM_DIFF_CACHE_BYTES_WARNING: usize = 512 * 1024;

type DiffKey = (String, String);

fn diff_entry_bytes(key: &DiffKey, diff: &SessionFileDiffResult) -> usize {
    key.0.len() + key.1.len() + diff.path.len() + diff.output.len()
}

pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

pub fn workspace_key(root: &str) -> String {
    app_core::workspace_key(std::path::Path::new(root))
}

pub fn workspace_doc_key(cwd: &str, path: &str) -> (String, String) {
    (workspace_key(cwd), normalize_path(path))
}

fn strip_path_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        return None;
    }
    #[cfg(not(windows))]
    {
        let rest = path.strip_prefix(prefix)?;
        if rest.is_empty() || rest.starts_with('/') {
            Some(rest)
        } else {
            None
        }
    }
    #[cfg(windows)]
    {
        let mut pos = 0usize;
        let mut first = true;
        for pref_seg in prefix.split('/') {
            if !first {
                if !path.get(pos..)?.starts_with('/') {
                    return None;
                }
                pos += 1;
            }
            first = false;
            let rem = path.get(pos..)?;
            let seg_len = rem.find('/').unwrap_or(rem.len());
            let path_seg = rem.get(..seg_len)?;
            if path_seg.to_lowercase() != pref_seg.to_lowercase() {
                return None;
            }
            pos += seg_len;
        }
        let rest = path.get(pos..)?;
        if rest.is_empty() || rest.starts_with('/') {
            Some(rest)
        } else {
            None
        }
    }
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
        let rest = strip_path_prefix(&normalized, &root)?;
        normalized = rest.strip_prefix('/')?.to_owned();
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
    let root = normalize_path(cwd).trim_end_matches('/').to_owned();
    if let Some(rest) = strip_path_prefix(&normalized, &root)
        && let Some(rel) = rest.strip_prefix('/')
    {
        return rel.to_owned();
    }
    if let Some(home_raw) = user_home {
        let home = normalize_path(home_raw).trim_end_matches('/').to_owned();
        if let Some(rest) = strip_path_prefix(&normalized, &home) {
            return if rest.is_empty() {
                "~".to_owned()
            } else {
                format!("~{rest}")
            };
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
    #[cfg(windows)]
    {
        Some(format!("file:{}", abs.to_lowercase()))
    }
    #[cfg(not(windows))]
    {
        Some(format!("file:{abs}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTab {
    Subagent {
        id: String,
        agent_id: String,
        title: String,
        expanded_item: Option<String>,
    },
    File {
        id: String,
        path: String,
        cwd: String,
        title: String,
    },
    Changes {
        id: String,
        cwd: String,
        title: String,
        focus_path: Option<String>,
    },
}

impl FileTab {
    pub fn id(&self) -> &str {
        match self {
            Self::File { id, .. } | Self::Changes { id, .. } | Self::Subagent { id, .. } => id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::File { title, .. } | Self::Changes { title, .. } | Self::Subagent { title, .. } => title,
        }
    }

    pub fn belongs_to_workspace(&self, key: &str) -> bool {
        match self {
            Self::File { cwd, .. } | Self::Changes { cwd, .. } => workspace_key(cwd) == key,
            Self::Subagent { .. } => false,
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
        });
        true
    }

    pub fn open_subagent(&mut self, session_id: &str, agent_id: String, title: String) {
        self.upsert(FileTab::Subagent {
            id: format!("subagent:{session_id}:{agent_id}"),
            agent_id,
            title,
            expanded_item: None,
        });
    }

    pub fn close_subagents(&mut self) {
        self.retain_where(|tab| !matches!(tab, FileTab::Subagent { .. }));
    }

    pub fn open_changed_files(&mut self, cwd: &str, focus_path: Option<String>) {
        let id = format!("changes:{}", workspace_key(cwd));
        self.upsert(FileTab::Changes {
            id,
            cwd: cwd.to_owned(),
            title: CHANGED_FILES_TAB_TITLE.to_owned(),
            focus_path,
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
            FileTab::File { .. } | FileTab::Subagent { .. } => true,
        })
    }

    pub fn active_tab(&self) -> Option<&FileTab> {
        let active = self.active_id.as_deref()?;
        self.tabs.iter().find(|tab| tab.id() == active)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut FileTab> {
        let active = self.active_id.as_deref()?;
        self.tabs.iter_mut().find(|tab| tab.id() == active)
    }

    fn upsert(&mut self, tab: FileTab) {
        let tab_id = tab.id().to_owned();
        if let Some(existing) = self.tabs.iter_mut().find(|item| item.id() == tab_id) {
            if let (FileTab::Changes { focus_path, .. }, FileTab::Changes { focus_path: next_focus, .. }) =
                (existing, tab)
            {
                *focus_path = next_focus;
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

#[derive(Debug)]
struct CachedDiff {
    result: SessionFileDiffResult,
    last_access: Cell<u64>,
}

#[derive(Debug, Default)]
pub struct WorkspaceChangesCache {
    next_seq: u64,
    pending_files: BTreeMap<String, u64>,
    latest_files: BTreeMap<String, Vec<ChangedFile>>,
    expanded: BTreeMap<String, BTreeSet<String>>,
    pending_diffs: BTreeMap<DiffKey, u64>,
    diff_errors: BTreeMap<DiffKey, String>,
    diffs: BTreeMap<DiffKey, CachedDiff>,
    access_seq: Cell<u64>,
}

impl WorkspaceChangesCache {
    fn begin_request(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    // Refresh keeps the user's expansion choices so the next scan can reload those diffs.
    pub fn clear(&mut self, workspace_root: Option<&str>) {
        match workspace_root {
            None => {
                self.pending_files.clear();
                self.latest_files.clear();
                self.pending_diffs.clear();
                self.diff_errors.clear();
                self.diffs.clear();
            }
            Some(root) => {
                let ws = workspace_key(root);
                self.latest_files.remove(&ws);
                self.pending_files.remove(&ws);
                self.invalidate_diffs(&ws, false);
            }
        }
    }

    pub fn remove_workspace(&mut self, root: &str) {
        self.clear(Some(root));
        self.expanded.remove(&workspace_key(root));
    }

    fn invalidate_diffs(&mut self, ws: &str, keep_expanded: bool) {
        self.pending_diffs.retain(|(w, _), _| w != ws);
        self.diff_errors.retain(|(w, _), _| w != ws);
        let expanded = self.expanded.get(ws);
        self.diffs.retain(|(w, path), _| {
            w != ws || (keep_expanded && expanded.is_some_and(|paths| paths.contains(path)))
        });
    }

    pub fn request_files(&mut self, root: &str, refresh: bool) -> Option<u64> {
        let key = workspace_key(root);
        if !refresh && (self.pending_files.contains_key(&key) || self.latest_files.contains_key(&key)) {
            return None;
        }
        if refresh {
            self.invalidate_diffs(&key, true);
        }
        let seq = self.begin_request();
        self.pending_files.insert(key, seq);
        Some(seq)
    }

    pub fn finish_files(&mut self, root: &str, seq: u64, files: Option<Vec<ChangedFile>>) -> bool {
        let key = workspace_key(root);
        if self.pending_files.get(&key) != Some(&seq) {
            return false;
        }
        self.pending_files.remove(&key);
        // A failure must not trigger another scan from the same bridge event.
        let Some(files) = files else { return false };
        self.latest_files.insert(key, files);
        true
    }

    pub fn expanded_paths(&self, root: &str) -> Option<&BTreeSet<String>> {
        self.expanded.get(&workspace_key(root))
    }

    pub fn is_expanded(&self, root: &str, path: &str) -> bool {
        self.expanded_paths(root).is_some_and(|paths| paths.contains(&normalize_path(path)))
    }

    pub fn set_expanded(&mut self, root: &str, path: &str, open: bool) {
        let paths = self.expanded.entry(workspace_key(root)).or_default();
        if open {
            paths.insert(normalize_path(path));
        } else {
            paths.remove(&normalize_path(path));
        }
    }

    pub fn request_diff(&mut self, root: &str, path: &str, refresh: bool) -> Option<u64> {
        let key = workspace_doc_key(root, path);
        if !refresh && (self.pending_diffs.contains_key(&key) || self.diffs.contains_key(&key)) {
            return None;
        }
        let seq = self.begin_request();
        self.diff_errors.remove(&key);
        self.pending_diffs.insert(key, seq);
        Some(seq)
    }

    pub fn finish_diff(
        &mut self,
        root: &str,
        path: &str,
        seq: u64,
        result: Result<SessionFileDiffResult, String>,
    ) -> bool {
        let key = workspace_doc_key(root, path);
        if self.pending_diffs.get(&key) != Some(&seq) {
            return false;
        }
        self.pending_diffs.remove(&key);
        match result {
            Ok(diff) => {
                let last_access = Cell::new(self.next_access());
                self.diffs.insert(key, CachedDiff { result: diff, last_access });
                self.evict_diffs_to_budget(MAX_DIFF_CACHE_BYTES, true);
            }
            Err(message) => {
                self.diffs.remove(&key);
                self.diff_errors.insert(key, message);
            }
        }
        true
    }

    pub fn trim_cold(&mut self, visible_ws: Option<&str>, active_ws: Option<&str>, aggressive: bool) {
        let active = visible_ws.or(active_ws).map(workspace_key);
        let keep = |ws: &String| Some(ws) == active.as_ref();
        self.expanded.retain(|ws, _| keep(ws));
        self.pending_diffs.retain(|(ws, _), _| keep(ws));
        self.diff_errors.retain(|(ws, _), _| keep(ws));
        self.diffs.retain(|(ws, _), _| keep(ws));
        let budget = if aggressive {
            TRIM_DIFF_CACHE_BYTES_WARNING
        } else {
            TRIM_DIFF_CACHE_BYTES_REST
        };
        self.evict_diffs_to_budget(budget, aggressive || visible_ws.is_none());
    }

    fn next_access(&self) -> u64 {
        let next = self.access_seq.get() + 1;
        self.access_seq.set(next);
        next
    }

    fn evict_diffs_to_budget(&mut self, max_bytes: usize, hard_limit: bool) {
        let mut bytes: usize = self.diffs.iter().map(|(k, v)| diff_entry_bytes(k, &v.result)).sum();
        while self.diffs.len() > MAX_DIFF_CACHE_ENTRIES || bytes > max_bytes {
            let oldest = self
                .diffs
                .iter()
                .filter_map(|(key, entry)| {
                    let (ws, path) = key;
                    let open = self.expanded.get(ws).is_some_and(|paths| paths.contains(path));
                    (hard_limit || !open).then_some((open, entry.last_access.get(), key))
                })
                .min();
            let Some((_, _, key)) = oldest else { break };
            let key = key.clone();
            if let Some(paths) = self.expanded.get_mut(&key.0) {
                paths.remove(&key.1);
            }
            if let Some(removed) = self.diffs.remove(&key) {
                bytes -= diff_entry_bytes(&key, &removed.result);
            }
        }
    }

    pub fn latest_changed_files(&self, workspace_root: &str) -> Option<&[ChangedFile]> {
        self.latest_files.get(&workspace_key(workspace_root)).map(Vec::as_slice)
    }

    pub fn diff_error(&self, root: &str, path: &str) -> Option<&str> {
        self.diff_errors.get(&workspace_doc_key(root, path)).map(String::as_str)
    }

    pub fn cached_diff(&self, root: &str, path: &str) -> Option<&SessionFileDiffResult> {
        let entry = self.diffs.get(&workspace_doc_key(root, path))?;
        entry.last_access.set(self.next_access());
        Some(&entry.result)
    }
}

pub fn resolve_session_title(sessions: &[ThreadSummary], summary: &ThreadSummary) -> String {
    if let Some(trimmed) = summary.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return trimmed.to_owned();
    }
    let key = (summary.created_at.as_str(), summary.thread_id.as_str());
    let (mut total, mut rank) = (0usize, 0usize);
    for s in sessions.iter().filter(|s| s.title.as_deref().is_none_or(|t| t.trim().is_empty())) {
        total += 1;
        rank += usize::from((s.created_at.as_str(), s.thread_id.as_str()) < key);
    }
    if total > 1 {
        format!("{NEW_TASK_TITLE} {}", rank + 1)
    } else {
        NEW_TASK_TITLE.to_owned()
    }
}

#[cfg(test)]
mod tests;
