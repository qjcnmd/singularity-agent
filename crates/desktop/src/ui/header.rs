//! Native Rune port of Singularity's top conversation header (`app.tsx`, `HeaderActions.tsx`,
//! `shell.css`, `background-tasks.css`).

use rune::{Color, Cursor, El, TextStyle, col, el, row, text};
use rune_kit::Kit;

use super::motion::{DUR_MENU, EnterAnim, apply_menu_enter, clamp_dt};
use super::primitives::{hline, menu_item};
use crate::icons;
use crate::state::AppStore;
use crate::state::copy::workspace_name;
use crate::state::sync::{ContextUsageTone, context_usage_stats, running_task_count};
use crate::state::workspace::{resolve_session_title, workspace_key};
use crate::theme::{
    HEADER_HEIGHT, RADIUS_PILL, TITLEBAR_HEIGHT, ThemeTokens, apply_shadows, color_mix_srgb, hex,
};
use crate::ui::activity_icons::{ActivityIcon, render_activity_icon};

const RAIL_WIDTH: f32 = 24.0;
const RAIL_HEIGHT: f32 = 2.0;
/// Minimum visible rounded pill width for non-zero context usage so `1%` never renders as a ragged sliver.
const MIN_NONZERO_FILL_WIDTH: f32 = 4.0;

/// Ephemeral UI state owned by the host for the conversation header bar.
#[derive(Clone, Debug)]
pub struct HeaderUi {
    pub menu_open: bool,
    pub status_hovered: bool,
    pub status_motion: EnterAnim,
    pub menu_enter: EnterAnim,
    pub stream_time_sec: f32,
}

impl Default for HeaderUi {
    fn default() -> Self {
        Self {
            menu_open: false,
            status_hovered: false,
            status_motion: EnterAnim::settled(0.56),
            menu_enter: EnterAnim::settled(DUR_MENU),
            stream_time_sec: 0.0,
        }
    }
}

impl HeaderUi {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
    )]
    pub fn tick(&mut self, dt_sec: f64, is_running: bool, reduced_motion: bool) -> bool {
        let mut active = self.menu_enter.tick(dt_sec);
        active |= self.status_motion.tick_with_reduced(dt_sec, reduced_motion);
        if is_running {
            self.stream_time_sec = (self.stream_time_sec + clamp_dt(dt_sec) as f32) % 2.8;
            active = true;
        }
        active
    }
}

/// Every user interaction emitted by the conversation header and its actions menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderAction {
    ToggleStatusPanel,
    OpenRightRailFiles,
    CompactContext,
    ToggleTheme,
    OpenSettings,
    ToggleHeaderMenu,
    CloseHeaderMenu,
    HoverStatusPill(bool),
}

/// Renders the 48pt conversation header bar with active session title, workspace tag, and
/// context usage and status panel toggle.
pub fn header_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    _kit: &Kit,
    ui: &HeaderUi,
    on_action: impl Fn(&mut S, HeaderAction) + Clone + 'static,
) -> El {
    let left_pad = 24.0;

    let title_block = resolve_header_title(store).map(|(title, ws_name)| {
        let mut h = row().gap(8.0).min_w(0.0).shrink_by(1.0).center_y().child(
            text(title)
                .font(TextStyle::new(14.0, 600.0).lh(20.0).tracking(-0.21))
                .color(tokens.ink)
                .truncate()
                .min_w(0.0),
        );
        if let Some(ws) = ws_name {
            h = h.child(
                text(ws)
                    .font(TextStyle::new(12.0, 400.0).lh(16.0))
                    .color(tokens.ink_faint)
                    .truncate()
                    .max_w(140.0),
            );
        }
        h
    });

    let has_status_content = crate::ui::right_rail::has_right_rail_content(store);
    let actions = has_status_content.then(|| {
        let file_panel_visible = !store.file_tabs.tabs.is_empty() && !store.file_panel_hidden;
        let inspector_open = !file_panel_visible && store.prefs.background_open;
        let button = status_panel_button(store, tokens, ui, inspector_open, on_action);
        // Reserve the toggle's header space while it sits above the panel backdrop.
        let session = store.sync.session.as_ref();
        let has_meter = session.is_some_and(|s| s.runtime.context_usage.is_some())
            || running_task_count(&store.sync.live_sessions, store.active_session_id()) > 0;
        el().w(if has_meter { 72.0 } else { 31.0 }).portal("status-toggle", button).shrink_by(0.0)
    });

    row()
        .key("conversation-header")
        .w_full()
        .h(HEADER_HEIGHT)
        .pl(left_pad)
        .pr(16.0)
        .gap(10.0)
        .fill(tokens.canvas)
        .center_y()
        .children(title_block)
        .child(el().grow(1.0))
        .children(actions)
}

/// Floating header actions popover menu (render at window root when `ui.menu_open` is true).
pub fn header_actions_menu<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &HeaderUi,
    viewport_size: (f32, f32),
    on_action: impl Fn(&mut S, HeaderAction) + Clone + 'static,
) -> Option<El> {
    if !ui.menu_open {
        return None;
    }
    let menu_w = 168.0;
    let left = (viewport_size.0 - menu_w - 16.0).max(8.0);
    let top = TITLEBAR_HEIGHT + HEADER_HEIGHT + 4.0;

    let close_a = on_action.clone();
    let act_a = on_action.clone();
    let status_label = if store.prefs.background_open {
        "收起状态面板"
    } else {
        "展开状态面板"
    };
    let status_item = menu_item(
        "header-menu-status",
        status_label,
        Some(render_activity_icon(ActivityIcon::PanelP13, 14.0, tokens.ink_soft, false, 0.0)),
        false,
        tokens,
        move |s: &mut S| {
            close_a(s, HeaderAction::CloseHeaderMenu);
            act_a(s, HeaderAction::ToggleStatusPanel);
        },
    );

    let close_b = on_action.clone();
    let act_b = on_action.clone();
    let files_item = menu_item(
        "header-menu-files",
        "文件与改动",
        Some(icons::file_text(13.5, tokens.ink_soft, 1.7)),
        false,
        tokens,
        move |s: &mut S| {
            close_b(s, HeaderAction::CloseHeaderMenu);
            act_b(s, HeaderAction::OpenRightRailFiles);
        },
    );

    let close_c = on_action.clone();
    let act_c = on_action.clone();
    let compacting = store.is_compacting_session(store.active_session_id());
    let compact_item = menu_item(
        "header-menu-compact",
        if compacting {
            "整理中…"
        } else {
            "压缩上下文"
        },
        Some(render_activity_icon(ActivityIcon::Compaction, 14.0, tokens.ink_soft, false, 0.0)),
        false,
        tokens,
        move |s: &mut S| {
            close_c(s, HeaderAction::CloseHeaderMenu);
            if !compacting {
                act_c(s, HeaderAction::CompactContext);
            }
        },
    );

    let close_d = on_action.clone();
    let act_d = on_action.clone();
    let theme_label = if tokens.dark {
        "切换到浅色外观"
    } else {
        "切换到深色外观"
    };
    let theme_item = menu_item(
        "header-menu-theme",
        theme_label,
        Some(if tokens.dark {
            icons::sun(13.5, tokens.ink_soft, 1.7)
        } else {
            icons::moon(13.5, tokens.ink_soft, 1.7)
        }),
        false,
        tokens,
        move |s: &mut S| {
            close_d(s, HeaderAction::CloseHeaderMenu);
            act_d(s, HeaderAction::ToggleTheme);
        },
    );

    let close_e = on_action.clone();
    let act_e = on_action.clone();
    let settings_item = menu_item(
        "header-menu-settings",
        "设置",
        Some(icons::settings(13.5, tokens.ink_soft, 1.7)),
        false,
        tokens,
        move |s: &mut S| {
            close_e(s, HeaderAction::CloseHeaderMenu);
            act_e(s, HeaderAction::OpenSettings);
        },
    );

    let panel = apply_menu_enter(
        apply_shadows(
            col()
                .key("header-actions-menu")
                .w(menu_w)
                .padding(4.0)
                .gap(2.0)
                .radius(12.0)
                .continuous_corners()
                .fill(tokens.raised),
            &tokens.shadows.floating,
        )
        .child(status_item)
        .child(files_item)
        .child(compact_item)
        .child(hline(tokens.line).my(2.0))
        .child(theme_item)
        .child(settings_item),
        ui.menu_enter.progress(),
    );

    let dismiss = on_action;
    Some(
        el().key("header-menu-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .on_press(move |s: &mut S| dismiss(s, HeaderAction::CloseHeaderMenu))
            .child(el().absolute(left, top).child(panel)),
    )
}

fn status_icon(ink: Color, progress: f32) -> El {
    crate::ui::activity_icons::render_activity_icon(
        crate::ui::activity_icons::ActivityIcon::PanelP13,
        16.0,
        ink,
        true,
        progress,
    )
}

fn status_panel_button<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &HeaderUi,
    inspector_open: bool,
    on_action: impl Fn(&mut S, HeaderAction) + Clone + 'static,
) -> El {
    let usage = store.sync.session.as_ref().and_then(|s| s.runtime.context_usage.as_ref());
    let running = running_task_count(&store.sync.live_sessions, store.active_session_id());
    let stats = context_usage_stats(usage);

    let label_color = match stats.tone {
        ContextUsageTone::Warning => tokens.panel_warn,
        ContextUsageTone::Danger => tokens.danger,
        ContextUsageTone::Normal => {
            if inspector_open || ui.status_hovered {
                tokens.ink
            } else {
                tokens.ink_soft
            }
        }
    };

    let rail_bg = if tokens.dark {
        Color::WHITE.alpha(0.14)
    } else {
        color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.12)
    };
    let fill_color = match stats.tone {
        ContextUsageTone::Warning => hex("#d7861e"),
        ContextUsageTone::Danger => tokens.danger,
        ContextUsageTone::Normal => tokens.accent,
    };

    let tone_override = matches!(stats.tone, ContextUsageTone::Warning | ContextUsageTone::Danger);
    let fill_el = if running > 0 && !tone_override {
        let edge = color_mix_srgb(tokens.accent, Color::TRANSPARENT, if tokens.dark { 0.56 } else { 0.68 });
        let peak = color_mix_srgb(tokens.accent, Color::WHITE, if tokens.dark { 0.55 } else { 0.42 });
        let shift_x = -((ui.stream_time_sec % 2.8) / 2.8) * RAIL_WIDTH;
        el().absolute(shift_x, 0.0).w(RAIL_WIDTH * 2.0).h(RAIL_HEIGHT).linear_gradient(
            90.0_f32.to_radians(),
            [
                (0.0, edge),
                (0.17, tokens.accent),
                (0.26, peak),
                (0.36, tokens.accent),
                (0.50, edge),
                (0.67, tokens.accent),
                (0.76, peak),
                (0.86, tokens.accent),
                (1.0, edge),
            ],
        )
    } else if usage.is_some() && stats.percent > 0 {
        let fill_w = (RAIL_WIDTH * (stats.percent as f32 / 100.0)).clamp(MIN_NONZERO_FILL_WIDTH, RAIL_WIDTH);
        el().animated_width(fill_w, super::motion::bar_anim())
            .h(RAIL_HEIGHT)
            .radius(RADIUS_PILL)
            .fill(fill_color)
    } else {
        el().animated_width(0.0, super::motion::bar_anim()).h(RAIL_HEIGHT)
    };

    let rail = el()
        .key("header-status-rail")
        .w(RAIL_WIDTH)
        .h(RAIL_HEIGHT)
        .radius(RADIUS_PILL)
        .clip_rounded(RAIL_HEIGHT * 0.5)
        .fill(rail_bg)
        .child(fill_el);

    let stroke = if inspector_open {
        tokens.accent_ink
    } else {
        label_color
    };
    let panel = status_icon(stroke, ui.status_motion.progress());
    let tooltip =
        usage.map_or_else(|| "状态面板".to_owned(), |_| format!("状态面板 · 上下文 {}%", stats.percent));
    let aria_label = if inspector_open {
        "收起状态面板"
    } else {
        "展开状态面板"
    };

    let toggle = on_action.clone();
    let menu = on_action.clone();
    let hover = on_action;

    row()
        .key("header-status-pill")
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .radius(7.0)
        .fill(Color::TRANSPARENT)
        .focus_ring(1.5, 1.0, color_mix_srgb(tokens.accent, Color::TRANSPARENT, 0.75))
        .focus_ring_radius(7.0)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(aria_label)
        .help(tooltip)
        .center()
        .on_press(move |s: &mut S| toggle(s, HeaderAction::ToggleStatusPanel))
        .on_secondary_press(move |s: &mut S, _p, _tx| menu(s, HeaderAction::ToggleHeaderMenu))
        .on_hover_change(move |s: &mut S, over, _tx| hover(s, HeaderAction::HoverStatusPill(over)))
        .children((usage.is_some() || running > 0).then(|| {
            col()
                .gap(2.0)
                .center()
                .children(usage.map(|_| {
                    text(format!("{}%", stats.percent))
                        .font(TextStyle::new(11.5, 500.0).lh(12.0))
                        .color(label_color)
                }))
                .child(rail)
        }))
        .child(panel)
}

fn resolve_header_title(store: &AppStore) -> Option<(String, Option<String>)> {
    let session_id = store.active_session_id()?;
    let ws_root = store.active_workspace();
    let sessions = ws_root.map_or(&[][..], |root| store.sessions_for_workspace(root));
    let in_sessions = sessions.iter().find(|s| s.thread_id == session_id);
    let title = match in_sessions {
        Some(summary) => resolve_session_title(sessions, summary),
        None => store
            .sync
            .session
            .as_ref()?
            .summary
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())?
            .to_owned(),
    };

    let ws_label = ws_root.and_then(|root| {
        store
            .workspaces()
            .iter()
            .find(|w| workspace_key(&w.root) == workspace_key(root))
            .map(workspace_name)
    });
    Some((title, ws_label))
}
