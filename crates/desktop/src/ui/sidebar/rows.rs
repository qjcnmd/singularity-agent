//! Native Rune port of Singularity's left sidebar (`Sidebar.tsx`, `Menu.tsx`, `shell.css`).

use std::time::{SystemTime, UNIX_EPOCH};

use protocol::{SessionPhase, ThreadSummary, Workspace};
use rune::{Color, Cursor, El, ScrollSpec, col, el, row};

use crate::icons;
use crate::state::AppStore;
use crate::state::copy::{NEW_TASK_TITLE, workspace_name};
use crate::state::sync::{LiveSessionState, session_state_badge};
use crate::state::workspace::{session_titles, workspace_key};
use crate::theme::{RADIUS_LG, RADIUS_MD, ThemeTokens, apply_shadows};

use super::{SidebarAction, SidebarUi, VISIBLE_SESSION_LIMIT, icon_btn, lbl, nav_row, smooth_anim};

pub(super) fn workspace_section<S: 'static>(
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
                        more_act(s, SidebarAction::ToggleShowAllSessions(toggle_root.clone()));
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

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(super) fn workspace_row<S: 'static>(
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
            ha(s, SidebarAction::HoverWorkspace(over.then(|| re.clone())));
        })
        .child(main)
        .child(new_btn)
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(super) fn session_row<S: 'static>(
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
            ha(s, SidebarAction::HoverSession(over.then(|| sh.clone())));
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

pub(super) fn sidebar_footer<S: 'static>(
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
        on_action(s, SidebarAction::ToggleTheme);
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

pub(super) fn menu_item<S: 'static>(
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

pub(crate) fn current_epoch_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub(super) fn relative_time(iso: &str, now_secs: i64) -> String {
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

pub(super) fn parse_iso8601_utc(s: &str) -> Option<i64> {
    if let Ok(dt) = time::OffsetDateTime::parse(s.trim(), &time::format_description::well_known::Rfc3339) {
        return Some(dt.unix_timestamp());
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

pub(super) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let (m, d) = (u64::from(month), u64::from(day));
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + (yoe * 365 + yoe / 4 - yoe / 100 + doy) as i64 - 719_468
}

pub(super) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (yoe as i64 + era * 400 + i64::from(m <= 2), m, d)
}
