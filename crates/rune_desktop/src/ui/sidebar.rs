//! Native Rune port of Singularity's left sidebar (`Sidebar.tsx`, `Menu.tsx`, `shell.css`).

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use protocol::{SessionPhase, SessionSearchHit, ThreadSummary, Workspace};
use rune::{
    Color, Cursor, El, InputMode, Key, Phase, ScrollSpec, TextEdit, TextStyle, col, el, row, text, text_input,
};
use rune_kit::Kit;

use super::motion::{DUR_MENU, DUR_SMOOTH, EnterAnim, SlidingPill, apply_menu_enter, smooth_anim};
use crate::icons;
use crate::state::AppStore;
use crate::state::copy::{NEW_TASK_TITLE, workspace_name};
use crate::state::prefs::{SIDEBAR_WIDTH_MIN, clamp_sidebar_width};
use crate::state::sync::{LiveSessionState, session_state_badge};
use crate::state::workspace::{session_titles, workspace_key};
use crate::theme::{
    HEADER_HEIGHT, RADIUS_LG, RADIUS_MD, RADIUS_SM, ThemeTokens, apply_shadows, color_mix_srgb,
};

const VISIBLE_SESSION_LIMIT: usize = 5;
const RESIZE_HANDLE_HIT_WIDTH: f32 = 8.0;
const SIDEBAR_WORDMARK: &str = "Singularity";
const DUR_SIDEBAR_COLLAPSE: f64 = 0.24;

#[derive(Clone, Debug, PartialEq)]
pub enum SidebarContextMenu {
    Workspace {
        workspace_root: String,
        x: f32,
        y: f32,
    },
    Session {
        session_id: String,
        title: String,
        x: f32,
        y: f32,
    },
}

pub struct SidebarUi {
    pub search: TextEdit,
    pub hovered_workspace: Option<String>,
    pub hovered_session: Option<String>,
    pub expanded_workspaces: BTreeSet<String>,
    pub context_menu: Option<SidebarContextMenu>,
    pub resizing: bool,
    pub resize_start_width: f32,
    /// Optional Unix epoch seconds override for deterministic relative timestamps.
    pub now_epoch_secs: Option<i64>,
    pub anim_width: Option<f32>,
    anim_from: f32,
    anim_target: f32,
    anim_start: f64,
    anim_active: bool,
    time_sec: f64,
    last_collapsed: Option<bool>,
    pub session_slider_ws: Option<String>,
    pub session_slider: SlidingPill,
    pub menu_enter: EnterAnim,
    pub breathe_time_sec: f32,
    pub reduced_motion: bool,
    pub relative_time_tick: u64,
}

impl Default for SidebarUi {
    fn default() -> Self {
        Self {
            search: TextEdit::default(),
            hovered_workspace: None,
            hovered_session: None,
            expanded_workspaces: BTreeSet::new(),
            context_menu: None,
            resizing: false,
            resize_start_width: 0.0,
            now_epoch_secs: None,
            anim_width: None,
            anim_from: 0.0,
            anim_target: 0.0,
            anim_start: 0.0,
            anim_active: false,
            time_sec: 0.0,
            last_collapsed: None,
            session_slider_ws: None,
            session_slider: SlidingPill::new(DUR_SMOOTH),
            menu_enter: EnterAnim::settled(DUR_MENU),
            breathe_time_sec: 0.0,
            reduced_motion: false,
            relative_time_tick: 0,
        }
    }
}

impl SidebarUi {
    pub fn sync_session_slider_from_store(&mut self, store: &AppStore) {
        let mut found: Option<(String, usize)> = None;
        if let Some(sid) = store.active_session_id() {
            for ws in store.workspaces() {
                let root = workspace_key(&ws.root);
                let sessions = store.sessions_for_workspace(&root);
                let show_all = self.expanded_workspaces.contains(&root);
                let visible = if show_all {
                    sessions
                } else {
                    &sessions[..sessions.len().min(VISIBLE_SESSION_LIMIT)]
                };
                if let Some(idx) = visible.iter().position(|s| s.thread_id == sid) {
                    found = Some((root, idx));
                    break;
                }
            }
        }
        match found {
            Some((ws, idx)) => self.sync_session_slider(Some(&ws), Some(idx)),
            None => self.sync_session_slider(None, None),
        }
    }

    pub fn sync_session_slider(&mut self, active_ws: Option<&str>, active_idx: Option<usize>) {
        match (active_ws, active_idx) {
            (Some(ws), Some(idx)) => {
                let y = 2.0 + idx as f32 * 34.0;
                if self.session_slider_ws.as_deref() == Some(ws) && self.session_slider.is_initialized() {
                    self.session_slider.move_to(y);
                } else {
                    self.session_slider_ws = Some(ws.to_owned());
                    self.session_slider.snap(y);
                }
            }
            _ => {
                self.session_slider_ws = None;
                self.session_slider.reset();
            }
        }
    }

    pub fn tick_effects(&mut self, dt_sec: f64, has_running_session: bool) -> bool {
        let mut active = self.session_slider.tick_with_reduced(dt_sec, self.reduced_motion);
        active |= self.menu_enter.tick_with_reduced(dt_sec, self.reduced_motion);
        if has_running_session && !self.reduced_motion {
            let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
                (dt_sec as f32).min(0.25)
            } else {
                0.0
            };
            self.breathe_time_sec = (self.breathe_time_sec + dt) % 1.6;
            active = true;
        }
        active
    }

    pub fn is_animating(&self) -> bool {
        self.anim_active
    }

    /// Smoothly animates sidebar width on collapse/expand toggles. Returns `false` at rest.
    pub fn tick(&mut self, dt_sec: f64, collapsed: bool, expanded_width: f32) -> bool {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        self.time_sec += dt;
        let target = if collapsed {
            0.0
        } else {
            clamp_sidebar_width(expanded_width)
        };
        match self.last_collapsed {
            None => {
                self.last_collapsed = Some(collapsed);
                self.anim_width = Some(target);
                self.anim_target = target;
                self.anim_active = false;
                return false;
            }
            Some(prev) if prev != collapsed => {
                self.last_collapsed = Some(collapsed);
                if self.reduced_motion {
                    self.anim_from = target;
                    self.anim_target = target;
                    self.anim_width = Some(target);
                    self.anim_active = false;
                    return true;
                }
                self.anim_from = self.anim_width.unwrap_or(if prev {
                    0.0
                } else {
                    clamp_sidebar_width(expanded_width)
                });
                self.anim_target = target;
                self.anim_start = self.time_sec;
                self.anim_active = (self.anim_target - self.anim_from).abs() > 0.5;
                if !self.anim_active {
                    self.anim_width = Some(target);
                }
            }
            Some(_) => {}
        }
        if !self.anim_active {
            self.anim_width = Some(target);
            return false;
        }
        let p = ((self.time_sec - self.anim_start) / DUR_SIDEBAR_COLLAPSE).clamp(0.0, 1.0);
        let e = super::model_picker::ease_cubic_bezier_y(0.22, 1.0, 0.36, 1.0, p) as f32;
        self.anim_width = Some(self.anim_from + (self.anim_target - self.anim_from) * e);
        if p >= 1.0 {
            self.anim_width = Some(self.anim_target);
            self.anim_active = false;
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SidebarAction {
    NewTask {
        workspace_root: Option<String>,
    },
    SearchChanged,
    ClearSearch,
    OpenSearchHit {
        session_id: String,
        entry_id: String,
    },
    AddWorkspace,
    RemoveWorkspace(String),
    ToggleWorkspace(String),
    ToggleShowAllSessions(String),
    SelectSession(String),
    RenameSession {
        session_id: String,
        current_title: String,
    },
    DeleteSession {
        session_id: String,
        title: String,
    },
    ToggleCollapse,
    ResizeWidth(f32),
    SetResizing(bool),
    HoverWorkspace(Option<String>),
    HoverSession(Option<String>),
    OpenWorkspaceMenu {
        workspace_root: String,
        x: f32,
        y: f32,
    },
    OpenSessionMenu {
        session_id: String,
        title: String,
        x: f32,
        y: f32,
    },
    CloseContextMenu,
    OpenSettings,
    ToggleTheme,
}

fn lbl(content: &str, size: f32, weight: f32, lh: f32, color: Color) -> El {
    text(content).font(TextStyle::new(size, weight).lh(lh)).color(color)
}

fn nav_row(key: &str, h: f32, label: &str, hover_bg: Color, press_bg: Color) -> El {
    let base = row().key(key).w_full().h(h).px(10.0).gap(9.0).radius(RADIUS_LG);
    base.center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(hover_bg)
        .press_fill(press_bg)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
}

fn icon_btn<S: 'static>(
    key: &str,
    size: f32,
    radius: f32,
    label: &str,
    tokens: &ThemeTokens,
    icon_el: El,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let base = el().key(key).size(size, size).radius(radius).fill(Color::TRANSPARENT);
    base.hover_fill(tokens.surface_hover)
        .press_fill(tokens.soft_fill_hover)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .help(label)
        .center()
        .on_press(on_press)
        .child(icon_el)
}

fn sidebar_toggle_btn<S: 'static>(
    expanded: bool,
    tokens: &ThemeTokens,
    key: &'static str,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    let label = if expanded { "收起侧栏" } else { "展开侧栏" };
    let ic = icons::panel_left(16.0, tokens.ink_soft, 1.75);
    icon_btn(key, 28.0, 7.0, label, tokens, ic, move |s| on_action(s, SidebarAction::ToggleCollapse))
}

/// Renders the collapsible sidebar column (returns a zero-width placeholder when collapsed).
pub fn sidebar_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    _kit: &Kit,
    ui: &SidebarUi,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
    on_search_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
) -> El {
    let full_width = clamp_sidebar_width(store.prefs.sidebar_width);
    let shown_width = if ui.anim_active {
        ui.anim_width
            .unwrap_or(if store.prefs.sidebar_collapsed {
                0.0
            } else {
                full_width
            })
            .max(0.0)
    } else if store.prefs.sidebar_collapsed {
        0.0
    } else {
        full_width
    };
    if store.prefs.sidebar_collapsed && !ui.anim_active {
        return el().key("sidebar-shell-collapsed").w(0.0).h_full();
    }
    let width = full_width;
    let now_secs = ui.now_epoch_secs.unwrap_or_else(current_epoch_secs);
    let wordmark = text(SIDEBAR_WORDMARK)
        .font(TextStyle::new(15.0, 600.0).lh(20.0).tracking(-0.3))
        .color(tokens.ink);
    let topbar = row()
        .w_full()
        .h(HEADER_HEIGHT)
        .pl(18.0)
        .pr(10.0)
        .gap(8.0)
        .center_y()
        .child(wordmark)
        .child(el().grow(1.0))
        .child(sidebar_toggle_btn(true, tokens, "sidebar-toggle", on_action.clone()));

    let new_act = on_action.clone();
    let new_btn = nav_row("sidebar-new-task", 32.0, "新建任务", tokens.soft_fill, tokens.soft_fill_hover)
        .on_press(move |s: &mut S| new_act(s, SidebarAction::NewTask { workspace_root: None }))
        .child(icons::square_pen(15.0, tokens.ink_soft, 1.65))
        .child(lbl("新建任务", 13.0, 400.0, 18.0, tokens.ink));

    let search = search_input_row(tokens, ui, on_action.clone(), on_search_edit);
    let middle = if !ui.search.text.trim().is_empty() {
        search_results_section(store, tokens, &store.search_results, on_action.clone())
    } else {
        workspace_section(store, tokens, ui, now_secs, on_action.clone())
    };
    let body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pt(2.0)
        .px(10.0)
        .pb(10.0)
        .child(col().w_full().mb(6.0).child(new_btn))
        .child(col().w_full().mb(8.0).child(search))
        .child(middle)
        .child(sidebar_footer(tokens, on_action));
    let shell = col().key("sidebar-shell").w(width).min_w(SIDEBAR_WIDTH_MIN).h_full();
    let content = shell
        .fill(tokens.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], tokens.line)
        .child(topbar)
        .child(body);
    if ui.anim_active {
        el().key("sidebar-shell-clip")
            .w(shown_width)
            .h_full()
            .clip_soft(0.0)
            .child(content.absolute(shown_width - width, 0.0))
    } else {
        content
    }
}

/// Fixed expand toggle placed at `(left: 14, top: 10)` when the sidebar is collapsed.
pub fn sidebar_fixed_toggle<S: 'static>(
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    el().key("sidebar-fixed-toggle-anchor").absolute(14.0, 10.0).child(sidebar_toggle_btn(
        false,
        tokens,
        "sidebar-fixed-toggle",
        on_action,
    ))
}

/// Zero-width slot housing an interactive drag handle centered on the sidebar/main seam.
pub fn sidebar_resize_handle<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SidebarUi,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    if store.prefs.sidebar_collapsed || ui.anim_active {
        return el().key("sidebar-resize-collapsed").w(0.0).h_full();
    }
    let start_w = if ui.resizing {
        ui.resize_start_width
    } else {
        clamp_sidebar_width(store.prefs.sidebar_width)
    };
    let bar_color = if ui.resizing {
        tokens.accent
    } else {
        color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.45)
    };
    let bar = el()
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
    let key_act = on_action.clone();
    let handle = el()
        .key("sidebar-resize-handle")
        .w(RESIZE_HANDLE_HIT_WIDTH)
        .h_full()
        .absolute(-RESIZE_HANDLE_HIT_WIDTH * 0.5, 0.0)
        .cursor(Cursor::ResizeColumn)
        .focusable(true)
        .role("separator")
        .label("调整侧栏宽度")
        .on_key(move |s: &mut S, ev, _tx| match ev.key {
            rune::Key::Left => {
                key_act(s, SidebarAction::ResizeWidth(clamp_sidebar_width(start_w - 20.0)));
                true
            }
            rune::Key::Right => {
                key_act(s, SidebarAction::ResizeWidth(clamp_sidebar_width(start_w + 20.0)));
                true
            }
            _ => false,
        })
        .center()
        .on_drag(move |s: &mut S, drag, _tx| match drag.phase {
            Phase::Down => {
                drag.data = start_w;
                on_action(s, SidebarAction::SetResizing(true));
            }
            Phase::Move => on_action(s, SidebarAction::ResizeWidth(clamp_sidebar_width(drag.data + drag.dx))),
            Phase::Up => on_action(s, SidebarAction::SetResizing(false)),
        })
        .child(bar);
    el().key("sidebar-resize-slot").w(0.0).h_full().child(handle)
}

/// Floating right-click context menu overlay for workspaces and sessions (render at window root).
pub fn sidebar_context_menu<S: 'static>(
    tokens: &ThemeTokens,
    ui: &SidebarUi,
    viewport_size: (f32, f32),
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> Option<El> {
    let menu = ui.context_menu.as_ref()?;
    let (pad, menu_w) = (8.0, 152.0);
    let (est_h, entries, raw_x, raw_y) = match menu {
        SidebarContextMenu::Workspace { workspace_root, x, y } => {
            let (root, act, close) = (workspace_root.clone(), on_action.clone(), on_action.clone());
            let rm = menu_item(
                "sidebar-menu-remove-workspace",
                "移除项目",
                icons::trash_2(13.0, tokens.danger, 1.7),
                true,
                tokens,
                move |s| {
                    close(s, SidebarAction::CloseContextMenu);
                    act(s, SidebarAction::RemoveWorkspace(root.clone()));
                },
            );
            (40.0, vec![rm], *x, *y)
        }
        SidebarContextMenu::Session { session_id, title, x, y } => {
            let (sr, tr, ar, cr) = (session_id.clone(), title.clone(), on_action.clone(), on_action.clone());
            let rename = menu_item(
                "sidebar-menu-rename-session",
                "重命名",
                icons::pencil(13.0, tokens.ink_soft, 1.7),
                false,
                tokens,
                move |s| {
                    cr(s, SidebarAction::CloseContextMenu);
                    ar(
                        s,
                        SidebarAction::RenameSession {
                            session_id: sr.clone(),
                            current_title: tr.clone(),
                        },
                    );
                },
            );
            let (sd, td, ad, cd) = (session_id.clone(), title.clone(), on_action.clone(), on_action.clone());
            let delete = menu_item(
                "sidebar-menu-delete-session",
                "删除任务",
                icons::trash_2(13.0, tokens.danger, 1.7),
                true,
                tokens,
                move |s| {
                    cd(s, SidebarAction::CloseContextMenu);
                    ad(
                        s,
                        SidebarAction::DeleteSession {
                            session_id: sd.clone(),
                            title: td.clone(),
                        },
                    );
                },
            );
            (72.0, vec![rename, delete], *x, *y)
        }
    };
    let left = (raw_x + 4.0).clamp(pad, (viewport_size.0 - menu_w - pad).max(pad));
    let top = (raw_y + 2.0).clamp(pad, (viewport_size.1 - est_h - pad).max(pad));
    let box_el = col().key("sidebar-context-menu").w(menu_w).padding(4.0).gap(2.0).radius(12.0);
    let panel = apply_menu_enter(
        apply_shadows(box_el.continuous_corners().fill(tokens.raised), &tokens.shadows.floating)
            .children(entries),
        ui.menu_enter.progress(),
    );
    let bd = el().key("sidebar-context-menu-backdrop").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    Some(
        bd.on_press(move |s: &mut S| on_action(s, SidebarAction::CloseContextMenu))
            .child(el().absolute(left, top).child(panel)),
    )
}

fn search_input_row<S: 'static>(
    tokens: &ThemeTokens,
    ui: &SidebarUi,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
    on_search_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
) -> El {
    let (on_change, on_key) = (on_action.clone(), on_action.clone());
    let has_query = !ui.search.text.is_empty();
    let input = text_input(&ui.search, TextStyle::new(13.0, 400.0).lh(18.0))
        .key("sidebar-search-input")
        .grow(1.0)
        .min_w(0.0)
        .single_line()
        .input_mode(InputMode::Search)
        .label("搜索任务")
        .placeholder("搜索任务", tokens.ink_faint)
        .color(tokens.ink)
        .caret_color(tokens.accent)
        .no_focus_ring()
        .on_edit(on_search_edit)
        .on_input_change(move |s: &mut S, _tx| on_change(s, SidebarAction::SearchChanged))
        .on_input_key(move |s: &mut S, ev, _tx| {
            if ev.key == Key::Escape && has_query {
                on_key(s, SidebarAction::ClearSearch);
                return true;
            }
            false
        });
    let clear_btn = has_query.then(|| {
        el().key("sidebar-search-clear")
            .size(20.0, 20.0)
            .radius(RADIUS_SM)
            .fill(Color::TRANSPARENT)
            .hover_fill(tokens.soft_fill_hover)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label("清除搜索")
            .center()
            .on_press(move |s: &mut S| on_action(s, SidebarAction::ClearSearch))
            .child(icons::x(13.0, tokens.ink_soft, 1.8))
    });
    let ring = color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.65);
    let box_el = row().key("sidebar-search").w_full().h(32.0).pl(10.0).pr(7.0).gap(7.0).radius(9.0);
    box_el
        .fill(tokens.soft_fill)
        .hover_fill(tokens.soft_fill_hover)
        .focus_within_ring(1.0, -1.0, ring)
        .focus_ring_radius(9.0)
        .center_y()
        .child(icons::search(14.0, tokens.ink_soft, 1.75))
        .child(input)
        .children(clear_btn)
}

fn search_results_section<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    hits: &[SessionSearchHit],
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    let mut list = col()
        .key("sidebar-search-results")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(4.0)
        .pb(14.0)
        .scroll(ScrollSpec { stick_bottom: false });
    if hits.is_empty() {
        return list.child(el().w_full().px(10.0).py(8.0).child(lbl(
            "没有匹配的任务",
            12.0,
            400.0,
            16.0,
            tokens.ink_faint,
        )));
    }
    let selected_id = store.active_session_id();
    for hit in hits {
        let active = selected_id == Some(hit.session_id.as_str());
        let title = hit.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(NEW_TASK_TITLE);
        let ws_label = workspace_name(&Workspace { root: hit.workspace_root.clone() });
        let (sid, eid, pick) = (hit.session_id.clone(), hit.entry_id.clone(), on_action.clone());
        let head = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(lbl(title, 13.0, 550.0, 17.0, tokens.ink).truncate().grow(1.0).min_w(0.0))
            .child(lbl(&ws_label, 11.0, 400.0, 14.0, tokens.ink_faint).truncate().max_w(96.0));
        let card = col()
            .key(format!("sidebar-hit-{}", hit.session_id))
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(4.0)
            .radius(9.0);
        let item = card
            .fill(if active {
                tokens.soft_fill
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(tokens.soft_fill)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label(title)
            .on_press(move |s: &mut S| {
                pick(
                    s,
                    SidebarAction::OpenSearchHit {
                        session_id: sid.clone(),
                        entry_id: eid.clone(),
                    },
                )
            })
            .child(head)
            .child(lbl(&hit.snippet, 12.0, 400.0, 16.0, tokens.ink_soft).wrap_anywhere().max_lines(2));
        list = list.child(item);
    }
    list
}

fn workspace_section<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SidebarUi,
    now_secs: i64,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    let add_ws = on_action.clone();
    let add_btn = icon_btn(
        "sidebar-add-workspace",
        26.0,
        7.0,
        "添加项目",
        tokens,
        icons::plus(14.0, tokens.ink_faint, 1.7),
        move |s| {
            add_ws(s, SidebarAction::AddWorkspace);
        },
    );
    let heading = row()
        .w_full()
        .pl(10.0)
        .pr(2.0)
        .py(6.0)
        .center_y()
        .child(lbl("项目", 12.0, 400.0, 16.0, tokens.ink_faint))
        .child(el().grow(1.0))
        .child(add_btn);
    let mut list = col()
        .key("sidebar-workspace-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(6.0)
        .pb(14.0)
        .scroll(ScrollSpec { stick_bottom: false });
    for (ws_idx, workspace) in store.workspaces().iter().enumerate() {
        let root = workspace_key(&workspace.root);
        let sessions = store.sessions_for_workspace(&root);
        let titles = session_titles(sessions);
        let expanded = !store.prefs.sidebar_view.collapsed.iter().any(|k| k == &root);
        let ws_selected = store.prefs.selected_workspace_root.as_deref() == Some(root.as_str())
            && store.active_session_id().is_none();
        let mut group = col().w_full().gap(2.0).child(workspace_row(
            workspace,
            &root,
            ws_idx,
            ws_selected,
            expanded,
            !sessions.is_empty(),
            ui,
            tokens,
            on_action.clone(),
        ));
        if !sessions.is_empty() {
            let show_all = ui.expanded_workspaces.contains(&root);
            let visible = if show_all {
                sessions
            } else {
                &sessions[..sessions.len().min(VISIBLE_SESSION_LIMIT)]
            };
            let slider_active = ui.session_slider_ws.as_deref() == Some(root.as_str())
                && visible.iter().any(|s| store.active_session_id() == Some(s.thread_id.as_str()));
            let mut sc = col().w_full().py(2.0).gap(2.0);
            for session in visible {
                let title = titles.get(&session.thread_id).map(String::as_str).unwrap_or(NEW_TASK_TITLE);
                let sel = store.active_session_id() == Some(session.thread_id.as_str());
                let (live, unread) = (
                    store.sync.live_sessions.get(&session.thread_id),
                    store.unread_sessions.contains(&session.thread_id),
                );
                sc = sc.child(session_row(
                    session,
                    title,
                    sel,
                    slider_active,
                    live,
                    unread,
                    now_secs,
                    ui,
                    tokens,
                    on_action.clone(),
                ));
            }
            if sessions.len() > VISIBLE_SESSION_LIMIT {
                let (toggle_root, more_act) = (root.clone(), on_action.clone());
                let more_lbl = if show_all {
                    "收起".to_owned()
                } else {
                    format!("更多 ({})", sessions.len() - VISIBLE_SESSION_LIMIT)
                };
                let more_btn = el()
                    .key(format!("sidebar-more-{ws_idx}"))
                    .self_start()
                    .ml(17.0)
                    .h(28.0)
                    .px(9.0)
                    .radius(RADIUS_MD)
                    .fill(Color::TRANSPARENT)
                    .hover_fill(tokens.surface_hover)
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .role("button")
                    .label(more_lbl.clone())
                    .center_y()
                    .on_press(move |s: &mut S| {
                        more_act(s, SidebarAction::ToggleShowAllSessions(toggle_root.clone()))
                    })
                    .child(lbl(&more_lbl, 12.0, 400.0, 16.0, tokens.ink_faint));
                sc = sc.child(more_btn);
            }
            let session_stack = if slider_active {
                let pill = apply_shadows(
                    el().key(format!("sidebar-session-slider-{ws_idx}"))
                        .absolute(0.0, ui.session_slider.current_y())
                        .w_full()
                        .h(32.0)
                        .radius(RADIUS_LG)
                        .continuous_corners()
                        .fill(tokens.selected),
                    &tokens.shadows.selected,
                );
                el().w_full().child(pill).child(sc)
            } else {
                sc
            };
            group = group.child(
                el().key(format!("ws-sessions-{ws_idx}"))
                    .w_full()
                    .animated_height_auto(expanded, smooth_anim())
                    .child(session_stack),
            );
        }
        list = list.child(group);
    }
    col().w_full().grow(1.0).min_h(0.0).child(heading).child(list)
}

#[allow(clippy::too_many_arguments)]
fn workspace_row<S: 'static>(
    workspace: &Workspace,
    root: &str,
    ws_idx: usize,
    selected: bool,
    expanded: bool,
    has_sessions: bool,
    ui: &SidebarUi,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    let name = workspace_name(workspace);
    let hovered = ui.hovered_workspace.as_deref() == Some(root);
    let fc = if has_sessions {
        tokens.ink_faint
    } else {
        tokens.ink_faint.alpha(0.68)
    };
    let folder = if has_sessions && expanded {
        icons::folder_open(13.5, fc, 1.65)
    } else {
        icons::folder(13.5, fc, 1.65)
    };
    let (rt, ta, rm, ma) = (root.to_owned(), on_action.clone(), root.to_owned(), on_action.clone());
    let main = row()
        .key(format!("sidebar-ws-{ws_idx}"))
        .grow(1.0)
        .min_w(0.0)
        .h(32.0)
        .pl(10.0)
        .pr(4.0)
        .gap(8.0)
        .radius(RADIUS_LG)
        .center_y()
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(name.clone())
        .on_press(move |s: &mut S| ta(s, SidebarAction::ToggleWorkspace(rt.clone())))
        .on_secondary_press(move |s: &mut S, p, _tx| {
            ma(
                s,
                SidebarAction::OpenWorkspaceMenu {
                    workspace_root: rm.clone(),
                    x: p.x,
                    y: p.y,
                },
            );
        })
        .child(folder)
        .child(lbl(&name, 13.0, 400.0, 20.0, tokens.ink).truncate().grow(1.0).min_w(0.0));
    let (rn, na) = (root.to_owned(), on_action.clone());
    let ic = icons::plus(14.0, tokens.ink_soft, 1.7);
    let new_btn = el().shrink_by(0.0).opacity(if hovered { 1.0 } else { 0.0 }).child(icon_btn(
        &format!("sidebar-ws-new-{ws_idx}"),
        26.0,
        7.0,
        &format!("在 {name} 新建任务"),
        tokens,
        ic,
        move |s| {
            if hovered {
                na(s, SidebarAction::NewTask { workspace_root: Some(rn.clone()) });
            }
        },
    ));
    let (re, ha) = (root.to_owned(), on_action);
    let bg = if selected {
        tokens.soft_fill_hover
    } else {
        Color::TRANSPARENT
    };
    let hover = if selected {
        tokens.soft_fill_hover
    } else {
        tokens.soft_fill
    };
    row()
        .w_full()
        .h(32.0)
        .pr(2.0)
        .gap(2.0)
        .radius(RADIUS_LG)
        .fill(bg)
        .hover_fill(hover)
        .center_y()
        .on_hover_change(move |s: &mut S, over, _tx| {
            ha(s, SidebarAction::HoverWorkspace(over.then(|| re.clone())))
        })
        .child(main)
        .child(new_btn)
}

#[allow(clippy::too_many_arguments)]
fn session_row<S: 'static>(
    session: &ThreadSummary,
    title: &str,
    selected: bool,
    slider_active: bool,
    live: Option<&LiveSessionState>,
    unread: bool,
    now_secs: i64,
    ui: &SidebarUi,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    let badge = session_state_badge(session, live);
    let is_running = live.is_some_and(|l| l.phase != SessionPhase::Idle);
    let dot_color = if is_running {
        Some(tokens.accent)
    } else if unread && !selected {
        match badge.class_name {
            "completed" => Some(tokens.positive),
            "failed" | "interrupted" => Some(tokens.danger),
            _ => None,
        }
    } else {
        None
    };
    let hovered = ui.hovered_session.as_deref() == Some(session.thread_id.as_str());
    let has_status_time = session.status.is_some();
    let show_rel = hovered || selected;
    let rel = if has_status_time {
        relative_time(&session.updated_at, now_secs)
    } else {
        String::new()
    };
    let (sp, pa) = (session.thread_id.clone(), on_action.clone());
    let (sm, tm, ma) = (session.thread_id.clone(), title.to_owned(), on_action.clone());
    let (sh, ha) = (session.thread_id.clone(), on_action);
    let bg = if selected && !slider_active {
        tokens.selected
    } else {
        Color::TRANSPARENT
    };
    let hover = if selected {
        if slider_active {
            Color::TRANSPARENT
        } else {
            tokens.selected
        }
    } else {
        tokens.soft_fill
    };
    let mut item = row()
        .key(format!("sidebar-session-{}", session.thread_id))
        .w_full()
        .h(32.0)
        .pl(26.0)
        .pr(10.0)
        .gap(6.0)
        .radius(RADIUS_LG)
        .fill(bg)
        .hover_fill(hover)
        .center_y()
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(title)
        .on_press(move |s: &mut S| pa(s, SidebarAction::SelectSession(sp.clone())))
        .on_secondary_press(move |s: &mut S, p, _tx| {
            ma(
                s,
                SidebarAction::OpenSessionMenu {
                    session_id: sm.clone(),
                    title: tm.clone(),
                    x: p.x,
                    y: p.y,
                },
            );
        })
        .on_hover_change(move |s: &mut S, over, _tx| {
            ha(s, SidebarAction::HoverSession(over.then(|| sh.clone())))
        })
        .child(
            lbl(title, 13.0, 400.0, 18.0, if selected { tokens.ink } else { tokens.ink_soft })
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(color) = dot_color {
        let dot_opacity = if is_running {
            let phase = (ui.breathe_time_sec / 1.6).rem_euclid(1.0);
            let u = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
            0.35 + 0.65 * u
        } else {
            1.0
        };
        item =
            item.child(el().absolute(11.0, 13.0).size(6.0, 6.0).radius(3.0).fill(color).opacity(dot_opacity));
    }
    if !rel.is_empty() {
        item =
            item.child(lbl(&rel, 11.0, 400.0, 14.0, tokens.ink_faint).shrink_by(0.0).opacity(if show_rel {
                0.85
            } else {
                0.0
            }));
    }
    if selected && !slider_active {
        apply_shadows(item.continuous_corners(), &tokens.shadows.selected)
    } else {
        item
    }
}

fn sidebar_footer<S: 'static>(
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    let settings_act = on_action.clone();
    let settings_btn = nav_row("sidebar-settings", 34.0, "设置", tokens.soft_fill, tokens.soft_fill_hover)
        .grow(1.0)
        .min_w(0.0)
        .on_press(move |s: &mut S| settings_act(s, SidebarAction::OpenSettings))
        .child(icons::settings(15.0, tokens.ink_soft, 1.65))
        .child(lbl("设置", 13.0, 400.0, 18.0, tokens.ink_soft));
    let theme_lbl = if tokens.dark {
        "切换到浅色外观"
    } else {
        "切换到深色外观"
    };
    let ic = if tokens.dark {
        icons::sun(15.0, tokens.ink_soft, 1.65)
    } else {
        icons::moon(15.0, tokens.ink_soft, 1.65)
    };
    let theme_btn = icon_btn("sidebar-theme-toggle", 32.0, 9.0, theme_lbl, tokens, ic, move |s| {
        on_action(s, SidebarAction::ToggleTheme)
    });
    row()
        .w_full()
        .pt(8.0)
        .mt(4.0)
        .gap(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], tokens.line)
        .center_y()
        .child(settings_btn)
        .child(theme_btn)
}

fn menu_item<S: 'static>(
    key: &'static str,
    label: &'static str,
    icon_el: El,
    danger: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let hover = if danger {
        tokens.danger_soft
    } else {
        tokens.surface_hover
    };
    let color = if danger { tokens.danger } else { tokens.ink };
    row()
        .key(key)
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(8.0)
        .radius(RADIUS_MD)
        .fill(Color::TRANSPARENT)
        .hover_fill(hover)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("menuitem")
        .label(label)
        .center_y()
        .on_press(on_press)
        .child(icon_el)
        .child(lbl(label, 13.0, 400.0, 18.0, color))
}

pub(super) fn current_epoch_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn relative_time(iso: &str, now_secs: i64) -> String {
    let Some(then_secs) = parse_iso8601_utc(iso) else {
        return String::new();
    };
    let elapsed = (now_secs - then_secs).max(0);
    if elapsed < 60 {
        "刚刚".to_owned()
    } else if elapsed < 3_600 {
        format!("{}分钟", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("{}小时", elapsed / 3_600)
    } else if elapsed < 7 * 86_400 {
        format!("{}天", elapsed / 86_400)
    } else {
        let (_, m, d) = civil_from_days(then_secs.div_euclid(86_400));
        format!("{m}月{d}日")
    }
}

fn parse_iso8601_utc(s: &str) -> Option<i64> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s.trim()) {
        return Some(dt.timestamp());
    }
    let (date_part, rest) = s.trim().split_once('T')?;
    let mut di = date_part.split('-');
    let (y, m, d): (i64, u32, u32) =
        (di.next()?.parse().ok()?, di.next()?.parse().ok()?, di.next()?.parse().ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let tcore = rest.trim_end_matches('Z').split(['+', '-']).next().unwrap_or("");
    let mut ti = tcore.split('.').next().unwrap_or(tcore).split(':');
    let (h, min, sec): (i64, i64, i64) =
        (ti.next()?.parse().ok()?, ti.next()?.parse().ok()?, ti.next().unwrap_or("0").parse().ok()?);
    Some(days_from_civil(y, m, d) * 86_400 + h * 3_600 + min * 60 + sec)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let (m, d) = (u64::from(month), u64::from(day));
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + (yoe * 365 + yoe / 4 - yoe / 100 + doy) as i64 - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe as i64 + era * 400 + i64::from(m <= 2), m, d)
}
