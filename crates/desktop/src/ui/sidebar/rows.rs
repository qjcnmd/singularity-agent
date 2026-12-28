use std::time::{SystemTime, UNIX_EPOCH};

use protocol::{SessionOperation, SessionPhase, ThreadSummary, TurnStatus, Workspace};
use rune::{Color, Cursor, El, ScrollSpec, col, el, row};

use crate::icons;
use crate::state::AppStore;
use crate::state::copy::workspace_name;
use crate::state::sync::LiveSessionState;
use crate::state::workspace::workspace_key;
use crate::theme::{RADIUS_MD, ThemeTokens};
use crate::ui::primitives::lbl;

use super::{SidebarAction, SidebarUi, VISIBLE_SESSION_LIMIT, icon_btn, nav_row, smooth_anim};

fn rename_row<S: 'static>(
    edit: &super::SessionRename,
    tokens: &ThemeTokens,
    on_ui: impl Fn(&mut S) -> &mut SidebarUi + Copy + 'static,
    action: impl Fn(&mut S, SidebarAction) + Clone + 'static,
) -> El {
    let blur = action.clone();
    let input = rune::text_input(&edit.input, rune::TextStyle::new(13.0, 400.0).lh(18.0))
        .key("rename-session-input")
        .label("重命名")
        .w_full()
        .min_w(0.0)
        .h(18.0)
        .single_line()
        .color(tokens.ink)
        .on_edit_opt(move |s: &mut S| on_ui(s).rename.as_mut().map(|r| &mut r.input))
        .on_focus_change(move |s: &mut S, focused, _| {
            if !focused {
                blur(s, SidebarAction::SubmitRename);
            }
        })
        .on_input_key(move |s: &mut S, ev, _| {
            if on_ui(s).rename.as_ref().is_some_and(|r| r.input.preedit().is_some()) {
                return false;
            }
            match ev.key {
                rune::Key::Enter => action(s, SidebarAction::SubmitRename),
                rune::Key::Escape => action(s, SidebarAction::CancelRename),
                _ => return false,
            }
            true
        });
    row()
        .w_full()
        .h(32.0)
        .pl(34.0)
        .pr(10.0)
        .radius(RADIUS_MD)
        .fill(tokens.soft_fill)
        .center_y()
        .child(input)
}

pub(super) fn workspace_section<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SidebarUi,
    now_secs: i64,
    on_ui: impl Fn(&mut S) -> &mut SidebarUi + Copy + 'static,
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
        .child(lbl("项目", 12.0, 500.0, 16.0, tokens.ink_faint))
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
        let expanded = !store.backend.prefs.sidebar_view.collapsed.iter().any(|k| k == &root);
        let ws_selected = store.backend.prefs.selected_workspace_root.as_deref() == Some(root.as_str())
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
            let untitled = |s: &ThreadSummary| s.title.as_deref().is_none_or(|t| t.trim().is_empty());
            let mut untitled_order = Vec::new();
            if visible.iter().any(untitled) {
                untitled_order.extend(
                    sessions
                        .iter()
                        .filter(|s| untitled(s))
                        .map(|s| (s.created_at.as_str(), s.thread_id.as_str())),
                );
                untitled_order.sort_unstable();
            }
            let untitled_total = untitled_order.len();
            let mut sc = col().w_full().py(2.0).gap(2.0);
            for session in visible {
                if let Some(edit) = ui.rename.as_ref().filter(|r| r.session_id == session.thread_id) {
                    sc = sc.child(rename_row(edit, tokens, on_ui, on_action.clone()));
                    continue;
                }
                let title = if let Some(trimmed) =
                    session.title.as_deref().map(str::trim).filter(|t| !t.is_empty())
                {
                    std::borrow::Cow::Borrowed(trimmed)
                } else if untitled_total > 1 {
                    let key = (session.created_at.as_str(), session.thread_id.as_str());
                    let rank = untitled_order.partition_point(|entry| *entry < key);
                    std::borrow::Cow::Owned(format!("{} {}", super::NEW_TASK_TITLE, rank + 1))
                } else {
                    std::borrow::Cow::Borrowed(super::NEW_TASK_TITLE)
                };
                let sel = store.active_session_id() == Some(session.thread_id.as_str());
                let (live, unread) = (
                    store.backend.sync.live_sessions.get(&session.thread_id),
                    store.ui.unread_sessions.contains(&session.thread_id),
                );
                sc = sc.child(session_row(
                    session,
                    &title,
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
                    .ml(25.0)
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
                let pill = el()
                    .key(format!("sidebar-session-slider-{ws_idx}"))
                    .absolute(0.0, ui.session_slider.current_y())
                    .w_full()
                    .h(32.0)
                    .radius(RADIUS_MD)
                    .fill(tokens.soft_fill_hover);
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
        icons::folder_open(15.0, fc, 1.65)
    } else {
        icons::folder(15.0, fc, 1.65)
    };
    let (rt, ta, rm, ma) = (root.to_owned(), on_action.clone(), root.to_owned(), on_action.clone());
    let main = row()
        .key(format!("sidebar-ws-{ws_idx}"))
        .grow(1.0)
        .min_w(0.0)
        .h(32.0)
        .pl(10.0)
        .pr(4.0)
        .gap(9.0)
        .radius(RADIUS_MD)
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
        .child(lbl(&name, 13.0, 550.0, 20.0, tokens.ink).truncate().grow(1.0).min_w(0.0));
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
        .radius(RADIUS_MD)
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
    let is_running = live.is_some_and(|session| session.phase != SessionPhase::Idle);
    let dot_color = if is_running {
        Some(tokens.accent)
    } else if selected || !unread {
        None
    } else if live.and_then(|l| l.failure.as_ref()).is_some_and(|f| f.source == SessionOperation::Turn)
        || matches!(session.status, Some(TurnStatus::Failed | TurnStatus::Interrupted))
    {
        Some(tokens.danger)
    } else if session.status == Some(TurnStatus::Completed) {
        Some(tokens.positive)
    } else {
        None
    };
    let hovered = ui.hovered_session.as_deref() == Some(session.thread_id.as_str());
    let has_status_time = session.status.is_some();
    let show_rel = hovered || selected;
    let rel = if has_status_time && show_rel {
        relative_time(&session.updated_at, now_secs)
    } else {
        String::new()
    };
    let (sp, pa) = (session.thread_id.clone(), on_action.clone());
    let (sm, tm, ma) = (session.thread_id.clone(), title.to_owned(), on_action.clone());
    let (sh, ha) = (session.thread_id.clone(), on_action);
    let bg = if selected && !slider_active {
        tokens.soft_fill_hover
    } else {
        Color::TRANSPARENT
    };
    let hover = if selected { bg } else { tokens.soft_fill };
    let mut item = row()
        .key(format!("sidebar-session-{}", session.thread_id))
        .w_full()
        .h(32.0)
        .pl(34.0)
        .pr(10.0)
        .gap(6.0)
        .radius(RADIUS_MD)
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
            item.child(el().absolute(14.0, 13.0).size(6.0, 6.0).radius(3.0).fill(color).opacity(dot_opacity));
    }
    if !rel.is_empty() {
        item =
            item.child(lbl(&rel, 11.0, 400.0, 14.0, tokens.ink_faint).shrink_by(0.0).opacity(if show_rel {
                0.85
            } else {
                0.0
            }));
    }
    item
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
    let ic = icons::current_theme(tokens.dark, 15.0, tokens.ink_soft);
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
    } else if let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(then_secs) {
        format!("{}月{}日", u8::from(dt.month()), dt.day())
    } else {
        String::new()
    }
}

pub(super) fn parse_iso8601_utc(s: &str) -> Option<i64> {
    if let Ok(dt) = time::OffsetDateTime::parse(s.trim(), &time::format_description::well_known::Rfc3339) {
        return Some(dt.unix_timestamp());
    }
    let (date_part, rest) = s.trim().split_once('T')?;
    let mut di = date_part.split('-');
    let (y, m, d): (i32, u8, u8) =
        (di.next()?.parse().ok()?, di.next()?.parse().ok()?, di.next()?.parse().ok()?);
    let date = time::Date::from_calendar_date(y, time::Month::try_from(m).ok()?, d).ok()?;
    let tcore = rest.trim_end_matches('Z').split(['+', '-']).next().unwrap_or("");
    let mut ti = tcore.split('.').next().unwrap_or(tcore).split(':');
    let (h, min, sec): (u8, u8, u8) =
        (ti.next()?.parse().ok()?, ti.next()?.parse().ok()?, ti.next().unwrap_or("0").parse().ok()?);
    let t = time::Time::from_hms(h, min, sec).ok()?;
    Some(date.with_time(t).assume_utc().unix_timestamp())
}
