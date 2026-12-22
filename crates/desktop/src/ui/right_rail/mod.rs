//! Right rail floating status panel (G5 porcelain surface).
//!
//! Mirrors `RightRail.tsx`, `RunPanel.tsx`, `ContextPanel.tsx`, `ChangesBlock.tsx`,
//! `TodoProgressPanel.tsx`, `TodoList.tsx`, `BackgroundTasks.tsx`, and `background-tasks.css`.

mod context;
mod tasks;

use std::collections::BTreeSet;

use protocol::{ContextGroup, SessionPhase, VisibleBackgroundTask};
use rune::{Color, Cursor, El, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::Kit;

use crate::icons::{compact_tick_icon, loader_circle};
use crate::state::copy::format_token_count;
use crate::state::sync::selected_session_phase;
use crate::state::timeline::session_metrics_items;
use crate::state::todos::TodoStatus;
use crate::state::workspace::{FileTab, workspace_key};
use crate::state::{AppStore, origin_session, pending_key};
use crate::theme::{
    INSPECTOR_WIDTH, RADIUS_PILL, RADIUS_PORCELAIN, ThemeTokens, color_mix_srgb, porcelain_card,
};

use super::motion::{
    EnterAnim, PopoverAnim, PopoverSpec, TimedFlag, clamp_dt_f32, next_expiry_delay, panel_chevron_anim,
};
use super::primitives::{hline, lbl, rotating_chevron, toggle_set};

use context::{changes_section, run_section};
use tasks::{background_tasks_section, todo_section};

pub(super) const FLOW_CYCLE_SEC: f32 = 4.8;
pub(super) const GLINT_CYCLE_SEC: f32 = 2.4;
pub(super) const SHEEN_CYCLE_SEC: f32 = 2.4;
pub(super) const PANEL_WRAP_SEC: f32 = 48.0;
pub(super) const RAIL_INNER_W: f32 = INSPECTOR_WIDTH - 24.0;
const RIGHT_RAIL_POPOVER_SPEC: PopoverSpec = PopoverSpec {
    open_alpha_dur: 0.165,
    open_transform_dur: 0.380,
    open_alpha_bezier: [0.22, 1.0, 0.36, 1.0],
    open_transform_bezier: [0.22, 1.14, 0.36, 1.0],
    open_dx: 4.0,
    open_dy: -6.0,
    open_scale: 0.92,
    close_alpha_dur: 0.165,
    close_transform_dur: 0.165,
    close_alpha_bezier: [0.4, 0.0, 1.0, 1.0],
    close_transform_bezier: [0.4, 0.0, 1.0, 1.0],
    close_dx: 3.0,
    close_dy: -5.0,
    close_scale: 0.93,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RightRailAction {
    ToggleContextBreakdown,
    ToggleContextGroup(ContextGroup),
    StartCompactConfirmation,
    CancelCompactConfirmation,
    ConfirmCompact,
    RetryContextLoad,
    ToggleChangesList,
    OpenAllChanges,
    OpenChangedFile(String),
    OpenFileTab(String),
    ToggleTodoFold,
    ToggleBackgroundTask(String),
    HoverBackgroundTask(Option<String>),
    StopBackgroundTask(String),
    CopyTaskOutput { key: String, text: String },
}

/// Ephemeral UI state owned by the host for the right rail status panel.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct RightRailUi {
    pub context_open: bool,
    pub active_context_group: Option<ContextGroup>,
    pub compact_confirming: bool,
    pub compact_done: bool,
    pub compact_done_timer: f32,
    pub changes_open: bool,
    pub todo_open: bool,
    pub todo_pill: super::motion::SlidingPill,
    pub todo_auto_fold_at: Option<f64>,
    pub last_todos_all_done: bool,
    pub done_tag_enter: EnterAnim,
    todo_checks: Vec<Option<EnterAnim>>,
    pub copied_key: TimedFlag<String>,
    pub expanded_bg_tasks: BTreeSet<String>,
    pub hovered_bg_task: Option<String>,
    pub time_sec: f32,
    panel_anim: PopoverAnim,
}

impl Default for RightRailUi {
    fn default() -> Self {
        Self {
            context_open: false,
            active_context_group: None,
            compact_confirming: false,
            compact_done: false,
            compact_done_timer: 0.0,
            changes_open: false,
            todo_open: true,
            todo_pill: super::motion::SlidingPill::new(0.30),
            todo_auto_fold_at: None,
            last_todos_all_done: false,
            done_tag_enter: EnterAnim::settled(super::motion::DUR_FADE),
            todo_checks: Vec::new(),
            copied_key: TimedFlag::default(),
            expanded_bg_tasks: BTreeSet::new(),
            hovered_bg_task: None,
            time_sec: 0.0,
            panel_anim: PopoverAnim::default(),
        }
    }
}

impl RightRailUi {
    pub fn is_visible(&self) -> bool {
        self.panel_anim.is_visible()
    }

    /// Synchronizes panel open/close spring animation state with desired visibility.
    pub fn sync_open(&mut self, should_open: bool, rm: bool) {
        let want_open = matches!(
            self.panel_anim.phase(),
            super::motion::PopoverPhase::Open | super::motion::PopoverPhase::Opening
        );
        if should_open != want_open {
            self.panel_anim.set_open(should_open, rm);
        }
    }

    /// Opens or closes immediately with no transition (used by scene startup).
    pub fn snap_open(&mut self, open: bool) {
        self.panel_anim.snap(open);
    }

    /// Returns `(opacity, dx_px, dy_px, scale)` matching `background-tasks.css:44-49`.
    pub fn panel_motion(&self) -> (f32, f32, f32, f32) {
        self.panel_anim.motion(&RIGHT_RAIL_POPOVER_SPEC)
    }

    /// Advances open/close spring and background task clocks. Returns `false` when idle.
    pub fn tick(&mut self, dt_sec: f32, has_running_bg: bool, rm: bool) -> bool {
        let dt = clamp_dt_f32(dt_sec);
        let mut active = self.panel_anim.tick(f64::from(dt), &RIGHT_RAIL_POPOVER_SPEC, rm);
        if has_running_bg && !rm {
            self.time_sec = (self.time_sec + dt) % PANEL_WRAP_SEC;
            active = true;
        }
        active
    }

    /// Convenience wrapper reading running background tasks and active todos directly from [`AppStore`].
    pub fn tick_for_store(&mut self, store: &AppStore, dt_sec: f32, rm: bool) -> bool {
        let dt = clamp_dt_f32(dt_sec);
        let mut active = false;
        if self.compact_done_timer > 0.0 {
            self.compact_done_timer = (self.compact_done_timer - dt).max(0.0);
            if self.compact_done_timer == 0.0 {
                self.compact_done = false;
            }
            active = true;
        }
        // Gate todo cloning and continuous animations when the right rail is closed and settled.
        if !self.is_visible() {
            self.todo_checks.clear();
            return active;
        }
        let open_anim = self.panel_anim.is_animating();
        let running_bg = store.active_background_tasks().iter().any(|t| t.state.is_running());
        let phase = selected_session_phase(&store.sync, store.active_session_id());
        let compacting = phase == SessionPhase::Compacting
            || store
                .pending_actions
                .contains(&pending_key("session.compact", &origin_session(store.active_session_id())));
        if self.compact_confirming && (phase != SessionPhase::Idle || compacting || !store.model_available())
        {
            self.compact_confirming = false;
        }
        active |= self.todo_pill.tick_with_reduced(f64::from(dt), rm);
        active |= self.done_tag_enter.tick_with_reduced(f64::from(dt), rm);
        let todos = store.active_todos();
        // A completed row already present on first display should have a full check.
        let previous_len = self.todo_checks.len();
        self.todo_checks.resize(todos.len(), None);
        for (index, (item, check)) in todos.iter().zip(&mut self.todo_checks).enumerate() {
            if item.status != TodoStatus::Completed {
                *check = None;
            } else if let Some(anim) = check {
                active |= anim.tick_with_reduced(f64::from(dt), rm);
            } else {
                let mut anim = EnterAnim::settled(0.26);
                if index < previous_len && !rm {
                    anim.restart();
                    active = true;
                }
                *check = Some(anim);
            }
        }
        if let Some(active_idx) = todos.iter().position(|t| t.status == TodoStatus::InProgress) {
            self.todo_pill.move_to(active_idx as f32 * 27.0);
        } else {
            self.todo_pill.reset();
        }
        let all_done = !todos.is_empty() && todos.iter().all(|t| t.status == TodoStatus::Completed);
        if !all_done {
            self.todo_open = true;
            self.todo_auto_fold_at = None;
        } else if previous_len == 0 {
            self.todo_open = false;
            self.todo_auto_fold_at = None;
            self.done_tag_enter.snap_settled();
        } else if !self.last_todos_all_done && !rm {
            self.done_tag_enter.restart();
            active = true;
        }
        self.last_todos_all_done = all_done;
        let todos_moving = !rm
            && !todos.is_empty()
            && !all_done
            && (todos.iter().any(|t| t.status == TodoStatus::InProgress) || phase == SessionPhase::Running);
        active |= self.tick(dt, !rm && (running_bg || todos_moving || compacting), rm);
        active || open_anim
    }

    pub fn clear_expired(&mut self, clock_sec: f64) -> bool {
        let mut changed = self.copied_key.clear_expired(clock_sec);
        if let Some(due) = self.todo_auto_fold_at
            && clock_sec >= due
        {
            self.todo_auto_fold_at = None;
            if self.last_todos_all_done {
                self.todo_open = false;
                changed = true;
            }
        }
        changed
    }

    pub fn next_timer_delay(&self, clock_sec: f64) -> Option<std::time::Duration> {
        [
            self.copied_key.remaining(clock_sec),
            next_expiry_delay(&[self.todo_auto_fold_at], clock_sec),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn reset_for_session(&mut self) {
        self.todo_checks.clear();
        self.todo_auto_fold_at = None;
        self.last_todos_all_done = false;
        self.active_context_group = None;
        self.compact_confirming = false;
        self.compact_done = false;
    }

    pub fn toggle_context_group(&mut self, group: ContextGroup) {
        self.active_context_group = if self.active_context_group == Some(group) {
            None
        } else {
            Some(group)
        };
    }

    pub fn toggle_bg_task(&mut self, task_id: &str) {
        toggle_set(&mut self.expanded_bg_tasks, task_id);
    }
}

pub(super) fn trough_color(tokens: &ThemeTokens) -> Color {
    if tokens.dark {
        Color::WHITE.alpha(0.09)
    } else {
        color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.07)
    }
}
pub(super) fn hover_tint(tokens: &ThemeTokens) -> Color {
    color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.055)
}
pub(super) fn accent_grad(tokens: &ThemeTokens) -> (Color, Color) {
    if tokens.dark {
        (tokens.accent, color_mix_srgb(tokens.accent, Color::WHITE, 0.76))
    } else {
        (color_mix_srgb(tokens.accent, Color::WHITE, 0.72), tokens.accent)
    }
}
pub(super) fn chevron_glyph(expanded: bool, size: f32, color: Color) -> El {
    rotating_chevron(expanded, size, color, 1.75, panel_chevron_anim())
}
pub(super) fn disclosure_toggle<S: 'static>(
    key: &'static str,
    title: &str,
    open: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .expanded(open)
        .gap(3.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(lbl(title, 12.5, 560.0, 16.0, tokens.ink))
        .child(chevron_glyph(open, 11.5, tokens.ink_faint))
}
pub(super) fn format_approx_tokens(n: u64) -> String {
    if n > 0 {
        format!("~{}", format_token_count(n).to_ascii_lowercase())
    } else {
        "—".into()
    }
}
pub(super) fn resolve_inspector_cwd(store: &AppStore) -> Option<&str> {
    if let Some(s) = store.sync.session.as_ref()
        && !s.summary.cwd.is_empty()
    {
        return Some(&s.summary.cwd);
    }
    let selected = store.active_workspace()?;
    let sel_key = workspace_key(selected);
    store
        .workspaces()
        .iter()
        .find(|w| workspace_key(&w.root) == sel_key)
        .map(|w| w.root.as_str())
        .or(Some(selected))
}

/// Returns `true` when the right-rail status panel has at least one real section to display.
/// When `false`, both the header toggle button and the floating panel stay hidden instead of
/// showing an empty placeholder.
pub fn has_right_rail_content(store: &AppStore) -> bool {
    if store.active_session_id().is_some() {
        return true;
    }
    let Some(cwd) = resolve_inspector_cwd(store) else {
        return false;
    };
    let has_changes = store.workspace_changes.latest_changed_files(cwd).is_some_and(|f| !f.is_empty());
    let ws_key = workspace_key(cwd);
    let has_tabs = store.file_tabs.tabs.iter().any(|t| workspace_key(t.cwd()) == ws_key);
    has_changes || has_tabs
}

pub fn right_rail_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    _kit: &Kit,
    ui: &RightRailUi,
    max_width: f32,
    max_height: f32,
    on_action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let cwd = resolve_inspector_cwd(store);
    let session_id = store.active_session_id();
    let changed_files = cwd.and_then(|r| store.workspace_changes.latest_changed_files(r)).unwrap_or(&[]);
    let ws_tabs: Vec<&FileTab> = cwd
        .map(|root| {
            let k = workspace_key(root);
            store.file_tabs.tabs.iter().filter(|t| workspace_key(t.cwd()) == k).collect()
        })
        .unwrap_or_default();
    let todos = store.active_todos();
    let phase = selected_session_phase(&store.sync, session_id);
    let running_tasks: Vec<&VisibleBackgroundTask> =
        store.active_background_tasks().iter().filter(|t| t.state.is_running()).collect();
    let metrics = store
        .sync
        .session
        .as_ref()
        .map(|s| session_metrics_items(s.runtime.model_usage.as_ref()))
        .unwrap_or_default();

    let mut sections = Vec::new();
    if session_id.is_some() {
        sections.push(run_section(store, store.sync.session.as_ref(), phase, tokens, ui, on_action.clone()));
    }
    if !changed_files.is_empty() || !ws_tabs.is_empty() {
        sections.push(changes_section(changed_files, &ws_tabs, tokens, ui.changes_open, on_action.clone()));
    }
    if session_id.is_some() && !todos.is_empty() {
        sections.push(todo_section(&todos, phase == SessionPhase::Running, tokens, ui, on_action.clone()));
    }
    if session_id.is_some() && !running_tasks.is_empty() {
        sections.push(background_tasks_section(
            session_id.unwrap_or_default(),
            store,
            &running_tasks,
            tokens,
            ui,
            on_action.clone(),
        ));
    }

    let mut body = col().w_full().min_w(0.0);
    for (idx, sec) in sections.into_iter().enumerate() {
        if idx > 0 {
            body = body.child(el().w_full().px(12.0).child(hline(tokens.line)));
        }
        body = body.child(sec);
    }

    let scroll_max_h = if metrics.is_empty() {
        max_height
    } else {
        (max_height - 30.0).max(120.0)
    };
    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .child(body.scroll(ScrollSpec { stick_bottom: false }).max_h(scroll_max_h));
    if !metrics.is_empty() {
        let mut r = row()
            .w_full()
            .px(12.0)
            .pt(5.0)
            .pb(10.0)
            .gap(4.0)
            .justify_between()
            .clip_soft(0.0)
            .center_y()
            .help("平均首 token 时间 · 平均输出速度 · 会话总用量 · 缓存命中率");
        for item in metrics {
            r = r.child(
                row()
                    .gap(2.5)
                    .shrink_by(0.0)
                    .center_y()
                    .help(item.title)
                    .child(lbl(item.short_label, 9.5, 400.0, 12.0, tokens.ink_faint))
                    .child(lbl(item.value, 10.5, 500.0, 13.0, tokens.ink_soft)),
            );
        }
        inner = inner.child(r);
    }
    porcelain_card(RADIUS_PORCELAIN, tokens.dark, tokens, inner)
        .key("right-rail-panel")
        .on_press(move |s: &mut S| on_action(s, RightRailAction::CancelCompactConfirmation))
        .w(max_width.min(INSPECTOR_WIDTH))
        .role("complementary")
        .label("状态面板")
}

#[derive(Clone, Copy, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat visual state flags for capsule button"
)]
pub(super) struct CapsuleButtonState {
    pub(super) confirm: bool,
    pub(super) error: bool,
    pub(super) disabled: bool,
    pub(super) done: bool,
    pub(super) busy: bool,
}

pub(super) fn capsule_button<S: 'static>(
    key: &'static str,
    label_text: &'static str,
    tokens: &ThemeTokens,
    state: CapsuleButtonState,
    spin_sec: f32,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let CapsuleButtonState { confirm, error, disabled, done, busy } = state;
    let (bg, fg, rim) = if confirm {
        (tokens.accent, tokens.ink_on_accent, tokens.accent)
    } else if error {
        (
            color_mix_srgb(tokens.danger, Color::TRANSPARENT, 0.10),
            tokens.danger,
            color_mix_srgb(tokens.danger, Color::TRANSPARENT, 0.30),
        )
    } else if tokens.dark {
        (Color::WHITE.alpha(0.03), tokens.ink_soft, Color::WHITE.alpha(0.17))
    } else {
        (Color::WHITE.alpha(0.38), tokens.ink_soft, Color::srgba_u8(15, 23, 42, 36))
    };
    let hover = if confirm {
        tokens.accent
    } else if tokens.dark {
        Color::WHITE.alpha(0.09)
    } else {
        Color::WHITE.alpha(0.75)
    };
    let mut content = row().gap(3.0).center();
    if busy {
        content = content.child(
            el().rotate((spin_sec / 0.75) * std::f32::consts::TAU).child(loader_circle(11.0, fg, 2.0)),
        );
    } else if done {
        content = content.child(compact_tick_icon(11.0, tokens.positive));
    }
    let btn = el()
        .key(key)
        .role("button")
        .label(label_text)
        .h(22.0)
        .min_w(48.0)
        .px(10.0)
        .radius(RADIUS_PILL)
        .fill(bg)
        .border(0.75, rim)
        .center()
        .child(content.child(lbl(label_text, 11.0, 500.0, 11.0, fg)));
    if disabled {
        btn.opacity(if busy || done { 0.92 } else { 0.55 })
    } else {
        btn.cursor(Cursor::Pointer).hover_fill(hover).press_scale(0.96).on_press(on_press)
    }
}

pub(super) fn metric_cell(label_text: &str, value: &str, unit: Option<&str>, tokens: &ThemeTokens) -> El {
    let mut val_row = row()
        .gap(3.0)
        .center_y()
        .child(text(value).font(TextStyle::new(18.0, 620.0).lh(20.0).tracking(-0.54)).color(tokens.ink));
    if let Some(u) = unit {
        val_row = val_row.child(lbl(u, 9.0, 400.0, 12.0, tokens.ink_faint).pt(5.0));
    }
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(lbl(label_text, 9.5, 400.0, 12.0, tokens.ink_faint))
        .child(val_row)
}
