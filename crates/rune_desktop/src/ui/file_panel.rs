//! Multi-tab file viewer and unified/split git diff panel.
//!
//! Mirrors `FilePanel.tsx`, `DocumentView.tsx`, `EditDiff.tsx`, `files.css`, and `edit-diff.css`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use protocol::{ChangedFile, ChangedFileStatus, DiffStats, TextDocument};
use rune::{Color, Cursor, Drag, El, Key, Phase, ScrollSpec, TextStyle, col, el, rich_shared, row, text};
use rune_kit::syntax::{SyntaxSession, SyntaxTheme, lang_for_path};
use rune_kit::{Kit, Markdown};

use super::motion::{DUR_DRAWER, disclosure_anim, ease_drawer};
use crate::icons::{
    CHECK, COPY, EXTERNAL_LINK, FOLDER_OPEN, ROTATE_CW, X, file_type_icon_with_deleted, lucide,
};
use crate::state::AppStore;
use crate::state::workspace::{
    FileTab, MarkdownLinkTarget, classify_markdown_href, normalize_path, path_extension, split_path_name_dir,
    workspace_key,
};
use crate::theme::{
    HEADER_HEIGHT, RADIUS_MD, RADIUS_SM, ThemeTokens, build_markdown_style, build_syntax_theme,
};

const MAX_HIGHLIGHTED_BYTES: usize = 200_000;
const DIFF_ROW_HEIGHT: f32 = 25.0;
const CODE_ROW_HEIGHT: f32 = 20.0;
const MAX_DIFF_HIGHLIGHT_CACHE: usize = 48;
const MAX_CODE_HIGHLIGHT_CACHE: usize = 24;

#[derive(Debug, Clone, PartialEq)]
pub enum FilePanelAction {
    SelectTab(String),
    CloseTab(String),
    HidePanel,
    ResizeWidth(f32),
    SetResizing(bool),
    RefreshChanges,
    PrefetchDiff(String),
    ToggleDiffFile(String),
    ToggleMarkdownSource(String),
    CopyPath(String),
    CopyDiff { key: String, text: String },
    OpenMarkdownLink(String),
    OpenDiagram(String),
    RevealLocalPath { cwd: String, path: String },
    OpenLocalPath { cwd: String, path: String },
    RetryTab(String),
    RetryDiff { cwd: String, path: String },
    OpenFileFromDiff { cwd: String, path: String },
}

/// Ephemeral UI state owned by the host for the multi-tab file and diff panel.
#[derive(Debug, Clone)]
pub struct FilePanelUi {
    pub expanded_diff_files: BTreeSet<String>,
    pub inflight_diffs: BTreeSet<String>,
    pub markdown_source_tabs: BTreeSet<String>,
    pub resizing: bool,
    pub resize_start_width: f32,
    pub loading_tabs: BTreeSet<String>,
    pub tab_errors: BTreeMap<String, String>,
    pub diff_errors: BTreeMap<String, String>,
    pub action_errors: BTreeMap<String, String>,
    pub copied_key: Option<String>,
    pub copied_expires_at: Option<f64>,
    pub reduced_motion: bool,
    last_open: Option<bool>,
    slide_from: f32,
    slide_to: f32,
    slide_elapsed: f64,
    slide_active: bool,
}

impl Default for FilePanelUi {
    fn default() -> Self {
        Self {
            expanded_diff_files: BTreeSet::new(),
            inflight_diffs: BTreeSet::new(),
            markdown_source_tabs: BTreeSet::new(),
            resizing: false,
            resize_start_width: 0.0,
            loading_tabs: BTreeSet::new(),
            tab_errors: BTreeMap::new(),
            diff_errors: BTreeMap::new(),
            action_errors: BTreeMap::new(),
            copied_key: None,
            copied_expires_at: None,
            reduced_motion: false,
            last_open: None,
            slide_from: 0.0,
            slide_to: 0.0,
            slide_elapsed: DUR_DRAWER,
            slide_active: false,
        }
    }
}

impl FilePanelUi {
    pub fn tick(&mut self, dt_sec: f64, open: bool) -> bool {
        let target = if open { 1.0 } else { 0.0 };
        match self.last_open {
            None => {
                self.last_open = Some(open);
                self.slide_from = target;
                self.slide_to = target;
                self.slide_elapsed = DUR_DRAWER;
                self.slide_active = false;
                return false;
            }
            Some(prev) if prev != open => {
                self.last_open = Some(open);
                self.slide_from = self.current_factor();
                self.slide_to = target;
                self.slide_elapsed = 0.0;
                self.slide_active = true;
            }
            Some(_) => {}
        }
        if !self.slide_active {
            return false;
        }
        if self.reduced_motion {
            self.slide_from = self.slide_to;
            self.slide_elapsed = DUR_DRAWER;
            self.slide_active = false;
            return true;
        }
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        self.slide_elapsed = (self.slide_elapsed + dt).min(DUR_DRAWER);
        if self.slide_elapsed >= DUR_DRAWER {
            self.slide_active = false;
        }
        true
    }

    fn current_factor(&self) -> f32 {
        if !self.slide_active {
            return self.slide_to;
        }
        let p = (self.slide_elapsed / DUR_DRAWER).clamp(0.0, 1.0);
        self.slide_from + (self.slide_to - self.slide_from) * ease_drawer(p)
    }

    pub fn slide_factor(&self, open: bool) -> f32 {
        if self.last_open.is_none() {
            if open { 1.0 } else { 0.0 }
        } else {
            self.current_factor()
        }
    }

    pub fn is_visible(&self, open: bool) -> bool {
        open || self.slide_active
    }

    pub fn toggle_diff_file(&mut self, path: &str) {
        if !self.expanded_diff_files.remove(path) {
            self.expanded_diff_files.insert(path.to_owned());
        }
    }
    pub fn toggle_markdown_source(&mut self, tab_id: &str) {
        if !self.markdown_source_tabs.remove(tab_id) {
            self.markdown_source_tabs.insert(tab_id.to_owned());
        }
    }
    pub fn expand_focus_path(&mut self, path: &str) {
        self.expanded_diff_files.insert(path.to_owned());
    }
    pub fn prune_tabs(&mut self, open_ids: &BTreeSet<String>) {
        self.markdown_source_tabs.retain(|id| open_ids.contains(id));
        self.loading_tabs.retain(|id| open_ids.contains(id));
        self.tab_errors.retain(|id, _| open_ids.contains(id));
        self.action_errors.retain(|id, _| open_ids.contains(id));
    }
    pub fn clear_expired(&mut self, clock_sec: f64) -> bool {
        if let Some(due) = self.copied_expires_at
            && clock_sec >= due
        {
            self.copied_key = None;
            self.copied_expires_at = None;
            return true;
        }
        false
    }
    pub fn next_timer_delay(&self, clock_sec: f64) -> Option<std::time::Duration> {
        self.copied_expires_at
            .map(|due| std::time::Duration::from_secs_f64((due - clock_sec).max(0.0)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Deleted,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub number: u32,
    pub old_number: Option<u32>,
    pub new_number: Option<u32>,
    pub text: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub lines: Vec<DiffLine>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDiff {
    pub added: u32,
    pub deleted: u32,
    pub hunks: Vec<DiffHunk>,
    pub truncated: bool,
    pub has_header: bool,
}

pub fn parse_edit_diff(output: &str, diff_stats: Option<&DiffStats>) -> Option<ParsedDiff> {
    let lines: Vec<&str> = output.split('\n').collect();
    let header_counts = lines.first().and_then(|l| {
        let (a, b) = l.strip_prefix('+')?.split_once(" -")?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    let (added, deleted) = match diff_stats {
        Some(s) => (s.added, s.deleted),
        None => header_counts?,
    };
    let (mut old_line, mut new_line) = (0u32, 0u32);
    let mut truncated = diff_stats.is_some_and(|s| s.truncated);
    let mut hunks = Vec::new();
    for &line in lines.iter().skip(usize::from(header_counts.is_some())) {
        if let Some((o, n)) = parse_hunk_header(line) {
            (old_line, new_line) = (o, n);
            hunks.push(DiffHunk { lines: Vec::new() });
        } else if line == "[Diff truncated]" {
            truncated = true;
        } else if line.is_empty() || line.starts_with('\\') {
            continue;
        } else {
            let hunk = hunks.last_mut()?;
            if let Some(rest) = line.strip_prefix('+') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    number: new_line,
                    old_number: None,
                    new_number: Some(new_line),
                    text: rest.to_owned(),
                });
                new_line += 1;
            } else if let Some(rest) = line.strip_prefix('-') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Deleted,
                    number: old_line,
                    old_number: Some(old_line),
                    new_number: None,
                    text: rest.to_owned(),
                });
                old_line += 1;
            } else if let Some(rest) = line.strip_prefix(' ') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    number: new_line,
                    old_number: Some(old_line),
                    new_number: Some(new_line),
                    text: rest.to_owned(),
                });
                old_line += 1;
                new_line += 1;
            } else {
                return None;
            }
        }
    }
    Some(ParsedDiff {
        added,
        deleted,
        hunks,
        truncated,
        has_header: header_counts.is_some(),
    })
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let (old_p, after) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let new_p = after.split_once(" @@")?.0;
    Some((old_p.split(',').next()?.parse().ok()?, new_p.split(',').next()?.parse().ok()?))
}
fn lbl(s: impl Into<String>, size: f32, weight: f32, lh: f32, color: Color) -> El {
    text(s.into()).font(TextStyle::new(size, weight).lh(lh)).color(color)
}
fn hline(color: Color) -> El {
    el().w_full().h(1.0).fill(color)
}
fn syntax_session(lang: Option<&str>, src: &str) -> Option<SyntaxSession> {
    (src.len() <= MAX_HIGHLIGHTED_BYTES && lang.is_some()).then(|| {
        let mut s = SyntaxSession::new(lang, src);
        s.flush();
        s
    })
}
fn is_markdown(path: &str) -> bool {
    matches!(path_extension(path).as_str(), "md" | "markdown")
}
fn is_html(path: &str) -> bool {
    matches!(path_extension(path).as_str(), "html" | "htm")
}
pub fn changed_status_label(status: ChangedFileStatus) -> &'static str {
    match status {
        ChangedFileStatus::Added => "新增",
        ChangedFileStatus::Deleted => "删除",
        ChangedFileStatus::Modified => "修改",
    }
}
pub fn diff_counts_badge(added: u32, deleted: u32, show_zero: bool, tokens: &ThemeTokens) -> El {
    let mut r = row().gap(5.0).center_y();
    if show_zero || added > 0 {
        r = r.child(lbl(format!("+{added}"), 12.0, 500.0, 14.0, tokens.diff_added_ink));
    }
    if show_zero || deleted > 0 {
        r = r.child(lbl(format!("-{deleted}"), 12.0, 500.0, 14.0, tokens.diff_deleted_ink));
    }
    r
}
fn small_icon_btn_color<S: 'static>(
    label: &'static str,
    ic: &'static rune::Icon,
    size: f32,
    color: Color,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    el().role("button")
        .label(label)
        .help(label)
        .size(26.0, 26.0)
        .radius(RADIUS_SM)
        .center()
        .cursor(Cursor::Pointer)
        .hover_fill(tokens.soft_fill)
        .press_fill(tokens.soft_fill_hover)
        .press_scale(0.94)
        .on_press(on_press)
        .child(lucide(ic, size, color))
}
fn small_icon_btn<S: 'static>(
    label: &'static str,
    ic: &'static rune::Icon,
    size: f32,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    small_icon_btn_color(label, ic, size, tokens.ink_soft, tokens, on_press)
}
fn find_open_document<'a>(store: &'a AppStore, cwd: &str, path: &str) -> Option<&'a TextDocument> {
    let norm = normalize_path(path);
    store
        .open_documents
        .get(&norm)
        .or_else(|| store.open_documents.get(path))
        .or_else(|| store.open_documents.get(&format!("{}\0{norm}", workspace_key(cwd))))
}

pub fn file_panel_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &FilePanelUi,
    panel_width: f32,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
) -> El {
    let Some(active) = store.file_tabs.active_tab() else {
        return el().key("file-panel-empty");
    };
    let mut body = col().w_full().min_w(0.0);
    if let Some(err) = ui.action_errors.get(active.id()) {
        body = body
            .child(
                col().w_full().min_w(0.0).px(16.0).py(6.0).child(
                    lbl(err, 12.0, 400.0, 16.0, tokens.danger_ink).w_full().min_w(0.0).wrap_anywhere(),
                ),
            )
            .child(hline(tokens.line));
    }
    let content = if ui.loading_tabs.contains(active.id()) {
        el().px(16.0).py(16.0).child(lbl("读取中…", 12.0, 400.0, 16.0, tokens.ink_faint))
    } else if let Some(err) = ui.tab_errors.get(active.id()) {
        let (tid, act) = (active.id().to_owned(), on_action.clone());
        row()
            .px(16.0)
            .py(16.0)
            .gap(8.0)
            .center_y()
            .child(lbl(err, 12.0, 400.0, 16.0, tokens.danger_ink).grow(1.0).min_w(0.0).wrap_anywhere())
            .child(
                el().role("button")
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| act(s, FilePanelAction::RetryTab(tid.clone())))
                    .child(lbl("重试", 12.0, 500.0, 16.0, tokens.accent_ink)),
            )
    } else {
        match active {
            FileTab::Changes { cwd, .. } => match store.workspace_changes.latest_changed_files(cwd) {
                None => el().px(16.0).py(16.0).child(lbl("读取中…", 12.0, 400.0, 16.0, tokens.ink_faint)),
                Some(files) => changed_files_body(cwd, files, store, tokens, kit, ui, on_action.clone()),
            },
            FileTab::File { id, path, cwd, .. } => match find_open_document(store, cwd, path) {
                Some(doc) if is_markdown(path) && !ui.markdown_source_tabs.contains(id) => {
                    el().w_full().px(20.0).pt(4.0).pb(24.0).child(markdown_document_view_interactive(
                        &doc.content,
                        false,
                        tokens,
                        kit,
                        on_action.clone(),
                        ui.copied_key.as_deref(),
                    ))
                }
                Some(doc) => el().w_full().pt(4.0).pb(24.0).child(code_view(&doc.content, path, tokens, kit)),
                None => el().px(16.0).py(16.0).child(lbl(
                    "尚未加载文件内容。",
                    12.0,
                    400.0,
                    16.0,
                    tokens.ink_faint,
                )),
            },
        }
    };
    body = body.child(content);

    let start_w = if ui.resizing {
        ui.resize_start_width
    } else {
        panel_width
    };
    let bar_color = if ui.resizing {
        tokens.accent
    } else {
        crate::theme::color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.45)
    };
    let resize_bar = el()
        .w(if ui.resizing { 3.0 } else { 2.0 })
        .h_full()
        .my(8.0)
        .radius(2.0)
        .fill(if ui.resizing {
            bar_color
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(bar_color);
    let drag_act = on_action.clone();
    let key_act = on_action.clone();
    let resize = el()
        .key("file-panel-resize")
        .absolute(0.0, 0.0)
        .w(6.0)
        .h_full()
        .cursor(Cursor::ResizeEw)
        .focusable(true)
        .role("separator")
        .label("调整文件栏宽度")
        .center()
        .on_key(move |s: &mut S, ev, _tx| match ev.key {
            Key::Left => {
                key_act(s, FilePanelAction::ResizeWidth(panel_width + 24.0));
                true
            }
            Key::Right => {
                key_act(s, FilePanelAction::ResizeWidth(panel_width - 24.0));
                true
            }
            _ => false,
        })
        .on_drag(move |s: &mut S, d: &mut Drag, _tx| match d.phase {
            Phase::Down => drag_act(s, FilePanelAction::SetResizing(true)),
            Phase::Move => drag_act(s, FilePanelAction::ResizeWidth(start_w - d.dx)),
            Phase::Up => drag_act(s, FilePanelAction::SetResizing(false)),
        })
        .child(resize_bar);
    let panel = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(tokens.canvas)
        .child(tab_bar_view(store, active, tokens, on_action.clone()))
        .child(hline(tokens.line))
        .child(toolbar_view(store, active, tokens, ui, on_action))
        .child(body.grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }));
    el().key("file-panel-shell")
        .w(panel_width)
        .h_full()
        .fill(tokens.canvas)
        .role("complementary")
        .label("文件")
        .child(row().w_full().h_full().child(el().w(1.0).h_full().fill(tokens.line)).child(panel))
        .child(resize)
}

fn tab_bar_view<S: 'static>(
    store: &AppStore,
    active: &FileTab,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
) -> El {
    let mut tabs = row().grow(1.0).min_w(0.0).h(HEADER_HEIGHT).gap(4.0).center_y().scroll_x();
    let changes_count = store.file_tabs.tabs.iter().filter(|t| t.is_changes()).count();
    for tab in &store.file_tabs.tabs {
        let selected = tab.id() == active.id();
        let label = match tab {
            FileTab::Changes { cwd, title, .. } => {
                let ws_suffix = if changes_count > 1 {
                    let (base, _) = split_path_name_dir(cwd.trim_end_matches(['/', '\\']));
                    format!(" · {base}")
                } else {
                    String::new()
                };
                store.workspace_changes.latest_changed_files(cwd).map_or_else(
                    || format!("{title}{ws_suffix}"),
                    |fs| format!("{title}{ws_suffix} ({})", fs.len()),
                )
            }
            FileTab::File { title, .. } => title.clone(),
        };
        let (tid_s, tid_c, act_s, act_c) =
            (tab.id().to_owned(), tab.id().to_owned(), on_action.clone(), on_action.clone());
        let tab_btn = row()
            .role("tab")
            .checked(selected)
            .min_w(0.0)
            .shrink_by(1.0)
            .gap(6.0)
            .h(28.0)
            .pl(10.0)
            .pr(4.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .help(label.clone())
            .on_press(move |s: &mut S| act_s(s, FilePanelAction::SelectTab(tid_s.clone())))
            .child(
                lbl(
                    label,
                    12.5,
                    if selected { 500.0 } else { 400.0 },
                    16.0,
                    if selected { tokens.ink } else { tokens.ink_soft },
                )
                .truncate(),
            );
        let close = el()
            .role("button")
            .label("关闭标签")
            .size(20.0, 20.0)
            .shrink_by(0.0)
            .mr(4.0)
            .radius(RADIUS_SM)
            .center()
            .cursor(Cursor::Pointer)
            .hover_fill(tokens.surface_hover)
            .on_press(move |s: &mut S| act_c(s, FilePanelAction::CloseTab(tid_c.clone())))
            .child(lucide(&X, 13.0, tokens.ink_faint));
        tabs = tabs.child(
            row()
                .key(format!("file-tab-{}", tab.id()))
                .h(28.0)
                .max_w(200.0)
                .radius(RADIUS_MD)
                .clip_rounded(RADIUS_MD)
                .fill(if selected {
                    tokens.soft_fill
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(tokens.soft_fill)
                .center_y()
                .child(tab_btn)
                .child(close),
        );
    }
    row()
        .w_full()
        .h(HEADER_HEIGHT)
        .pl(8.0)
        .pr(10.0)
        .gap(4.0)
        .center_y()
        .fill(tokens.canvas)
        .child(tabs)
        .child(
            el().key("file-panel-close")
                .role("button")
                .label("收起文件栏")
                .size(28.0, 28.0)
                .radius(RADIUS_SM)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.soft_fill)
                .on_press(move |s: &mut S| on_action(s, FilePanelAction::HidePanel))
                .child(lucide(&X, 15.0, tokens.ink_soft)),
        )
}

fn toolbar_view<S: 'static>(
    store: &AppStore,
    active: &FileTab,
    tokens: &ThemeTokens,
    ui: &FilePanelUi,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
) -> El {
    let bar = row().w_full().min_h(36.0).pl(16.0).pr(10.0).gap(8.0).center_y();
    match active {
        FileTab::Changes { cwd, .. } => {
            let files = store.workspace_changes.latest_changed_files(cwd).unwrap_or(&[]);
            let (added, deleted) =
                (files.iter().map(|f| f.added).sum(), files.iter().map(|f| f.deleted).sum());
            let act_r = on_action;
            bar.child(diff_counts_badge(added, deleted, false, tokens)).child(el().grow(1.0)).child(
                small_icon_btn("刷新改动文件", &ROTATE_CW, 13.0, tokens, move |s| {
                    act_r(s, FilePanelAction::RefreshChanges)
                }),
            )
        }
        FileTab::File { id, path, cwd, .. } => {
            let doc = find_open_document(store, cwd, path);
            let shown_path = doc.map_or(path.as_str(), |d| d.path.as_str());
            let mut actions = row().gap(2.0).center_y();
            if is_markdown(path) && doc.is_some() {
                let (is_src, tid, act) =
                    (ui.markdown_source_tabs.contains(id), id.clone(), on_action.clone());
                actions = actions.child(
                    el().role("button")
                        .px(8.0)
                        .h(24.0)
                        .radius(RADIUS_SM)
                        .center()
                        .cursor(Cursor::Pointer)
                        .hover_fill(tokens.soft_fill)
                        .on_press(move |s: &mut S| act(s, FilePanelAction::ToggleMarkdownSource(tid.clone())))
                        .child(lbl(if is_src { "预览" } else { "源码" }, 12.0, 400.0, 14.0, tokens.ink_soft)),
                );
            }
            let (cp, rc, rp, oc, op) =
                (shown_path.to_owned(), cwd.clone(), path.clone(), cwd.clone(), path.clone());
            let (act_cp, act_r, act_o) = (on_action.clone(), on_action.clone(), on_action);
            let path_copied = ui.copied_key.as_deref() == Some("fp-copy-path");
            actions = actions
                .child(small_icon_btn_color(
                    if path_copied { "已复制" } else { "复制路径" },
                    if path_copied { &CHECK } else { &COPY },
                    13.5,
                    if path_copied {
                        tokens.positive
                    } else {
                        tokens.ink_soft
                    },
                    tokens,
                    move |s| act_cp(s, FilePanelAction::CopyPath(cp.clone())),
                ))
                .child(small_icon_btn(
                    "在文件资源管理器中显示",
                    &FOLDER_OPEN,
                    14.0,
                    tokens,
                    move |s| act_r(s, FilePanelAction::RevealLocalPath { cwd: rc.clone(), path: rp.clone() }),
                ));
            actions = if is_html(path) {
                actions.child(
                    row()
                        .role("button")
                        .px(8.0)
                        .h(24.0)
                        .gap(4.0)
                        .radius(RADIUS_SM)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .hover_fill(tokens.soft_fill)
                        .on_press(move |s: &mut S| {
                            act_o(s, FilePanelAction::OpenLocalPath { cwd: oc.clone(), path: op.clone() })
                        })
                        .child(lucide(&EXTERNAL_LINK, 12.0, tokens.accent_ink))
                        .child(lbl("浏览器打开", 12.0, 400.0, 14.0, tokens.accent_ink)),
                )
            } else {
                actions.child(small_icon_btn(
                    "用默认程序打开",
                    &EXTERNAL_LINK,
                    14.0,
                    tokens,
                    move |s| act_o(s, FilePanelAction::OpenLocalPath { cwd: oc.clone(), path: op.clone() }),
                ))
            };
            bar.child(
                lbl(shown_path, 12.0, 400.0, 16.0, tokens.ink_faint)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate_head()
                    .help(shown_path),
            )
            .child(actions)
        }
    }
}

fn changed_files_body<S: 'static>(
    cwd: &str,
    files: &[ChangedFile],
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &FilePanelUi,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
) -> El {
    if files.is_empty() {
        return el().px(16.0).py(16.0).child(lbl(
            "当前工作区没有未提交的改动。",
            12.0,
            400.0,
            16.0,
            tokens.ink_faint,
        ));
    }
    let mut list = col().w_full().px(8.0).pt(4.0).pb(24.0).gap(2.0);
    for file in files {
        let is_open = ui.expanded_diff_files.contains(&file.path);
        let (name, dir) = split_path_name_dir(&file.path);
        let (pt, pp, act_t, act_p) =
            (file.path.clone(), file.path.clone(), on_action.clone(), on_action.clone());
        let mut path_row = row().grow(1.0).min_w(0.0).center_y();
        if !dir.is_empty() {
            path_row = path_row.child(lbl(format!("{dir}/"), 12.0, 400.0, 16.0, tokens.ink_faint).truncate());
        }
        path_row = path_row.child(lbl(name, 12.5, 500.0, 16.0, tokens.ink).truncate().shrink_by(0.0));
        let stats = if file.added > 0 || file.deleted > 0 {
            diff_counts_badge(file.added, file.deleted, false, tokens)
        } else {
            let c = match file.status {
                ChangedFileStatus::Added => tokens.diff_added_ink,
                ChangedFileStatus::Deleted => tokens.diff_deleted_ink,
                ChangedFileStatus::Modified => tokens.ink_faint,
            };
            lbl(changed_status_label(file.status), 11.0, 400.0, 14.0, c)
        };
        let mut card = col().w_full().min_w(0.0).child(
            row()
                .key(format!("diff-file-{}", file.path))
                .role("button")
                .label(file.path.clone())
                .expanded(is_open)
                .w_full()
                .min_h(33.0)
                .px(10.0)
                .gap(8.0)
                .radius(if is_open { 0.0 } else { RADIUS_MD })
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.soft_fill)
                .help(file.path.clone())
                .on_hover_change(move |s: &mut S, over, _tx| {
                    if over {
                        act_p(s, FilePanelAction::PrefetchDiff(pp.clone()));
                    }
                })
                .on_press(move |s: &mut S| act_t(s, FilePanelAction::ToggleDiffFile(pt.clone())))
                .child(file_type_icon_with_deleted(
                    &file.path,
                    15.0,
                    tokens.dark,
                    file.status == ChangedFileStatus::Deleted,
                ))
                .child(path_row)
                .child(stats),
        );
        let cached = store.workspace_changes.cached_diff(cwd, &file.path, "");
        if is_open {
            if let Some(d) = cached {
                let ca = on_action.clone();
                let copy_key = format!("fp-diff-{}", file.path);
                let is_copied = ui.copied_key.as_deref() == Some(copy_key.as_str());
                card = card.child(
                    col()
                        .key(format!("diff-body-{}", file.path))
                        .w_full()
                        .min_w(0.0)
                        .animated_height_auto(true, disclosure_anim())
                        .child(edit_diff_view(
                            &d.path,
                            &d.output,
                            None,
                            true,
                            false,
                            is_copied,
                            tokens,
                            kit,
                            None::<fn(&mut S)>,
                            Some(move |s: &mut S, txt| {
                                ca(s, FilePanelAction::CopyDiff { key: copy_key.clone(), text: txt })
                            }),
                        )),
                );
            } else if let Some(err) = ui.diff_errors.get(&file.path) {
                let (rc, rp, ra) = (cwd.to_owned(), file.path.clone(), on_action.clone());
                card = card.child(
                    row()
                        .px(16.0)
                        .py(10.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            lbl(err, 12.0, 400.0, 16.0, tokens.danger_ink)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap_anywhere(),
                        )
                        .child(
                            el().role("button")
                                .cursor(Cursor::Pointer)
                                .on_press(move |s: &mut S| {
                                    ra(s, FilePanelAction::RetryDiff { cwd: rc.clone(), path: rp.clone() })
                                })
                                .child(lbl("重试", 12.0, 500.0, 16.0, tokens.accent_ink)),
                        ),
                );
            } else {
                card = card.child(el().px(16.0).py(10.0).child(lbl(
                    "加载差异中…",
                    12.0,
                    400.0,
                    16.0,
                    tokens.ink_faint,
                )));
            }
            card = card.my(2.0).radius(9.0).clip_rounded(9.0).border(1.0, tokens.line);
        }
        list = list.child(card);
    }
    list
}

struct CachedDiffLine {
    kind: DiffLineKind,
    number: u32,
    text: String,
    spans: Arc<[rune::Span]>,
}

struct CachedHighlightedDiff {
    added: u32,
    deleted: u32,
    truncated: bool,
    has_header: bool,
    hunks: Vec<Vec<CachedDiffLine>>,
}

struct LruCache<K, V> {
    map: BTreeMap<K, V>,
    order: Vec<K>,
    cap: usize,
}

impl<K: Ord + Clone, V: Clone> LruCache<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            map: BTreeMap::new(),
            order: Vec::new(),
            cap,
        }
    }

    fn get(&self, key: &K) -> Option<V> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: K, val: V) {
        if !self.map.contains_key(&key) {
            if self.order.len() >= self.cap
                && let Some(oldest) = self.order.first().cloned()
            {
                self.order.remove(0);
                self.map.remove(&oldest);
            }
            self.order.push(key.clone());
        }
        self.map.insert(key, val);
    }
}

type DiffCacheKey = (String, bool, u64);
type CodeCacheKey = (String, bool, u64);
type CachedCodeLines = Arc<Vec<(String, Arc<[rune::Span]>)>>;

thread_local! {
    static DIFF_CACHE: RefCell<LruCache<DiffCacheKey, Option<Arc<CachedHighlightedDiff>>>> =
        RefCell::new(LruCache::new(MAX_DIFF_HIGHLIGHT_CACHE));
    static CODE_CACHE: RefCell<LruCache<CodeCacheKey, CachedCodeLines>> =
        RefCell::new(LruCache::new(MAX_CODE_HIGHLIGHT_CACHE));
}

fn hash_bytes(bytes: &[u8], stats: Option<&DiffStats>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    if let Some(s) = stats {
        (s.added, s.deleted, s.truncated).hash(&mut h);
    }
    h.finish()
}

fn cached_highlight_diff(
    path: &str,
    output: &str,
    diff_stats: Option<&DiffStats>,
    dark: bool,
    kit: &Kit,
) -> Option<Arc<CachedHighlightedDiff>> {
    let key = (path.to_owned(), dark, hash_bytes(output.as_bytes(), diff_stats));
    if let Some(hit) = DIFF_CACHE.with(|c| c.borrow().get(&key)) {
        return hit;
    }
    let built = parse_edit_diff(output, diff_stats).map(|parsed| {
        let (lang, syn_theme) = (lang_for_path(path), build_syntax_theme(kit, dark));
        let hunks = parsed.hunks.into_iter().map(|hunk| highlight_hunk(&hunk, lang, &syn_theme)).collect();
        Arc::new(CachedHighlightedDiff {
            added: parsed.added,
            deleted: parsed.deleted,
            truncated: parsed.truncated,
            has_header: parsed.has_header,
            hunks,
        })
    });
    DIFF_CACHE.with(|c| c.borrow_mut().insert(key, built.clone()));
    built
}

fn highlight_hunk(hunk: &DiffHunk, lang: Option<&str>, syn_theme: &SyntaxTheme) -> Vec<CachedDiffLine> {
    let (mut old_src, mut new_src, mut maps, mut oi, mut ni) =
        (String::new(), String::new(), Vec::with_capacity(hunk.lines.len()), 0usize, 0usize);
    for l in &hunk.lines {
        match l.kind {
            DiffLineKind::Deleted => {
                maps.push((true, oi));
                old_src.push_str(&l.text);
                old_src.push('\n');
                oi += 1;
            }
            // Feed context lines into both old and new grammars so deleted lines keep surrounding state.
            DiffLineKind::Context => {
                maps.push((false, ni));
                old_src.push_str(&l.text);
                old_src.push('\n');
                new_src.push_str(&l.text);
                new_src.push('\n');
                oi += 1;
                ni += 1;
            }
            DiffLineKind::Added => {
                maps.push((false, ni));
                new_src.push_str(&l.text);
                new_src.push('\n');
                ni += 1;
            }
        }
    }
    let (mut old_s, mut new_s) = (syntax_session(lang, &old_src), syntax_session(lang, &new_src));
    hunk.lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let (is_old, li) = maps[i];
            let spans = if is_old { old_s.as_mut() } else { new_s.as_mut() }
                .and_then(|s| s.line_spans(li, syn_theme, 0))
                .map(|(_, v)| Arc::from(v))
                .unwrap_or_else(|| Arc::from(&[][..]));
            CachedDiffLine {
                kind: line.kind,
                number: line.number,
                text: line.text.clone(),
                spans,
            }
        })
        .collect()
}

fn cached_highlight_code(code: &str, path_or_lang: &str, dark: bool, kit: &Kit) -> CachedCodeLines {
    let key = (path_or_lang.to_owned(), dark, hash_bytes(code.as_bytes(), None));
    if let Some(hit) = CODE_CACHE.with(|c| c.borrow().get(&key)) {
        return hit;
    }
    let normalized = code.replace("\r\n", "\n");
    let lang = lang_for_path(path_or_lang).or(Some(path_or_lang)).filter(|l| !l.is_empty());
    let syn_theme = build_syntax_theme(kit, dark);
    let mut session = syntax_session(lang, &normalized);
    let lines: Vec<(String, Arc<[rune::Span]>)> = normalized
        .split('\n')
        .enumerate()
        .map(|(idx, line)| {
            let spans = session
                .as_mut()
                .and_then(|s| s.line_spans(idx, &syn_theme, 0))
                .map(|(_, v)| Arc::from(v))
                .unwrap_or_else(|| Arc::from(&[][..]));
            (line.to_owned(), spans)
        })
        .collect();
    let arc = Arc::new(lines);
    CODE_CACHE.with(|c| c.borrow_mut().insert(key, arc.clone()));
    arc
}

/// Renders a syntax-highlighted unified diff card matching `EditDiff.tsx` & `edit-diff.css`.
#[allow(clippy::too_many_arguments)]
pub fn edit_diff_view<S: 'static>(
    path: &str,
    output: &str,
    diff_stats: Option<&DiffStats>,
    bare: bool,
    embedded: bool,
    copied: bool,
    tokens: &ThemeTokens,
    kit: &Kit,
    on_open_file: Option<impl Fn(&mut S) + 'static>,
    on_copy: Option<impl Fn(&mut S, String) + 'static>,
) -> El {
    let cached = cached_highlight_diff(path, output, diff_stats, tokens.dark, kit);
    let (filename, _) = split_path_name_dir(path);
    let mut card = col().w_full().min_w(0.0);
    if !bare {
        let name_el = match on_open_file {
            Some(cb) => el()
                .role("button")
                .min_w(0.0)
                .shrink_by(1.0)
                .cursor(Cursor::Pointer)
                .px(6.0)
                .py(2.0)
                .radius(RADIUS_SM)
                .hover_fill(tokens.soft_fill)
                .help(path.to_owned())
                .on_press(cb)
                .child(lbl(filename, tokens.block_font_size, 400.0, 18.0, tokens.ink_soft).truncate()),
            None => lbl(filename, tokens.block_font_size, 400.0, 18.0, tokens.ink_soft).truncate(),
        };
        let mut head = row().w_full().min_h(34.0).px(12.0).py(5.0).gap(10.0).center_y().child(name_el);
        if let Some(ref d) = cached {
            head = head.child(diff_counts_badge(d.added, d.deleted, true, tokens)).child(el().grow(1.0));
            if let Some(copy_cb) = on_copy {
                let copy_txt = if d.has_header {
                    output.split_once('\n').map_or("", |(_, r)| r).to_owned()
                } else {
                    output.to_owned()
                };
                head = head.child(small_icon_btn_color(
                    if copied { "已复制" } else { "复制差异" },
                    if copied { &CHECK } else { &COPY },
                    13.0,
                    if copied { tokens.positive } else { tokens.ink_soft },
                    tokens,
                    move |s| copy_cb(s, copy_txt.clone()),
                ));
            }
        }
        card = card.child(head).child(hline(tokens.line));
    }
    if let Some(d) = cached {
        let mut body = col().w_full().min_w(0.0);
        for (idx, hunk) in d.hunks.iter().enumerate() {
            let hunk_el = render_unified_hunk(hunk, tokens);
            if idx > 0 {
                body = body.child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .mt(5.0)
                        .pt(5.0)
                        .border_sides([1.0, 0.0, 0.0, 0.0], tokens.line)
                        .child(hunk_el),
                );
            } else {
                body = body.child(hunk_el);
            }
        }
        let scroller = if bare {
            body
        } else {
            col()
                .w_full()
                .min_w(0.0)
                .max_h(360.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(body)
        };
        card = card.child(scroller);
        if d.truncated {
            card = card.child(hline(tokens.line)).child(el().px(12.0).py(8.0).child(lbl(
                "差异已截断（文件已完整写入）",
                tokens.meta_font_size,
                400.0,
                16.0,
                tokens.ink_soft,
            )));
        }
    } else {
        card = card.child(
            col().w_full().min_w(0.0).px(16.0).py(12.0).child(
                text(output)
                    .font(TextStyle::new(tokens.block_font_size, 400.0).lh(18.0))
                    .color(tokens.ink_faint)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .selectable(true),
            ),
        );
    }
    if bare || embedded {
        card
    } else {
        card.radius(11.0).clip_rounded(11.0).border(1.0, tokens.line)
    }
}

fn render_unified_hunk(lines: &[CachedDiffLine], tokens: &ThemeTokens) -> El {
    // Fixed non-selectable left gutter + horizontally scrollable selectable code column keeps
    // line numbers and diff accent bars pinned on horizontal scroll (matching `position: sticky`).
    let mut gutter = col().w(56.0).shrink_by(0.0);
    let mut code_col = col().min_w_frac(1.0);
    for line in lines {
        let (bg, bar, nc) = match line.kind {
            DiffLineKind::Added => (tokens.diff_added_bg, tokens.diff_added_bar, tokens.diff_added_ink),
            DiffLineKind::Deleted => {
                (tokens.diff_deleted_bg, tokens.diff_deleted_bar, tokens.diff_deleted_ink)
            }
            DiffLineKind::Context => (Color::TRANSPARENT, Color::TRANSPARENT, tokens.ink_soft),
        };
        gutter = gutter.child(
            row()
                .w(56.0)
                .h(DIFF_ROW_HEIGHT)
                .fill(bg)
                .center_y()
                .child(el().w(4.0).h(DIFF_ROW_HEIGHT).fill(bar))
                .child(row().w(52.0).pr(12.0).child(el().grow(1.0)).child(lbl(
                    line.number.to_string(),
                    tokens.block_font_size,
                    400.0,
                    DIFF_ROW_HEIGHT,
                    nc,
                ))),
        );
        code_col = code_col.child(row().w_full().h(DIFF_ROW_HEIGHT).fill(bg).pr(16.0).center_y().child(
            highlighted_line_sans(
                &line.text,
                &line.spans,
                tokens.ink,
                tokens.block_font_size,
                DIFF_ROW_HEIGHT,
            ),
        ));
    }
    row()
        .w_full()
        .min_w(0.0)
        .child(gutter)
        .child(col().grow(1.0).min_w(0.0).scroll_x().selection_group(true).child(code_col))
}

fn highlighted_line_sans(
    content: &str,
    spans: &[rune::Span],
    default_color: Color,
    font_size: f32,
    line_height: f32,
) -> El {
    let display = if content.is_empty() { " " } else { content };
    let style = TextStyle::new(font_size, 400.0).lh(line_height);
    if spans.is_empty() || content.is_empty() {
        text(display).font(style).color(default_color).selectable(true)
    } else {
        rich_shared(display, spans.to_vec().into())
            .font(style)
            .color(default_color)
            .selectable(true)
    }
}

fn highlighted_line_mono(
    content: &str,
    spans: &[rune::Span],
    default_color: Color,
    font_size: f32,
    line_height: f32,
) -> El {
    let display = if content.is_empty() { " " } else { content };
    let style = TextStyle::new(font_size, 400.0).mono().lh(line_height);
    if spans.is_empty() || content.is_empty() {
        text(display).font(style).color(default_color).selectable(true)
    } else {
        rich_shared(display, spans.to_vec().into())
            .font(style)
            .color(default_color)
            .selectable(true)
    }
}

/// Syntax-highlighted code viewer matching `DocumentView.tsx::CodeView`.
pub fn code_view(code: &str, path_or_lang: &str, tokens: &ThemeTokens, kit: &Kit) -> El {
    let lines = cached_highlight_code(code, path_or_lang, tokens.dark, kit);
    let mut gutter = col().w(48.0).shrink_by(0.0);
    let mut code_col = col().min_w_frac(1.0);
    for (idx, (line, spans)) in lines.iter().enumerate() {
        gutter = gutter.child(
            row().w(48.0).h(CODE_ROW_HEIGHT).pr(12.0).center_y().child(el().grow(1.0)).child(
                text((idx + 1).to_string())
                    .font(TextStyle::new(12.0, 400.0).mono().lh(CODE_ROW_HEIGHT))
                    .color(tokens.ink_faint),
            ),
        );
        code_col = code_col.child(
            row().w_full().h(CODE_ROW_HEIGHT).pr(16.0).center_y().child(highlighted_line_mono(
                line,
                spans,
                tokens.ink,
                12.5,
                CODE_ROW_HEIGHT,
            )),
        );
    }
    row()
        .w_full()
        .min_w(0.0)
        .child(gutter)
        .child(col().grow(1.0).min_w(0.0).scroll_x().selection_group(true).child(code_col))
}

/// Renders Markdown file content (with optional YAML frontmatter hiding/fencing).
pub fn markdown_document_view(content: &str, hide_frontmatter: bool, tokens: &ThemeTokens, kit: &Kit) -> El {
    Markdown::new(transform_frontmatter(content, hide_frontmatter))
        .selectable(true)
        .scroll_wide(true)
        .render(&build_markdown_style(kit, tokens))
}

/// Interactive Markdown document view with links, copyable code blocks, and zoomable diagrams.
pub fn markdown_document_view_interactive<S: 'static>(
    content: &str,
    hide_frontmatter: bool,
    tokens: &ThemeTokens,
    kit: &Kit,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
    copied_key: Option<&str>,
) -> El {
    let (tok_c, act_l, act_c, act_d) = (tokens.clone(), on_action.clone(), on_action.clone(), on_action);
    let copied = copied_key.map(str::to_owned);
    Markdown::new(transform_frontmatter(content, hide_frontmatter))
        .selectable(true)
        .scroll_wide(true)
        .on_link_key(0u8)
        .on_link(move |s: &mut S, url: &str| act_l(s, FilePanelAction::OpenMarkdownLink(url.to_owned())))
        .code_link(tokens.accent_ink, |code| {
            matches!(
                classify_markdown_href(code),
                MarkdownLinkTarget::External(_) | MarkdownLinkTarget::File(_)
            )
            .then(|| code.trim().to_owned())
        })
        .code_frame_key((tokens.dark, copied.clone()))
        .code_frame(move |card, frame| {
            let ck = format!("fp-md-code-{}", frame.index);
            let is_copied = copied.as_deref() == Some(ck.as_str());
            let (src, act) = (frame.source.to_owned(), act_c.clone());
            let copy_btn = small_icon_btn_color(
                if is_copied { "已复制" } else { "复制代码" },
                if is_copied { &CHECK } else { &COPY },
                13.0,
                if is_copied {
                    tok_c.positive
                } else {
                    tok_c.ink_faint
                },
                &tok_c,
                move |s| act(s, FilePanelAction::CopyDiff { key: ck.clone(), text: src.clone() }),
            );
            let mut box_el = col()
                .w_full()
                .radius(10.0)
                .clip_rounded(10.0)
                .fill(tok_c.fill_subtle)
                .border(0.75, tok_c.line);
            if let Some(lang) = frame.language {
                box_el = box_el
                    .child(
                        row()
                            .w_full()
                            .pl(12.0)
                            .pr(6.0)
                            .py(4.0)
                            .border_sides([0.0, 0.0, 1.0, 0.0], tok_c.line)
                            .center_y()
                            .child(lbl(lang, tok_c.meta_font_size, 400.0, 16.0, tok_c.ink_faint))
                            .child(el().grow(1.0))
                            .child(copy_btn),
                    )
                    .child(card);
            } else {
                box_el = box_el.child(card).child(el().pin(None, Some(6.0), Some(6.0), None).child(copy_btn));
            }
            box_el
        })
        .diagram_frame(move |card, frame| {
            let (src, act) = (frame.source.to_owned(), act_d.clone());
            el().w_full()
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut S| act(s, FilePanelAction::OpenDiagram(src.clone())))
                .child(el().w_full().min_w(0.0).scroll_x().child(card))
        })
        .render(&build_markdown_style(kit, tokens))
}

fn transform_frontmatter(content: &str, hide: bool) -> String {
    let Some(rest) = content.strip_prefix("---\r\n").or_else(|| content.strip_prefix("---\n")) else {
        return content.to_owned();
    };
    let Some(end) = rest.find("\n---\r\n").or_else(|| rest.find("\n---\n")) else {
        return content.to_owned();
    };
    let (yaml, after) = (&rest[..end], &rest[end + 4..]);
    let body = after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n')).unwrap_or(after);
    if hide {
        body.trim_start_matches(['\r', '\n']).to_owned()
    } else {
        format!("```yaml\n{yaml}\n```\n\n{body}")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{DiffLineKind, cached_highlight_diff};
    use crate::theme::{AccentId, ThemeTokens, build_kit};

    #[test]
    fn diff_highlight_cache_reuses_arc_and_colors_github_heading() {
        let tokens = ThemeTokens::new(false, AccentId::Blue);
        let kit = build_kit(false, &tokens);
        let sample = "+1 -1\n@@ -1,3 +1,3 @@\n # Title\n-old\n+new\n";
        let first = cached_highlight_diff("readme.md", sample, None, false, &kit).expect("parsed");
        let second = cached_highlight_diff("readme.md", sample, None, false, &kit).expect("cached");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.hunks.len(), 1);
        assert_eq!(first.hunks[0].len(), 3);
        assert_eq!(first.hunks[0][0].kind, DiffLineKind::Context);
        assert_eq!(first.hunks[0][1].kind, DiffLineKind::Deleted);
        assert_eq!(first.hunks[0][2].kind, DiffLineKind::Added);
    }
}
