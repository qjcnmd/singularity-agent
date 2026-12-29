use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use protocol::{ChangedFile, SessionFileDiffResult, SessionPhase, TextDocument, ThreadSummary};

use crate::bridge::Bridge;
use crate::state::copy::{CHANGED_FILES_TAB_TITLE, NEW_TASK_TITLE};
use crate::state::pending::ReadStatus;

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

pub(crate) struct SkillDetail {
    pub(crate) workspace: String,
    pub(crate) path: String,
    pub(crate) name: String,
}

fn strip_path_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        return None;
    }
    #[cfg(not(windows))]
    {
        let rest = path.strip_prefix(prefix)?;
        (rest.is_empty() || rest.starts_with('/')).then_some(rest)
    }
    #[cfg(windows)]
    {
        let mut rest = path;
        for (index, segment) in prefix.split('/').enumerate() {
            if index > 0 {
                rest = rest.strip_prefix('/')?;
            }
            let (actual, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            if !actual.eq_ignore_ascii_case(segment) && actual.to_lowercase() != segment.to_lowercase() {
                return None;
            }
            rest = tail;
        }
        Some(rest)
    }
}

pub fn workspace_relative_path(path: &str, cwd: &str) -> Option<String> {
    let normalized = normalize_path(path);
    let mut path = normalized.trim().trim_start_matches("./");
    if path == "~" || path.starts_with("~/") {
        return None;
    }
    if has_windows_drive_prefix(path) || path.starts_with('/') {
        let root = normalize_path(cwd);
        path = strip_path_prefix(path, root.trim_end_matches('/'))?.strip_prefix('/')?;
    }
    if path.is_empty() || path.split('/').any(|part| part == "..") {
        return None;
    }
    Some(path.to_owned())
}

pub fn path_base_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return path.to_owned();
    }
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).to_owned()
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
    let root = normalize_path(cwd);
    if let Some(rest) = strip_path_prefix(&normalized, root.trim_end_matches('/'))
        && let Some(rel) = rest.strip_prefix('/')
    {
        return rel.to_owned();
    }
    if let Some(home_raw) = user_home {
        let home = normalize_path(home_raw);
        if let Some(rest) = strip_path_prefix(&normalized, home.trim_end_matches('/')) {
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
    parts.next().is_some_and(is_line_number)
        && parts.next().is_none_or(is_line_number)
        && parts.next().is_none()
}

fn is_line_number(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

fn strip_query_hash_and_line(value: &str) -> String {
    let mut path = value.split(['?', '#']).next().unwrap_or("");
    for _ in 0..2 {
        let Some((prefix, _)) = path.rsplit_once(':').filter(|(_, n)| is_line_number(n)) else {
            break;
        };
        path = prefix;
    }
    normalize_path(path)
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

    pub(crate) fn document_key(&self) -> Option<(String, String)> {
        match self {
            Self::File { cwd, path, .. } => Some(workspace_doc_key(cwd, path)),
            Self::Changes { .. } | Self::Subagent { .. } => None,
        }
    }

    pub(crate) fn cwd(&self) -> Option<&str> {
        match self {
            Self::File { cwd, .. } | Self::Changes { cwd, .. } => Some(cwd),
            Self::Subagent { .. } => None,
        }
    }

    pub fn belongs_to_workspace(&self, key: &str) -> bool {
        self.cwd().is_some_and(|cwd| workspace_key(cwd) == key)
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

    pub(super) fn retain_existing_workspaces(&mut self, bootstrap: &protocol::AppBootstrap) {
        self.retain_where(|tab| match tab {
            FileTab::Changes { cwd, .. } => bootstrap.sessions_by_workspace.contains_key(&workspace_key(cwd)),
            FileTab::File { .. } | FileTab::Subagent { .. } => true,
        });
    }

    pub fn active_tab(&self) -> Option<&FileTab> {
        self.tab(self.active_id.as_deref()?)
    }

    pub(crate) fn active_changes_cwd(&self) -> Option<&str> {
        self.active_tab().filter(|tab| tab.is_changes())?.cwd()
    }

    pub(crate) fn tab(&self, id: &str) -> Option<&FileTab> {
        self.tabs.iter().find(|tab| tab.id() == id)
    }

    pub(super) fn has_document(&self, key: &(String, String)) -> bool {
        self.tabs.iter().filter_map(FileTab::document_key).any(|other| &other == key)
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
        let original_len = self.tabs.len();
        let mut kept = 0;
        let mut active_index = None;
        self.tabs.retain(|tab| {
            if self.active_id.as_deref() == Some(tab.id()) {
                active_index = Some(kept);
            }
            let retain = keep(tab);
            kept += usize::from(retain);
            retain
        });
        if kept == original_len {
            return false;
        }
        // A removed tab leaves its slot to the next survivor, or the last tab on its left.
        self.active_id = active_index
            .and_then(|index| self.tabs.get(index).or_else(|| self.tabs.last()))
            .map(|tab| tab.id().to_owned());
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChangesVersion {
    phase: SessionPhase,
    facts: usize,
    completed_mutations: usize,
    background_tasks: usize,
    finished_agents: usize,
}

impl super::AppStore {
    pub(crate) fn update_changes_version(&mut self, key: String) -> bool {
        let session = self.backend.sync.session.as_ref();
        let local = session.filter(|s| workspace_key(&s.summary.cwd) == key);
        let version = ChangesVersion {
            phase: local.map_or(SessionPhase::Idle, |s| s.runtime.phase),
            facts: local.map_or(0, |s| s.facts.len()),
            completed_mutations: local.map_or(0, |_| self.timeline_summary().completed_mutations),
            background_tasks: self.active_background_tasks().len(),
            finished_agents: session
                .map_or(0, |s| s.subagents.iter().filter(|a| !a.state.is_active()).count()),
        };
        self.backend.workspace_changes.versions.insert(key, version) != Some(version)
    }

    pub(crate) fn document_and_error(&self, cwd: &str, path: &str) -> (Option<&TextDocument>, Option<&str>) {
        let key = workspace_doc_key(cwd, path);
        let error = self.pending.file_reads.get(&key).and_then(ReadStatus::error);
        (self.backend.open_documents.get(&key), error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffRequest {
    Automatic,
    Explicit,
    Refresh,
}

#[derive(Debug)]
struct CachedDiff {
    result: SessionFileDiffResult,
    last_access: Cell<u64>,
}

#[derive(Debug)]
struct ChangedFiles {
    files: Vec<ChangedFile>,
    // Even a single visible match can require searching thousands of paths on every frame.
    last_query: RefCell<Option<(String, Vec<usize>)>>,
}

impl ChangedFiles {
    fn candidates(&self, query: &str) -> Vec<&str> {
        let mut cache = self.last_query.borrow_mut();
        cache.take_if(|(previous, _)| previous != query);
        let (_, indices) = cache.get_or_insert_with(|| {
            let paths = self.files.iter().map(|file| file.path.as_str());
            (query.to_owned(), super::drafts::filter_file_candidates(paths, query))
        });
        indices.iter().map(|&i| self.files[i].path.as_str()).collect()
    }
}

#[derive(Debug, Default)]
pub struct WorkspaceChangesCache {
    next_seq: u64,
    versions: BTreeMap<String, ChangesVersion>,
    pending_files: BTreeMap<String, u64>,
    latest_files: BTreeMap<String, ChangedFiles>,
    expanded: BTreeMap<String, BTreeSet<String>>,
    diff_reads: BTreeMap<DiffKey, ReadStatus>,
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
                self.versions.clear();
                self.pending_files.clear();
                self.latest_files.clear();
                self.diff_reads.clear();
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
        let key = workspace_key(root);
        self.versions.remove(&key);
        self.expanded.remove(&key);
    }

    fn invalidate_diffs(&mut self, ws: &str, keep_expanded: bool) {
        self.diff_reads.retain(|(w, _), _| w != ws);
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
        self.latest_files.insert(key, ChangedFiles { files, last_query: RefCell::default() });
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

    pub(crate) fn load_files(&mut self, bridge: &Bridge, root: &str, refresh: bool) {
        let Some(seq) = self.request_files(root, refresh) else {
            return;
        };
        bridge.changed_files(root.to_owned(), seq);
        if let Some(paths) = self.expanded_paths(root).cloned() {
            let mode = if refresh {
                DiffRequest::Refresh
            } else {
                DiffRequest::Automatic
            };
            for path in paths {
                self.load_diff(bridge, root, &path, mode);
            }
        }
    }

    pub(crate) fn load_diff(&mut self, bridge: &Bridge, root: &str, path: &str, mode: DiffRequest) {
        if let Some(seq) = self.request_diff(root, path, mode) {
            bridge.file_diff(root.to_owned(), path.to_owned(), seq);
        }
    }

    fn request_diff(&mut self, root: &str, path: &str, mode: DiffRequest) -> Option<u64> {
        let key = workspace_doc_key(root, path);
        if mode != DiffRequest::Refresh {
            // Automatic scans and failed diff reads must not keep retriggering each other.
            let blocked = match self.diff_reads.get(&key) {
                None => false,
                Some(ReadStatus::Loading(_)) => true,
                Some(ReadStatus::Failed(_)) => mode == DiffRequest::Automatic,
            };
            if blocked || self.diffs.contains_key(&key) {
                return None;
            }
        }
        let seq = self.begin_request();
        self.diff_reads.insert(key, ReadStatus::Loading(seq));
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
        if self.diff_reads.get(&key) != Some(&ReadStatus::Loading(seq)) {
            return false;
        }
        match result {
            Ok(diff) => {
                self.diff_reads.remove(&key);
                let last_access = Cell::new(self.next_access());
                self.diffs.insert(key, CachedDiff { result: diff, last_access });
                self.evict_diffs_to_budget(MAX_DIFF_CACHE_BYTES, true);
            }
            Err(message) => {
                self.diffs.remove(&key);
                self.diff_reads.insert(key, ReadStatus::Failed(message));
            }
        }
        true
    }

    pub fn trim_cold(&mut self, visible_ws: Option<&str>, active_ws: Option<&str>, aggressive: bool) {
        let active = visible_ws.or(active_ws).map(workspace_key);
        let keep = |ws: &String| Some(ws) == active.as_ref();
        self.expanded.retain(|ws, _| keep(ws));
        self.diff_reads.retain(|(ws, _), _| keep(ws));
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
        self.latest_files.get(&workspace_key(workspace_root)).map(|list| list.files.as_slice())
    }

    pub(crate) fn file_candidates(&self, root: &str, query: &str) -> Vec<&str> {
        self.latest_files
            .get(&workspace_key(root))
            .map(|list| list.candidates(query))
            .unwrap_or_default()
    }

    pub fn diff_error(&self, root: &str, path: &str) -> Option<&str> {
        self.diff_reads.get(&workspace_doc_key(root, path))?.error()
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
