//! Right rail floating status panel (G5 porcelain surface).
//!
//! Mirrors `RightRail.tsx`, `RunPanel.tsx`, `ContextPanel.tsx`, `ChangesBlock.tsx`,
//! `TodoProgressPanel.tsx`, `TodoList.tsx`, `BackgroundTasks.tsx`, and `background-tasks.css`.

use std::collections::BTreeSet;

use protocol::{
    ChangedFile, ChangedFileStatus, ContextGroup, ContextModule, SessionOperation, SessionPhase,
    VisibleBackgroundTask,
};
use rune::{Color, Cursor, El, ScrollSpec, Shadow, TextStyle, col, el, row, text};
use rune_kit::Kit;

use crate::icons::{
    CHEVRON_RIGHT, compact_tick_icon, file_type_icon_with_deleted, loader_circle, lucide, stop_square_icon,
    todo_check_icon,
};
use crate::state::copy::{CONTEXT_GROUP_ORDER, context_group_label, format_token_count};
use crate::state::execution::SessionView;
use crate::state::sync::{ContextUsageStats, ContextUsageTone, context_usage_stats, selected_session_phase};
use crate::state::timeline::{plain_command_output, session_metrics_items};
use crate::state::todos::{TodoItem, TodoStatus, todo_progress};
use crate::state::workspace::{FileTab, split_path_name_dir, workspace_key};
use crate::state::{AppStore, origin_control, origin_session, pending_key};
use crate::theme::{
    INSPECTOR_WIDTH, RADIUS_PILL, RADIUS_PORCELAIN, ThemeTokens, color_mix_srgb, hex, porcelain_card,
};

use super::model_picker::{PopoverPhase, ease_cubic_bezier_y};

const FLOW_CYCLE_SEC: f32 = 4.8;
const GLINT_CYCLE_SEC: f32 = 2.4;
const SHEEN_CYCLE_SEC: f32 = 2.4;
const PANEL_WRAP_SEC: f32 = 48.0;
const RAIL_INNER_W: f32 = INSPECTOR_WIDTH - 24.0;
const DUR_PANEL_OPEN_SCALE: f32 = 0.380;
const DUR_PANEL_OPEN_ALPHA: f32 = 0.165;
const DUR_PANEL_CLOSE: f32 = 0.165;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RightRailAction {
    Close,
    ToggleContextBreakdown,
    ToggleContextGroup(ContextGroup),
    CompactClick,
    ConfirmCompact,
    CancelCompact,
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
pub struct RightRailUi {
    pub context_open: bool,
    pub active_context_group: Option<ContextGroup>,
    pub compact_confirming: bool,
    pub compact_done: bool,
    pub compact_done_timer: f32,
    pub last_compaction_done_seq: u64,
    pub changes_open: bool,
    pub todo_open: bool,
    pub todo_pill: super::motion::SlidingPill,
    pub todo_auto_fold_at: Option<f64>,
    pub last_todos_all_done: bool,
    pub done_tag_enter: super::motion::EnterAnim,
    pub copied_key: Option<String>,
    pub copied_expires_at: Option<f64>,
    pub expanded_bg_tasks: BTreeSet<String>,
    pub hovered_bg_task: Option<String>,
    pub context_error: Option<String>,
    pub time_sec: f32,
    pub panel_phase: PopoverPhase,
    pub panel_clock_sec: f32,
    panel_anim_start: f32,
    pub reduced_motion: bool,
}

impl Default for RightRailUi {
    fn default() -> Self {
        Self {
            context_open: false,
            active_context_group: None,
            compact_confirming: false,
            compact_done: false,
            compact_done_timer: 0.0,
            last_compaction_done_seq: 0,
            changes_open: false,
            todo_open: true,
            todo_pill: super::motion::SlidingPill::new(0.30),
            todo_auto_fold_at: None,
            last_todos_all_done: false,
            done_tag_enter: super::motion::EnterAnim::settled(super::motion::DUR_FADE),
            copied_key: None,
            copied_expires_at: None,
            expanded_bg_tasks: BTreeSet::new(),
            hovered_bg_task: None,
            context_error: None,
            time_sec: 0.0,
            panel_phase: PopoverPhase::Closed,
            panel_clock_sec: 0.0,
            panel_anim_start: 0.0,
            reduced_motion: false,
        }
    }
}

impl RightRailUi {
    pub fn is_visible(&self) -> bool {
        self.panel_phase != PopoverPhase::Closed
    }

    /// Synchronizes panel open/close spring animation state with desired visibility.
    pub fn sync_open(&mut self, should_open: bool) {
        match (should_open, self.panel_phase) {
            (true, PopoverPhase::Closed | PopoverPhase::Closing) => {
                self.panel_anim_start = self.panel_clock_sec;
                self.panel_phase = if self.reduced_motion {
                    PopoverPhase::Open
                } else {
                    PopoverPhase::Opening
                };
            }
            (false, PopoverPhase::Open | PopoverPhase::Opening) => {
                self.panel_anim_start = self.panel_clock_sec;
                self.panel_phase = if self.reduced_motion {
                    PopoverPhase::Closed
                } else {
                    PopoverPhase::Closing
                };
            }
            _ => {}
        }
    }

    /// Opens or closes immediately with no transition (used by scene startup).
    pub fn snap_open(&mut self, open: bool) {
        self.panel_phase = if open {
            PopoverPhase::Open
        } else {
            PopoverPhase::Closed
        };
        self.panel_anim_start = self.panel_clock_sec;
    }

    /// Returns `(opacity, dx_px, dy_px, scale)` matching `background-tasks.css:44-49`.
    pub fn panel_motion(&self) -> (f32, f32, f32, f32) {
        let elapsed = (self.panel_clock_sec - self.panel_anim_start).max(0.0);
        match self.panel_phase {
            PopoverPhase::Closed => (0.0, 3.0, -5.0, 0.93),
            PopoverPhase::Open => (1.0, 0.0, 0.0, 1.0),
            PopoverPhase::Opening => {
                let pa = f64::from((elapsed / DUR_PANEL_OPEN_ALPHA).clamp(0.0, 1.0));
                let ps = f64::from((elapsed / DUR_PANEL_OPEN_SCALE).clamp(0.0, 1.0));
                let ea = ease_cubic_bezier_y(0.22, 1.0, 0.36, 1.0, pa) as f32;
                let es = ease_cubic_bezier_y(0.22, 1.14, 0.36, 1.0, ps) as f32;
                (ea.clamp(0.0, 1.0), 4.0 * (1.0 - es), -6.0 * (1.0 - es), 0.92 + 0.08 * es)
            }
            PopoverPhase::Closing => {
                let p = f64::from((elapsed / DUR_PANEL_CLOSE).clamp(0.0, 1.0));
                let e = ease_cubic_bezier_y(0.4, 0.0, 1.0, 1.0, p) as f32;
                ((1.0 - e).clamp(0.0, 1.0), 3.0 * e, -5.0 * e, 1.0 - 0.07 * e)
            }
        }
    }

    /// Advances open/close spring and background task clocks. Returns `false` when idle.
    pub fn tick(&mut self, dt_sec: f32, has_running_bg: bool) -> bool {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        let mut active = false;
        if self.reduced_motion && matches!(self.panel_phase, PopoverPhase::Opening | PopoverPhase::Closing) {
            self.panel_phase = match self.panel_phase {
                PopoverPhase::Opening => PopoverPhase::Open,
                PopoverPhase::Closing => PopoverPhase::Closed,
                other => other,
            };
            return true;
        }
        if matches!(self.panel_phase, PopoverPhase::Opening | PopoverPhase::Closing) {
            self.panel_clock_sec += dt;
            let elapsed = (self.panel_clock_sec - self.panel_anim_start).max(0.0);
            match self.panel_phase {
                PopoverPhase::Opening if elapsed >= DUR_PANEL_OPEN_SCALE => {
                    self.panel_phase = PopoverPhase::Open;
                    active = true;
                }
                PopoverPhase::Closing if elapsed >= DUR_PANEL_CLOSE => {
                    self.panel_phase = PopoverPhase::Closed;
                    active = true;
                }
                _ => active = true,
            }
        }
        if has_running_bg {
            self.time_sec = (self.time_sec + dt) % PANEL_WRAP_SEC;
            active = true;
        }
        active
    }

    /// Convenience wrapper reading running background tasks and active todos directly from [`AppStore`].
    pub fn tick_for_store(&mut self, store: &AppStore, dt_sec: f32) -> bool {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.25)
        } else {
            0.0
        };
        let mut active = false;
        if self.compact_done_timer > 0.0 {
            self.compact_done_timer = (self.compact_done_timer - dt).max(0.0);
            if self.compact_done_timer == 0.0 {
                self.compact_done = false;
            }
            active = true;
        }
        let open_anim = matches!(self.panel_phase, PopoverPhase::Opening | PopoverPhase::Closing);
        let running_bg =
            self.is_visible() && store.active_background_tasks().iter().any(|t| t.state.is_running());
        let phase = selected_session_phase(&store.sync, store.active_session_id());
        let compacting = self.is_visible()
            && (phase == SessionPhase::Compacting
                || store
                    .pending_actions
                    .contains(&pending_key("session.compact", &origin_session(store.active_session_id()))));
        active |= self.todo_pill.tick_with_reduced(f64::from(dt), self.reduced_motion);
        active |= self.done_tag_enter.tick_with_reduced(f64::from(dt), self.reduced_motion);
        let todos = store.active_todos();
        if let Some(active_idx) = todos.iter().position(|t| t.status == TodoStatus::InProgress) {
            self.todo_pill.move_to(active_idx as f32 * 27.0);
        } else {
            self.todo_pill.reset();
        }
        let all_done = !todos.is_empty() && todos.iter().all(|t| t.status == TodoStatus::Completed);
        if all_done && !self.last_todos_all_done && !self.reduced_motion {
            self.done_tag_enter.restart();
            active = true;
        }
        self.last_todos_all_done = all_done;
        let todos_moving = !self.reduced_motion
            && self.is_visible()
            && !todos.is_empty()
            && !all_done
            && (todos.iter().any(|t| t.status == TodoStatus::InProgress) || phase == SessionPhase::Running);
        active |= self.tick(dt, !self.reduced_motion && (running_bg || todos_moving || compacting));
        active || open_anim
    }

    pub fn clear_expired(&mut self, clock_sec: f64) -> bool {
        let mut changed = false;
        if let Some(due) = self.copied_expires_at
            && clock_sec >= due
        {
            self.copied_key = None;
            self.copied_expires_at = None;
            changed = true;
        }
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
        [self.copied_expires_at, self.todo_auto_fold_at]
            .into_iter()
            .flatten()
            .map(|due| (due - clock_sec).max(0.0))
            .reduce(f64::min)
            .map(std::time::Duration::from_secs_f64)
    }

    pub fn reset_for_session(&mut self) {
        self.active_context_group = None;
        self.compact_confirming = false;
        self.compact_done = false;
        self.context_error = None;
    }

    /// Two-step compact confirmation: first click arms confirming, second click returns `true`.
    pub fn handle_compact_click(&mut self) -> bool {
        if self.compact_confirming {
            self.compact_confirming = false;
            true
        } else {
            self.compact_confirming = true;
            false
        }
    }

    pub fn toggle_context_group(&mut self, group: ContextGroup) {
        self.active_context_group = if self.active_context_group == Some(group) {
            None
        } else {
            Some(group)
        };
    }

    pub fn toggle_bg_task(&mut self, task_id: &str) {
        if !self.expanded_bg_tasks.remove(task_id) {
            self.expanded_bg_tasks.insert(task_id.to_owned());
        }
    }
}

fn lbl(s: impl Into<String>, size: f32, weight: f32, lh: f32, color: Color) -> El {
    text(s.into()).font(TextStyle::new(size, weight).lh(lh)).color(color)
}
fn hline(color: Color) -> El {
    el().w_full().h(1.0).fill(color)
}
fn trough_color(tokens: &ThemeTokens) -> Color {
    if tokens.dark {
        Color::WHITE.alpha(0.09)
    } else {
        color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.07)
    }
}
fn hover_tint(tokens: &ThemeTokens) -> Color {
    color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.055)
}
fn accent_grad(tokens: &ThemeTokens) -> (Color, Color) {
    if tokens.dark {
        (tokens.accent, color_mix_srgb(tokens.accent, Color::WHITE, 0.76))
    } else {
        (color_mix_srgb(tokens.accent, Color::WHITE, 0.72), tokens.accent)
    }
}
fn chevron_glyph(expanded: bool, size: f32, color: Color) -> El {
    el().size(size, size)
        .center()
        .rotate(if expanded {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        })
        .rotate_motion(super::motion::panel_chevron_anim())
        .child(lucide(&CHEVRON_RIGHT, size, color))
}
fn disclosure_toggle<S: 'static>(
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
fn format_approx_tokens(n: u64) -> String {
    if n > 0 {
        format!("~{}", format_token_count(n).to_ascii_lowercase())
    } else {
        "—".into()
    }
}
fn format_compact_diff(count: u32) -> String {
    if count < 10_000 {
        return count.to_string();
    }
    let k = count as f64 / 1000.0;
    if k >= 100.0 {
        format!("{}k", k.round() as u64)
    } else {
        let s = format!("{k:.1}");
        format!("{}k", s.strip_suffix(".0").unwrap_or(&s))
    }
}
fn resolve_inspector_cwd(store: &AppStore) -> Option<&str> {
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
            on_action,
        ));
    }

    let mut body = col().w_full().min_w(0.0);
    if sections.is_empty() {
        body = body.child(el().w_full().px(12.0).py(14.0).child(lbl(
            "暂无活动状态",
            12.0,
            400.0,
            18.5,
            tokens.ink_faint,
        )));
    } else {
        for (idx, sec) in sections.into_iter().enumerate() {
            if idx > 0 {
                body = body.child(el().w_full().px(12.0).child(hline(tokens.line)));
            }
            body = body.child(sec);
        }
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
        .w(max_width.min(INSPECTOR_WIDTH))
        .role("complementary")
        .label("状态面板")
}

#[allow(clippy::too_many_arguments)]
fn capsule_button<S: 'static>(
    key: &'static str,
    label_text: &'static str,
    tokens: &ThemeTokens,
    confirm: bool,
    error: bool,
    disabled: bool,
    done: bool,
    busy: bool,
    spin_sec: f32,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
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

fn metric_cell(label_text: &str, value: &str, unit: Option<&str>, tokens: &ThemeTokens) -> El {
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

fn run_section<S: 'static>(
    store: &AppStore,
    session: Option<&SessionView>,
    phase: SessionPhase,
    tokens: &ThemeTokens,
    ui: &RightRailUi,
    on_action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let usage = session.and_then(|s| s.runtime.context_usage.as_ref());
    let ContextUsageStats { percent, tone } = context_usage_stats(usage);
    let has_usage = usage.is_some_and(|u| u.capacity > 0);
    let fill_ratio = if has_usage {
        (percent as f32 / 100.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let used = usage.map_or_else(|| "—".into(), |u| format_token_count(u.used).to_ascii_lowercase());
    let remaining = usage.filter(|u| u.capacity > 0).map_or_else(
        || "—".into(),
        |u| format_token_count(u.capacity.saturating_sub(u.used)).to_ascii_lowercase(),
    );

    let compacting = phase == SessionPhase::Compacting
        || store
            .pending_actions
            .contains(&pending_key("session.compact", &origin_session(store.active_session_id())));
    let compact_err = session
        .and_then(|s| s.runtime.failure.as_ref())
        .is_some_and(|f| f.source == SessionOperation::Compaction);
    let can_compact = store.model_available()
        && session.is_some_and(|s| !s.facts.is_empty())
        && phase == SessionPhase::Idle
        && !compacting
        && !ui.compact_done;
    let pct_color = match tone {
        ContextUsageTone::Warning => tokens.panel_warn,
        ContextUsageTone::Danger => tokens.danger,
        ContextUsageTone::Normal => tokens.ink_soft,
    };
    let (btn_lbl, btn_cfm, btn_err) = if compacting {
        ("整理中", false, false)
    } else if compact_err {
        ("重试", false, true)
    } else if ui.compact_confirming {
        ("确认", true, false)
    } else if ui.compact_done {
        ("已压缩", false, false)
    } else {
        ("压缩", false, false)
    };

    let (t_act, c_act) = (on_action.clone(), on_action.clone());
    let confirming = ui.compact_confirming;
    let btn_disabled = compacting || (!can_compact && !compact_err);
    let head = row()
        .w_full()
        .h(24.0)
        .gap(8.0)
        .center_y()
        .child(disclosure_toggle("ctx-heading-toggle", "上下文", ui.context_open, tokens, move |s| {
            t_act(s, RightRailAction::ToggleContextBreakdown)
        }))
        .child(el().grow(1.0))
        .child(lbl(
            if has_usage {
                format!("{percent}%")
            } else {
                "—".into()
            },
            11.5,
            600.0,
            12.0,
            pct_color,
        ))
        .child(capsule_button(
            "ctx-compact-btn",
            btn_lbl,
            tokens,
            btn_cfm,
            btn_err,
            btn_disabled,
            ui.compact_done,
            compacting,
            ui.time_sec,
            move |s| {
                if compact_err {
                    c_act(s, RightRailAction::ConfirmCompact);
                } else if confirming {
                    c_act(s, RightRailAction::ConfirmCompact);
                } else {
                    c_act(s, RightRailAction::CompactClick);
                }
            },
        ));

    let trough = trough_color(tokens);
    let fill_w = if has_usage && fill_ratio > 0.0 {
        (RAIL_INNER_W * fill_ratio).clamp(10.0, RAIL_INNER_W)
    } else {
        0.0
    };
    let (ga, gb) = match tone {
        ContextUsageTone::Warning => (hex("#efb45f"), hex("#d78925")),
        ContextUsageTone::Danger => (hex("#ef8587"), hex("#df4b52")),
        ContextUsageTone::Normal => accent_grad(tokens),
    };
    let meter = el()
        .key("ctx-meter")
        .w(RAIL_INNER_W)
        .h(10.0)
        .radius(RADIUS_PILL)
        .clip_rounded(RADIUS_PILL)
        .fill(trough)
        .border(0.5, trough)
        .child(
            el().key("ctx-meter-fill")
                .h(10.0)
                .animated_width(fill_w, super::motion::bar_anim())
                .radius(RADIUS_PILL)
                .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, ga), (1.0, gb)]),
        );

    let sec = col()
        .w_full()
        .px(12.0)
        .pt(11.0)
        .pb(9.0)
        .gap(6.0)
        .child(head)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(metric_cell("已用", &used, Some("tokens"), tokens))
                .child(metric_cell("剩余", &remaining, Some("tokens"), tokens)),
        )
        .child(meter);
    sec.child(
        el().key("rail-context-fold")
            .w_full()
            .animated_height_auto(ui.context_open, super::motion::smooth_anim())
            .child(context_drawer(
                store.active_context_modules(),
                ui.active_context_group,
                ui.context_error.as_deref(),
                tokens,
                on_action,
            )),
    )
}

fn context_drawer<S: 'static>(
    modules: &[ContextModule],
    active_group: Option<ContextGroup>,
    load_error: Option<&str>,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let mut out = col().w_full().pt(4.0).gap(1.0);
    if let Some(err) = load_error {
        return out.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(lbl(err, 11.0, 400.0, 15.0, tokens.danger_ink).grow(1.0).min_w(0.0).wrap_anywhere())
                .child(
                    el().role("button")
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut S| on_action(s, RightRailAction::RetryContextLoad))
                        .child(lbl("重试", 11.0, 500.0, 15.0, tokens.accent_ink)),
                ),
        );
    }
    let enabled: Vec<&ContextModule> = modules.iter().filter(|m| m.enabled).collect();
    if enabled.is_empty() {
        return out.child(lbl("当前没有已加载的上下文项。", 11.5, 400.0, 16.0, tokens.ink_faint));
    }
    let hover = hover_tint(tokens);
    for group in CONTEXT_GROUP_ORDER {
        let members: Vec<&ContextModule> = enabled.iter().copied().filter(|m| m.group == group).collect();
        if members.is_empty() {
            continue;
        }
        let (title, total, is_skills) = (
            context_group_label(group),
            members.iter().map(|m| m.tokens).sum::<u64>(),
            group == ContextGroup::Skills,
        );
        if is_skills || members.len() == 1 {
            let mut left = row()
                .gap(4.0)
                .center_y()
                .min_w(0.0)
                .grow(1.0)
                .child(lbl(title, 11.5, 400.0, 16.0, tokens.ink));
            if !is_skills && !members[0].label.eq_ignore_ascii_case(title) {
                left = left.child(lbl(&members[0].label, 10.5, 400.0, 14.0, tokens.ink_faint).truncate());
            }
            out = out.child(row().w_full().h(23.0).px(4.0).gap(8.0).center_y().child(left).child(lbl(
                format_approx_tokens(total),
                10.5,
                400.0,
                14.0,
                tokens.ink_faint,
            )));
            continue;
        }
        let (open, act) = (active_group == Some(group), on_action.clone());
        let mut trig = row()
            .key(format!("ctx-group-{title}"))
            .role("button")
            .expanded(open)
            .w_full()
            .h(23.0)
            .px(4.0)
            .gap(4.0)
            .radius(6.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(hover)
            .on_press(move |s: &mut S| act(s, RightRailAction::ToggleContextGroup(group)))
            .child(lbl(title, 11.5, 400.0, 16.0, tokens.ink))
            .child(lbl(members.len().to_string(), 10.5, 400.0, 14.0, tokens.ink_faint))
            .child(chevron_glyph(open, 11.0, tokens.ink_faint))
            .child(el().grow(1.0));
        if open {
            trig = trig.child(lbl(format_approx_tokens(total), 10.5, 400.0, 14.0, tokens.ink_faint));
        }
        out = out.child(trig);
        let mut inner = col().w_full().min_w(0.0);
        if open {
            for m in members {
                inner = inner.child(
                    row()
                        .w_full()
                        .min_h(20.0)
                        .pl(14.0)
                        .pr(4.0)
                        .gap(8.0)
                        .center_y()
                        .help(m.detail.as_str())
                        .child(
                            lbl(&m.label, 11.0, 400.0, 15.0, tokens.ink_soft).grow(1.0).min_w(0.0).truncate(),
                        )
                        .child(lbl(format_approx_tokens(m.tokens), 10.5, 400.0, 14.0, tokens.ink_faint)),
                );
            }
        }
        out = out.child(
            col()
                .key(format!("ctx-group-body-{title}"))
                .w_full()
                .min_w(0.0)
                .animated_height_auto(open, super::motion::disclosure_anim())
                .child(inner),
        );
    }
    out
}

fn changes_section<S: 'static>(
    changed_files: &[ChangedFile],
    file_tabs: &[&FileTab],
    tokens: &ThemeTokens,
    open: bool,
    on_action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let is_changes = !changed_files.is_empty();
    let (count, ta, td) = (
        if is_changes {
            changed_files.len()
        } else {
            file_tabs.len()
        },
        changed_files.iter().map(|f| f.added).sum::<u32>(),
        changed_files.iter().map(|f| f.deleted).sum::<u32>(),
    );
    let (t_act, o_act) = (on_action.clone(), on_action.clone());
    let head = row()
        .w_full()
        .h(24.0)
        .gap(8.0)
        .center_y()
        .child(disclosure_toggle(
            "chg-heading-toggle",
            if is_changes {
                "未提交改动"
            } else {
                "已打开文件"
            },
            open,
            tokens,
            move |s| t_act(s, RightRailAction::ToggleChangesList),
        ))
        .child(el().grow(1.0))
        .child(capsule_button(
            "chg-open-btn",
            "打开",
            tokens,
            false,
            false,
            false,
            false,
            false,
            0.0,
            move |s| o_act(s, RightRailAction::OpenAllChanges),
        ));

    let mut split = row().w_full().gap(10.0).child(metric_cell(
        if is_changes { "文件" } else { "标签" },
        &count.to_string(),
        None,
        tokens,
    ));
    if is_changes {
        let mut diffs = row().gap(6.0).center_y();
        if ta > 0 {
            diffs = diffs.child(lbl(
                format!("+{}", format_compact_diff(ta)),
                16.0,
                620.0,
                20.0,
                tokens.diff_added_ink,
            ));
        }
        if td > 0 {
            diffs = diffs.child(lbl(
                format!("-{}", format_compact_diff(td)),
                16.0,
                620.0,
                20.0,
                tokens.diff_deleted_ink,
            ));
        }
        if ta == 0 && td == 0 {
            diffs = diffs.child(lbl("—", 16.0, 500.0, 20.0, tokens.ink_faint));
        }
        split = split.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(lbl("增删", 9.5, 400.0, 12.0, tokens.ink_faint))
                .child(diffs),
        );
    }
    let sec = col().w_full().px(12.0).py(9.0).gap(4.0).child(head).child(split);
    let hover = hover_tint(tokens);
    let mut list = col().w_full().pt(4.0).gap(1.0).max_h(184.0).scroll(ScrollSpec { stick_bottom: false });
    if is_changes {
        for f in changed_files {
            let (name, _) = split_path_name_dir(&f.path);
            let (path, act) = (f.path.clone(), on_action.clone());
            let mut item = row()
                .role("button")
                .w_full()
                .min_h(23.0)
                .px(4.0)
                .gap(6.0)
                .radius(5.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(hover)
                .help(format!("{} · {}", super::file_panel::changed_status_label(f.status), f.path))
                .on_press(move |s: &mut S| act(s, RightRailAction::OpenChangedFile(path.clone())))
                .child(file_type_icon_with_deleted(
                    &f.path,
                    14.0,
                    tokens.dark,
                    f.status == ChangedFileStatus::Deleted,
                ))
                .child(lbl(name, 11.5, 400.0, 15.0, tokens.ink_soft).grow(1.0).min_w(0.0).truncate());
            if f.added > 0 {
                item = item.child(lbl(
                    format!("+{}", format_compact_diff(f.added)),
                    11.0,
                    450.0,
                    12.0,
                    tokens.diff_added_ink,
                ));
            }
            if f.deleted > 0 {
                item = item.child(lbl(
                    format!("-{}", format_compact_diff(f.deleted)),
                    11.0,
                    450.0,
                    12.0,
                    tokens.diff_deleted_ink,
                ));
            }
            if f.added == 0 && f.deleted == 0 {
                let c = match f.status {
                    ChangedFileStatus::Added => tokens.diff_added_ink,
                    ChangedFileStatus::Deleted => tokens.diff_deleted_ink,
                    ChangedFileStatus::Modified => tokens.ink_faint,
                };
                item =
                    item.child(lbl(super::file_panel::changed_status_label(f.status), 10.5, 400.0, 12.0, c));
            }
            list = list.child(item);
        }
    } else {
        for tab in file_tabs {
            let (tid, act) = (tab.id().to_owned(), on_action.clone());
            let ic = match tab {
                FileTab::File { path, .. } => path.as_str(),
                FileTab::Changes { title, .. } => title.as_str(),
            };
            list = list.child(
                row()
                    .role("button")
                    .w_full()
                    .min_h(23.0)
                    .px(4.0)
                    .gap(6.0)
                    .radius(5.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(hover)
                    .on_press(move |s: &mut S| act(s, RightRailAction::OpenFileTab(tid.clone())))
                    .child(file_type_icon_with_deleted(ic, 14.0, tokens.dark, false))
                    .child(
                        lbl(tab.title(), 11.5, 400.0, 15.0, tokens.ink_soft).grow(1.0).min_w(0.0).truncate(),
                    ),
            );
        }
    }
    sec.child(
        el().key("rail-changes-fold")
            .w_full()
            .animated_height_auto(open, super::motion::smooth_anim())
            .child(list),
    )
}

fn todo_section<S: 'static>(
    todos: &[TodoItem],
    session_running: bool,
    tokens: &ThemeTokens,
    ui: &RightRailUi,
    on_action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let p = todo_progress(todos);
    let all_done = p.total > 0 && p.done == p.total;
    let is_moving =
        !all_done && (todos.iter().any(|t| t.status == TodoStatus::InProgress) || session_running);
    let ratio = if p.total > 0 {
        (p.done as f32 / p.total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ratio_txt = format!("{}/{}", p.done, p.total);
    let head = if all_done {
        row()
            .key("tp-head-toggle")
            .role("button")
            .expanded(ui.todo_open)
            .w_full()
            .min_h(20.0)
            .gap(7.0)
            .radius(6.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| on_action(s, RightRailAction::ToggleTodoFold))
            .child(lbl("任务清单", 12.5, 560.0, 16.0, tokens.ink))
            .child(super::motion::apply_slide_x_enter(
                row().gap(3.0).center_y().child(todo_check_icon(9.5, tokens.panel_sage)).child(lbl(
                    "已完成",
                    11.0,
                    500.0,
                    12.0,
                    tokens.panel_sage,
                )),
                ui.done_tag_enter.progress(),
                -6.0,
            ))
            .child(el().grow(1.0))
            .child(lbl(ratio_txt, 11.0, 400.0, 12.0, tokens.ink_faint))
            .child(chevron_glyph(ui.todo_open, 11.5, tokens.ink_faint))
    } else {
        row()
            .w_full()
            .min_h(20.0)
            .gap(8.0)
            .center_y()
            .child(lbl("任务清单", 12.5, 560.0, 16.0, tokens.ink))
            .child(el().grow(1.0))
            .child(lbl(ratio_txt, 11.0, 400.0, 12.0, tokens.ink_faint))
    };

    // 8px rounded accent progress bar with sheen sweep when moving.
    let trough = trough_color(tokens);
    let fill_w = if ratio > 0.0 {
        (RAIL_INNER_W * ratio).min(RAIL_INNER_W)
    } else if is_moving {
        8.0
    } else {
        0.0
    };
    let (ga, gb) = accent_grad(tokens);
    let track = el()
        .key("tp-progress-track")
        .role("progressbar")
        .label("任务进度")
        .w(RAIL_INNER_W)
        .h(8.0)
        .radius(RADIUS_PILL)
        .clip_rounded(RADIUS_PILL)
        .fill(trough)
        .border(0.5, trough);
    let mut fill = el()
        .key("tp-progress-fill")
        .animated_width(fill_w, super::motion::bar_anim())
        .h(8.0)
        .radius(RADIUS_PILL)
        .clip_rounded(RADIUS_PILL)
        .linear_gradient(std::f32::consts::FRAC_PI_2, [(0.0, ga), (1.0, gb)]);
    if is_moving && fill_w > 0.0 {
        let sx = -72.0 + ((ui.time_sec % SHEEN_CYCLE_SEC) / SHEEN_CYCLE_SEC) * (RAIL_INNER_W + 110.0);
        fill = fill.child(el().absolute(sx, 0.0).w(72.0).h(8.0).linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [
                (0.0, Color::TRANSPARENT),
                (0.5, Color::WHITE.alpha(0.42)),
                (1.0, Color::TRANSPARENT),
            ],
        ));
    }
    let track = track.child(fill);
    let done_ink =
        color_mix_srgb(tokens.ink_faint, Color::TRANSPARENT, if tokens.dark { 0.78 } else { 0.88 });
    let mut list_inner = col().w_full().gap(1.0);
    if todos.iter().any(|t| t.status == TodoStatus::InProgress) && ui.todo_pill.is_initialized() {
        list_inner = list_inner.child(
            el().key("tp-sliding-pill")
                .absolute(0.0, 0.0)
                .w_full()
                .h(26.0)
                .offset(0.0, ui.todo_pill.current_y())
                .offset_motion(rune::Spring::NONE)
                .radius(8.0)
                .fill(if tokens.dark {
                    Color::WHITE.alpha(0.09)
                } else {
                    Color::WHITE.alpha(0.96)
                })
                .box_shadow(Shadow {
                    x: 0.0,
                    y: 2.0,
                    blur: 7.0,
                    spread: -2.0,
                    color: if tokens.dark {
                        Color::BLACK.alpha(0.44)
                    } else {
                        Color::srgba_u8(15, 23, 42, 30)
                    },
                    inset: false,
                }),
        );
    }
    for item in todos {
        let (done, active) = (item.status == TodoStatus::Completed, item.status == TodoStatus::InProgress);
        let fg = if active {
            tokens.ink
        } else if done {
            done_ink
        } else {
            tokens.ink_soft
        };
        // `TodoProgressPanel.tsx`: render checkmark only on completed rows (no hollow circles).
        let slot = el().size(12.0, 12.0).center().children(done.then(|| {
            el().size(10.5, 10.5)
                .shape(super::motion::draw_check_shape(1.0, 10.5, 1.8, tokens.panel_sage))
        }));
        list_inner = list_inner.child(
            row()
                .w_full()
                .h(26.0)
                .px(7.0)
                .gap(6.0)
                .radius(8.0)
                .center_y()
                .help(&item.content)
                .child(slot)
                .child(
                    lbl(&item.content, 12.0, if active { 500.0 } else { 400.0 }, 16.0, fg)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }
    let list = col()
        .w_full()
        .pt(2.0)
        .max_h(228.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(list_inner);
    col().w_full().px(12.0).pt(9.0).pb(8.0).gap(7.0).child(head).child(track).child(
        el().key("rail-todo-fold")
            .w_full()
            .animated_height_auto(ui.todo_open || !all_done, super::motion::todo_fold_anim())
            .child(list),
    )
}

fn background_tasks_section<S: 'static>(
    session_id: &str,
    store: &AppStore,
    tasks: &[&VisibleBackgroundTask],
    tokens: &ThemeTokens,
    ui: &RightRailUi,
    on_action: impl Fn(&mut S, RightRailAction) + Clone + 'static,
) -> El {
    let head = row()
        .w_full()
        .center_y()
        .child(lbl("后台任务", 12.5, 560.0, 16.0, tokens.ink))
        .child(el().grow(1.0))
        .child(lbl(tasks.len().to_string(), 11.0, 400.0, 12.0, tokens.ink_faint));
    let flow_x = -RAIL_INNER_W + ((ui.time_sec % FLOW_CYCLE_SEC) / FLOW_CYCLE_SEC) * RAIL_INNER_W;
    let glint_w = RAIL_INNER_W * 0.44;
    let glint_x =
        -glint_w + ((ui.time_sec % GLINT_CYCLE_SEC) / GLINT_CYCLE_SEC) * (RAIL_INNER_W + glint_w * 1.6);
    let edge = color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.56);
    let sky_rail = el()
        .key("bg-sky-rail")
        .w(RAIL_INNER_W)
        .h(3.0)
        .radius(RADIUS_PILL)
        .clip_rounded(RADIUS_PILL)
        .fill(color_mix_srgb(tokens.accent, Color::TRANSPARENT, if tokens.dark { 0.18 } else { 0.14 }))
        .child(
            el().absolute(flow_x, 0.0)
                .w(RAIL_INNER_W * 2.0)
                .h(3.0)
                .opacity(if tokens.dark { 0.62 } else { 0.48 })
                .linear_gradient(
                    std::f32::consts::FRAC_PI_2,
                    [
                        (0.0, edge),
                        (0.25, tokens.accent),
                        (0.5, color_mix_srgb(tokens.accent, Color::WHITE, 0.48)),
                        (0.75, tokens.accent),
                        (1.0, edge),
                    ],
                ),
        )
        .child(el().absolute(glint_x, 0.0).w(glint_w).h(3.0).radius(RADIUS_PILL).linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [
                (0.0, Color::TRANSPARENT),
                (0.28, color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.36)),
                (0.52, Color::WHITE.alpha(if tokens.dark { 0.78 } else { 0.88 })),
                (0.68, color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.82)),
                (1.0, Color::TRANSPARENT),
            ],
        ));

    let hover = hover_tint(tokens);
    let mut list = col().w_full().gap(2.0);
    for task in tasks {
        let expanded = ui.expanded_bg_tasks.contains(&task.task_id);
        let title = if task.description.is_empty() {
            task.command.as_str()
        } else {
            task.description.as_str()
        };
        let origin = origin_control(Some(session_id), &task.task_id);
        let pending = store.pending_actions.contains(&pending_key("session.stopBackgroundTask", &origin));
        let err = store.action_errors.get(&origin);
        let (tid_t, tid_s, tid_h, act_t, act_s, act_h) = (
            task.task_id.clone(),
            task.task_id.clone(),
            task.task_id.clone(),
            on_action.clone(),
            on_action.clone(),
            on_action.clone(),
        );
        let show_stop =
            ui.hovered_bg_task.as_deref() == Some(task.task_id.as_str()) || pending || err.is_some();

        let stop_btn = el()
            .role("button")
            .label(if err.is_some() {
                "重试停止后台命令"
            } else {
                "停止后台命令"
            })
            .size(22.0, 22.0)
            .radius(6.0)
            .center()
            .disabled(!show_stop || pending)
            .opacity(if show_stop { 1.0 } else { 0.0 })
            .cursor(if show_stop && !pending {
                Cursor::Pointer
            } else {
                Cursor::Default
            })
            .hover_fill(if show_stop && !pending {
                color_mix_srgb(tokens.danger, Color::TRANSPARENT, 0.12)
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |s: &mut S| {
                if show_stop && !pending {
                    act_s(s, RightRailAction::StopBackgroundTask(tid_s.clone()));
                }
            })
            .child(if pending {
                el().size(8.0, 2.0).radius(1.0).fill(tokens.ink_faint)
            } else {
                stop_square_icon(
                    9.5,
                    if err.is_some() {
                        tokens.danger
                    } else {
                        tokens.ink_faint
                    },
                )
            });
        let mut item = col().w_full().min_w(0.0).child(
            row()
                .w_full()
                .h(28.0)
                .gap(4.0)
                .radius(8.0)
                .center_y()
                .hover_fill(hover)
                .on_hover_change(move |s: &mut S, inside, _| {
                    act_h(s, RightRailAction::HoverBackgroundTask(inside.then(|| tid_h.clone())));
                })
                .child(
                    row()
                        .role("button")
                        .expanded(expanded)
                        .grow(1.0)
                        .min_w(0.0)
                        .h(28.0)
                        .px(5.0)
                        .gap(6.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .help(task.command.as_str())
                        .on_press(move |s: &mut S| {
                            act_t(s, RightRailAction::ToggleBackgroundTask(tid_t.clone()))
                        })
                        .child(lbl(title, 12.0, 460.0, 16.0, tokens.ink).grow(1.0).min_w(0.0).truncate())
                        .child(chevron_glyph(expanded, 11.5, tokens.ink_faint)),
                )
                .child(stop_btn),
        );
        if let Some(error_msg) = err {
            let (tid_r, act_r) = (task.task_id.clone(), on_action.clone());
            item = item.child(
                row()
                    .w_full()
                    .px(6.0)
                    .pb(4.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        lbl(error_msg, 11.0, 400.0, 15.0, tokens.danger).grow(1.0).min_w(0.0).wrap_anywhere(),
                    )
                    .child(
                        el().role("button")
                            .disabled(pending)
                            .cursor(if pending { Cursor::Default } else { Cursor::Pointer })
                            .on_press(move |s: &mut S| {
                                if !pending {
                                    act_r(s, RightRailAction::StopBackgroundTask(tid_r.clone()));
                                }
                            })
                            .child(lbl("重试停止", 11.0, 500.0, 15.0, tokens.danger)),
                    ),
            );
        }
        let plain = plain_command_output(&task.output);
        let out_text = if plain.is_empty() {
            format!("$ {}", task.command)
        } else {
            format!("$ {}\n{plain}", task.command)
        };
        let copy_key = format!("bg-copy-{}", task.task_id);
        let is_copied = ui.copied_key.as_deref() == Some(copy_key.as_str());
        let (out_copy, act_cp) = (out_text.clone(), on_action.clone());
        item = item.child(
            col()
                .key(format!("bg-body-{}", task.task_id))
                .w_full()
                .min_w(0.0)
                .animated_height_auto(expanded, super::motion::disclosure_anim())
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .px(6.0)
                        .gap(4.0)
                        .child(hline(tokens.line))
                        .child(
                            row().w_full().center_y().child(el().grow(1.0)).child(
                                el().role("button")
                                    .size(22.0, 22.0)
                                    .radius(5.0)
                                    .hover_fill(tokens.soft_fill)
                                    .press_scale(0.94)
                                    .cursor(Cursor::Pointer)
                                    .center()
                                    .label(if is_copied { "已复制" } else { "复制输出" })
                                    .on_press(move |s: &mut S| {
                                        act_cp(
                                            s,
                                            RightRailAction::CopyTaskOutput {
                                                key: copy_key.clone(),
                                                text: out_copy.clone(),
                                            },
                                        )
                                    })
                                    .child(if is_copied {
                                        crate::icons::check(12.0, tokens.positive, 2.0)
                                    } else {
                                        crate::icons::copy(12.0, tokens.ink_faint, 1.75)
                                    }),
                            ),
                        )
                        .child(
                            col()
                                .w_full()
                                .min_w(0.0)
                                .py(4.0)
                                .max_h(196.0)
                                .scroll(ScrollSpec { stick_bottom: false })
                                .selection_group(true)
                                .child(
                                    text(out_text)
                                        .font(TextStyle::new(11.5, 400.0).mono().lh(17.0))
                                        .color(tokens.ink_soft)
                                        .w_full()
                                        .min_w(0.0)
                                        .wrap_anywhere()
                                        .selectable(true),
                                ),
                        ),
                ),
        );
        list = list.child(item);
    }
    col().w_full().px(12.0).py(9.0).gap(6.0).child(head).child(sky_rail).child(list)
}

/// Reusable plain checklist matching `TodoList.tsx`.
pub fn todo_list_view(todos: &[TodoItem], tokens: &ThemeTokens) -> El {
    if todos.is_empty() {
        return el().px(8.0).py(6.0).child(lbl("暂无待办", 12.0, 400.0, 16.0, tokens.ink_faint));
    }
    let mut list = col().w_full().gap(2.0);
    for item in todos {
        let (done, active) = (item.status == TodoStatus::Completed, item.status == TodoStatus::InProgress);
        let icon_el = el().size(15.0, 15.0).center().child(if done {
            todo_check_icon(11.0, tokens.panel_sage)
        } else {
            el().size(11.0, 11.0)
                .radius(5.5)
                .border(1.25, if active { tokens.accent } else { tokens.ink_faint })
        });
        let fg = if active {
            tokens.ink
        } else if done {
            tokens.ink_faint
        } else {
            tokens.ink_soft
        };
        let mut t = lbl(&item.content, 12.5, if active { 500.0 } else { 400.0 }, 18.5, fg)
            .grow(1.0)
            .min_w(0.0)
            .wrap_anywhere();
        if done {
            t = t.strike(0, item.content.len(), Some(tokens.ink_faint.alpha(0.55)));
        }
        let r = row().w_full().px(7.0).py(5.0).gap(7.0).radius(8.0).center_y().child(icon_el).child(t);
        list = list.child(if active { r.fill(tokens.soft_fill) } else { r });
    }
    list
}
