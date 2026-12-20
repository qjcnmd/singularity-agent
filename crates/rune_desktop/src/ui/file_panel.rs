//! Multi-tab file viewer and unified/split git diff panel.
//!
//! Mirrors `FilePanel.tsx`, `DocumentView.tsx`, `EditDiff.tsx`, `files.css`, and `edit-diff.css`.

use std::collections::{BTreeMap, BTreeSet};

use protocol::{ChangedFile, ChangedFileStatus, DiffStats, TextDocument};
use rune::{Color, Cursor, Drag, El, Phase, ScrollSpec, TextStyle, col, el, rich_shared, row, text};
use rune_kit::syntax::{LineStatus, SyntaxSession, SyntaxTheme, lang_for_path};
use rune_kit::{Kit, Markdown};

use crate::icons::{COPY, EXTERNAL_LINK, FOLDER_OPEN, ROTATE_CW, X, file_type_icon_with_deleted, lucide};
use crate::state::AppStore;
use crate::state::workspace::{FileTab, path_extension, split_path_name_dir, workspace_key};
use crate::theme::{HEADER_HEIGHT, RADIUS_MD, RADIUS_SM, ThemeTokens, build_markdown_style};

const MAX_HIGHLIGHTED_BYTES: usize = 200_000;
const DIFF_ROW_HEIGHT: f32 = 25.0;
const CODE_ROW_HEIGHT: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffViewMode {
    #[default]
    Unified,
    Split,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FilePanelAction {
    SelectTab(String),
    CloseTab(String),
    HidePanel,
    ResizeDelta(f32),
    SetResizing(bool),
    RefreshChanges,
    ToggleDiffFile(String),
    SetDiffViewMode(DiffViewMode),
    ToggleMarkdownSource(String),
    CopyPath(String),
    CopyDiff(String),
    RevealLocalPath { cwd: String, path: String },
    OpenLocalPath { cwd: String, path: String },
    RetryTab(String),
    RetryDiff { cwd: String, path: String },
    OpenFileFromDiff { cwd: String, path: String },
}

/// Ephemeral UI state owned by the host for the multi-tab file and diff panel.
#[derive(Debug, Clone, Default)]
pub struct FilePanelUi {
    pub expanded_diff_files: BTreeSet<String>,
    pub markdown_source_tabs: BTreeSet<String>,
    pub diff_view_mode: DiffViewMode,
    pub resizing: bool,
    pub loading_tabs: BTreeSet<String>,
    pub tab_errors: BTreeMap<String, String>,
    pub diff_errors: BTreeMap<String, String>,
    pub action_errors: BTreeMap<String, String>,
}

impl FilePanelUi {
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
fn small_icon_btn<S: 'static>(
    label: &'static str,
    ic: &'static rune::Icon,
    size: f32,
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
        .on_press(on_press)
        .child(lucide(ic, size, tokens.ink_soft))
}
fn find_open_document<'a>(store: &'a AppStore, cwd: &str, path: &str) -> Option<&'a TextDocument> {
    store
        .open_documents
        .get(path)
        .or_else(|| store.open_documents.get(&format!("{}\0{path}", workspace_key(cwd))))
}

pub fn file_panel_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &FilePanelUi,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
) -> El {
    let Some(active) = store.file_tabs.active_tab() else {
        return el().key("file-panel-empty");
    };
    let mut body = col().w_full().min_w(0.0);
    if let Some(err) = ui.action_errors.get(active.id()) {
        body = body
            .child(
                el().w_full()
                    .px(16.0)
                    .py(6.0)
                    .child(lbl(err, 12.0, 400.0, 16.0, tokens.danger_ink).wrap()),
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
            .child(lbl(err, 12.0, 400.0, 16.0, tokens.danger_ink).wrap())
            .child(
                el().role("button")
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| act(s, FilePanelAction::RetryTab(tid.clone())))
                    .child(lbl("重试", 12.0, 500.0, 16.0, tokens.accent_ink)),
            )
    } else {
        match active {
            FileTab::Changes { cwd, .. } => changed_files_body(
                cwd,
                store.workspace_changes.latest_changed_files(cwd).unwrap_or(&[]),
                store,
                tokens,
                kit,
                ui,
                on_action.clone(),
            ),
            FileTab::File { id, path, cwd, .. } => match find_open_document(store, cwd, path) {
                Some(doc) if is_markdown(path) && !ui.markdown_source_tabs.contains(id) => el()
                    .w_full()
                    .px(20.0)
                    .pt(4.0)
                    .pb(24.0)
                    .child(markdown_document_view(&doc.content, false, tokens, kit)),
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

    let drag_act = on_action.clone();
    let resize = el().key("file-panel-resize").w(6.0).h_full().cursor(Cursor::ResizeEw).on_drag(
        move |s: &mut S, d: &mut Drag, _tx| match d.phase {
            Phase::Down => drag_act(s, FilePanelAction::SetResizing(true)),
            Phase::Move => drag_act(s, FilePanelAction::ResizeDelta(-d.dx)),
            Phase::Up => drag_act(s, FilePanelAction::SetResizing(false)),
        },
    );
    let panel = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(tokens.canvas)
        .child(tab_bar_view(store, active, tokens, on_action.clone()))
        .child(hline(tokens.line))
        .child(toolbar_view(store, active, tokens, ui, on_action))
        .child(body.grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }));
    row()
        .key("file-panel-shell")
        .w(store.prefs.file_panel_width)
        .h_full()
        .fill(tokens.canvas)
        .role("complementary")
        .label("文件")
        .child(el().w(1.0).h_full().fill(tokens.line))
        .child(resize)
        .child(panel)
}

fn tab_bar_view<S: 'static>(
    store: &AppStore,
    active: &FileTab,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, FilePanelAction) + Clone + 'static,
) -> El {
    let mut tabs = row().grow(1.0).min_w(0.0).h(HEADER_HEIGHT).gap(4.0).center_y();
    for tab in &store.file_tabs.tabs {
        let selected = tab.id() == active.id();
        let label = match tab {
            FileTab::Changes { cwd, title, .. } => store
                .workspace_changes
                .latest_changed_files(cwd)
                .map_or_else(|| title.clone(), |fs| format!("{title} ({})", fs.len())),
            FileTab::File { title, .. } => title.clone(),
        };
        let (tid_s, tid_c, act_s, act_c) =
            (tab.id().to_owned(), tab.id().to_owned(), on_action.clone(), on_action.clone());
        let mut tab_btn = row()
            .role("tab")
            .checked(selected)
            .gap(6.0)
            .h(28.0)
            .pl(10.0)
            .pr(4.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| act_s(s, FilePanelAction::SelectTab(tid_s.clone())));
        if let FileTab::File { path, .. } = tab {
            tab_btn = tab_btn.child(file_type_icon_with_deleted(path, 13.5, tokens.dark, false));
        }
        tab_btn = tab_btn.child(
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
            let (act_u, act_sp, act_r) = (on_action.clone(), on_action.clone(), on_action);
            let pill = |label: &'static str, on: bool, cb: Box<dyn Fn(&mut S)>| {
                el().role("radio")
                    .checked(on)
                    .h(22.0)
                    .px(8.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(if on { tokens.canvas } else { Color::TRANSPARENT })
                    .on_press(cb)
                    .child(lbl(
                        label,
                        11.5,
                        if on { 500.0 } else { 400.0 },
                        12.0,
                        if on { tokens.ink } else { tokens.ink_soft },
                    ))
            };
            bar.child(diff_counts_badge(added, deleted, false, tokens))
                .child(el().grow(1.0))
                .child(
                    row()
                        .px(2.0)
                        .py(2.0)
                        .radius(7.0)
                        .fill(tokens.surface_muted)
                        .gap(2.0)
                        .child(pill(
                            "统一",
                            ui.diff_view_mode == DiffViewMode::Unified,
                            Box::new(move |s| {
                                act_u(s, FilePanelAction::SetDiffViewMode(DiffViewMode::Unified))
                            }),
                        ))
                        .child(pill(
                            "分栏",
                            ui.diff_view_mode == DiffViewMode::Split,
                            Box::new(move |s| {
                                act_sp(s, FilePanelAction::SetDiffViewMode(DiffViewMode::Split))
                            }),
                        )),
                )
                .child(small_icon_btn("刷新改动文件", &ROTATE_CW, 13.0, tokens, move |s| {
                    act_r(s, FilePanelAction::RefreshChanges)
                }))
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
            actions = actions
                .child(small_icon_btn("复制路径", &COPY, 13.5, tokens, move |s| {
                    act_cp(s, FilePanelAction::CopyPath(cp.clone()))
                }))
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
            bar.child(lbl(shown_path, 12.0, 400.0, 16.0, tokens.ink_faint).grow(1.0).min_w(0.0).truncate())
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
        let (pt, act_t) = (file.path.clone(), on_action.clone());
        let mut path_row = row().grow(1.0).min_w(0.0).center_y();
        if !dir.is_empty() {
            path_row = path_row.child(lbl(format!("{dir}/"), 12.0, 400.0, 16.0, tokens.ink_faint).truncate());
        }
        path_row = path_row.child(lbl(name, 12.5, 500.0, 16.0, tokens.ink).truncate());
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
        if is_open {
            if let Some(d) = store.workspace_changes.cached_diff(cwd, &file.path, "") {
                let ca = on_action.clone();
                card = card.child(edit_diff_view(
                    &d.path,
                    &d.output,
                    None,
                    true,
                    ui.diff_view_mode,
                    tokens,
                    kit,
                    None::<fn(&mut S)>,
                    Some(move |s: &mut S, txt| ca(s, FilePanelAction::CopyDiff(txt))),
                ));
            } else if let Some(err) = ui.diff_errors.get(&file.path) {
                let (rc, rp, ra) = (cwd.to_owned(), file.path.clone(), on_action.clone());
                card = card.child(
                    row()
                        .px(16.0)
                        .py(10.0)
                        .gap(8.0)
                        .center_y()
                        .child(lbl(err, 12.0, 400.0, 16.0, tokens.danger_ink))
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

/// Renders a syntax-highlighted unified or split diff card matching `EditDiff.tsx`.
#[allow(clippy::too_many_arguments)]
pub fn edit_diff_view<S: 'static>(
    path: &str,
    output: &str,
    diff_stats: Option<&DiffStats>,
    bare: bool,
    mode: DiffViewMode,
    tokens: &ThemeTokens,
    kit: &Kit,
    on_open_file: Option<impl Fn(&mut S) + 'static>,
    on_copy: Option<impl Fn(&mut S, String) + 'static>,
) -> El {
    let parsed = parse_edit_diff(output, diff_stats);
    let (filename, _) = split_path_name_dir(path);
    let (lang, syn_theme) = (lang_for_path(path), SyntaxTheme::from_kit(kit));
    let mut card = col().w_full().min_w(0.0);
    if !bare {
        let name_el = match on_open_file {
            Some(cb) => el()
                .role("button")
                .cursor(Cursor::Pointer)
                .px(6.0)
                .py(2.0)
                .radius(RADIUS_SM)
                .hover_fill(tokens.soft_fill)
                .on_press(cb)
                .child(lbl(filename, 13.0, 400.0, 18.0, tokens.ink_soft)),
            None => lbl(filename, 13.0, 400.0, 18.0, tokens.ink_soft),
        };
        let mut head = row().w_full().min_h(34.0).px(12.0).py(5.0).gap(10.0).center_y().child(name_el);
        if let Some(ref d) = parsed {
            head = head.child(diff_counts_badge(d.added, d.deleted, true, tokens)).child(el().grow(1.0));
            if let Some(copy_cb) = on_copy {
                let copy_txt = if d.has_header {
                    output.split_once('\n').map_or("", |(_, r)| r).to_owned()
                } else {
                    output.to_owned()
                };
                head = head.child(small_icon_btn("复制差异", &COPY, 13.0, tokens, move |s| {
                    copy_cb(s, copy_txt.clone())
                }));
            }
        }
        card = card.child(head).child(hline(tokens.line));
    }
    if let Some(d) = parsed {
        let mut body = col().w_full().min_w(0.0);
        for (idx, hunk) in d.hunks.iter().enumerate() {
            if idx > 0 {
                body = body.child(hline(tokens.line).my(4.0));
            }
            body = body.child(match mode {
                DiffViewMode::Unified => render_unified_hunk(hunk, lang, &syn_theme, tokens),
                DiffViewMode::Split => render_split_hunk(hunk, lang, &syn_theme, tokens),
            });
        }
        card = card.child(body);
        if d.truncated {
            card = card.child(hline(tokens.line)).child(el().px(12.0).py(8.0).child(lbl(
                "差异已截断（文件已完整写入）",
                12.0,
                400.0,
                16.0,
                tokens.ink_soft,
            )));
        }
    } else {
        card = card.child(
            el().px(16.0).py(12.0).child(
                text(output)
                    .font(TextStyle::new(12.5, 400.0).mono().lh(18.0))
                    .color(tokens.ink_faint)
                    .wrap(),
            ),
        );
    }
    if bare {
        card
    } else {
        card.radius(11.0).clip_rounded(11.0).border(1.0, tokens.line)
    }
}

fn render_unified_hunk(
    hunk: &DiffHunk,
    lang: Option<&str>,
    syn_theme: &SyntaxTheme,
    tokens: &ThemeTokens,
) -> El {
    let (mut old_src, mut new_src, mut maps, mut oi, mut ni) =
        (String::new(), String::new(), Vec::with_capacity(hunk.lines.len()), 0usize, 0usize);
    for l in &hunk.lines {
        if l.kind == DiffLineKind::Deleted {
            maps.push((true, oi));
            old_src.push_str(&l.text);
            old_src.push('\n');
            oi += 1;
        } else {
            maps.push((false, ni));
            new_src.push_str(&l.text);
            new_src.push('\n');
            ni += 1;
        }
    }
    let (mut old_s, mut new_s) = (syntax_session(lang, &old_src), syntax_session(lang, &new_src));
    let mut out = col().w_full().min_w(0.0);
    for (i, line) in hunk.lines.iter().enumerate() {
        let (bg, bar, nc) = match line.kind {
            DiffLineKind::Added => (tokens.diff_added_bg, tokens.diff_added_bar, tokens.diff_added_ink),
            DiffLineKind::Deleted => {
                (tokens.diff_deleted_bg, tokens.diff_deleted_bar, tokens.diff_deleted_ink)
            }
            DiffLineKind::Context => (tokens.canvas, Color::TRANSPARENT, tokens.ink_soft),
        };
        let (is_old, li) = maps[i];
        let spans =
            if is_old { old_s.as_mut() } else { new_s.as_mut() }.and_then(|s| s.line_spans(li, syn_theme, 0));
        out = out.child(
            row()
                .w_full()
                .min_h(DIFF_ROW_HEIGHT)
                .fill(bg)
                .center_y()
                .child(el().w(4.0).h(DIFF_ROW_HEIGHT).fill(bar))
                .child(row().w(48.0).pr(10.0).child(el().grow(1.0)).child(lbl(
                    line.number.to_string(),
                    12.0,
                    400.0,
                    DIFF_ROW_HEIGHT,
                    nc,
                )))
                .child(
                    highlighted_line(&line.text, spans, tokens.ink, 12.5, DIFF_ROW_HEIGHT)
                        .grow(1.0)
                        .min_w(0.0)
                        .pr(12.0),
                ),
        );
    }
    out
}

fn render_split_hunk(
    hunk: &DiffHunk,
    lang: Option<&str>,
    syn_theme: &SyntaxTheme,
    tokens: &ThemeTokens,
) -> El {
    let (mut old_src, mut new_src, mut old_idx, mut new_idx, mut oc, mut nc) =
        (String::new(), String::new(), BTreeMap::new(), BTreeMap::new(), 0usize, 0usize);
    for (idx, l) in hunk.lines.iter().enumerate() {
        if matches!(l.kind, DiffLineKind::Deleted | DiffLineKind::Context) {
            old_idx.insert(idx, oc);
            old_src.push_str(&l.text);
            old_src.push('\n');
            oc += 1;
        }
        if matches!(l.kind, DiffLineKind::Added | DiffLineKind::Context) {
            new_idx.insert(idx, nc);
            new_src.push_str(&l.text);
            new_src.push('\n');
            nc += 1;
        }
    }
    let (mut old_s, mut new_s) = (syntax_session(lang, &old_src), syntax_session(lang, &new_src));
    let (mut pairs, mut i) = (Vec::new(), 0);
    while i < hunk.lines.len() {
        match hunk.lines[i].kind {
            DiffLineKind::Context => {
                pairs.push((Some(i), Some(i)));
                i += 1;
            }
            DiffLineKind::Deleted => {
                let d0 = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == DiffLineKind::Deleted {
                    i += 1;
                }
                let a0 = i;
                while i < hunk.lines.len() && hunk.lines[i].kind == DiffLineKind::Added {
                    i += 1;
                }
                for k in 0..(a0 - d0).max(i - a0) {
                    pairs.push(((k < a0 - d0).then_some(d0 + k), (k < i - a0).then_some(a0 + k)));
                }
            }
            DiffLineKind::Added => {
                pairs.push((None, Some(i)));
                i += 1;
            }
        }
    }
    let mut out = col().w_full().min_w(0.0);
    for (li, ri) in pairs {
        let ls = li
            .and_then(|x| old_idx.get(&x).copied())
            .and_then(|o| old_s.as_mut().and_then(|s| s.line_spans(o, syn_theme, 0)));
        let rs = ri
            .and_then(|x| new_idx.get(&x).copied())
            .and_then(|n| new_s.as_mut().and_then(|s| s.line_spans(n, syn_theme, 0)));
        out = out.child(
            row()
                .w_full()
                .min_h(DIFF_ROW_HEIGHT)
                .child(split_cell(li.map(|x| &hunk.lines[x]), false, ls, tokens))
                .child(el().w(1.0).h(DIFF_ROW_HEIGHT).fill(tokens.line))
                .child(split_cell(ri.map(|x| &hunk.lines[x]), true, rs, tokens)),
        );
    }
    out
}

fn split_cell(
    line: Option<&DiffLine>,
    right: bool,
    spans: Option<(LineStatus, Vec<rune::Span>)>,
    tokens: &ThemeTokens,
) -> El {
    let Some(l) = line else {
        return el().grow(1.0).min_w(0.0).h(DIFF_ROW_HEIGHT).fill(tokens.fill_subtle);
    };
    let (bg, bar, nc, num) = match (right, l.kind) {
        (false, DiffLineKind::Deleted) => {
            (tokens.diff_deleted_bg, tokens.diff_deleted_bar, tokens.diff_deleted_ink, l.old_number)
        }
        (true, DiffLineKind::Added) => {
            (tokens.diff_added_bg, tokens.diff_added_bar, tokens.diff_added_ink, l.new_number)
        }
        (false, _) => (tokens.canvas, Color::TRANSPARENT, tokens.ink_soft, l.old_number),
        (true, _) => (tokens.canvas, Color::TRANSPARENT, tokens.ink_soft, l.new_number),
    };
    row()
        .grow(1.0)
        .min_w(0.0)
        .min_h(DIFF_ROW_HEIGHT)
        .fill(bg)
        .center_y()
        .child(el().w(3.0).h(DIFF_ROW_HEIGHT).fill(bar))
        .child(row().w(36.0).pr(6.0).child(el().grow(1.0)).child(lbl(
            num.map(|n| n.to_string()).unwrap_or_default(),
            11.5,
            400.0,
            DIFF_ROW_HEIGHT,
            nc,
        )))
        .child(
            highlighted_line(&l.text, spans, tokens.ink, 12.0, DIFF_ROW_HEIGHT)
                .grow(1.0)
                .min_w(0.0)
                .pr(6.0),
        )
}

fn highlighted_line(
    content: &str,
    spans: Option<(LineStatus, Vec<rune::Span>)>,
    default_color: Color,
    font_size: f32,
    line_height: f32,
) -> El {
    let display = if content.is_empty() { " " } else { content };
    let sp = spans.map(|(_, v)| v).unwrap_or_default();
    let style = TextStyle::new(font_size, 400.0).mono().lh(line_height);
    if sp.is_empty() || content.is_empty() {
        text(display).font(style).color(default_color)
    } else {
        rich_shared(display, sp.into()).font(style).color(default_color)
    }
}

/// Syntax-highlighted code viewer matching `DocumentView.tsx::CodeView`.
pub fn code_view(code: &str, path_or_lang: &str, tokens: &ThemeTokens, kit: &Kit) -> El {
    let normalized = code.replace("\r\n", "\n");
    let lang = lang_for_path(path_or_lang).or(Some(path_or_lang)).filter(|l| !l.is_empty());
    let syn_theme = SyntaxTheme::from_kit(kit);
    let mut session = syntax_session(lang, &normalized);
    let mut out = col().w_full().min_w(0.0);
    for (idx, line) in normalized.split('\n').enumerate() {
        let spans = session.as_mut().and_then(|s| s.line_spans(idx, &syn_theme, 0));
        out = out.child(
            row()
                .w_full()
                .min_h(CODE_ROW_HEIGHT)
                .pr(16.0)
                .center_y()
                .child(
                    row().w(48.0).pr(12.0).child(el().grow(1.0)).child(
                        text((idx + 1).to_string())
                            .font(TextStyle::new(12.0, 400.0).mono().lh(CODE_ROW_HEIGHT))
                            .color(tokens.ink_faint),
                    ),
                )
                .child(highlighted_line(line, spans, tokens.ink, 12.5, CODE_ROW_HEIGHT).grow(1.0).min_w(0.0)),
        );
    }
    out
}

/// Renders Markdown file content (with optional YAML frontmatter hiding/fencing).
pub fn markdown_document_view(content: &str, hide_frontmatter: bool, tokens: &ThemeTokens, kit: &Kit) -> El {
    Markdown::new(transform_frontmatter(content, hide_frontmatter)).render(&build_markdown_style(kit, tokens))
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
