use std::collections::BTreeSet;

use protocol::{ContextGroup, ContextModule};
use rune::{Color, Cursor, El, ScrollSpec, col, el, row};

use crate::icons;
use crate::state::AppStore;
use crate::state::copy::{CONTEXT_GROUP_ORDER, context_group_label, workspace_name};
use crate::state::workspace::workspace_key;
use crate::theme::{ThemeTokens, apply_shadows};

use crate::ui::primitives::lbl;

use super::{CapsulePopover, ComposerAction, ComposerUi, chevron};

pub fn capsule_visible(store: &AppStore, kind: CapsulePopover) -> bool {
    match kind {
        CapsulePopover::Project => true,
        CapsulePopover::Group(group) => group_capsule_visible(store, group),
    }
}

fn group_capsule_visible(store: &AppStore, group: ContextGroup) -> bool {
    let Some(ws) = store.active_workspace() else {
        return false;
    };
    if !store.workspaces().iter().any(|w| workspace_key(&w.root) == workspace_key(ws)) {
        return false;
    }
    group == ContextGroup::Mcp || store.active_context_modules().iter().any(|m| m.group == group)
}

fn capsule_pill(key: &str, label: &str) -> El {
    row()
        .key(key)
        .h(24.0)
        .mx(7.0)
        .gap(4.0)
        .fill(Color::TRANSPARENT)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .center_y()
}

fn popover_row(key: &str, label: &str, locked: bool) -> El {
    row()
        .key(key)
        .w_full()
        .h(25.0)
        .shrink_by(0.0)
        .px(2.0)
        .gap(3.0)
        .radius(7.0)
        .fill(Color::TRANSPARENT)
        .cursor(if locked { Cursor::Default } else { Cursor::Pointer })
        .focusable(!locked)
        .label(label)
        .center_y()
}

pub(super) fn context_capsules_bar<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let sel_ws = store
        .active_workspace()
        .and_then(|r| store.workspaces().iter().find(|w| workspace_key(&w.root) == workspace_key(r)));
    let proj_name = sel_ws.map_or_else(|| "选择项目".to_owned(), workspace_name);
    let proj_open = ui.open_capsule == Some(CapsulePopover::Project);
    let pick_ws = on_action.clone();
    let lay_ws = on_action.clone();
    let hover_ws = on_action.clone();
    let project = capsule_pill("composer-capsule-project", "选择项目")
        .on_hover_change(move |s: &mut S, over, _| {
            hover_ws(s, ComposerAction::HoverCapsule(CapsulePopover::Project, over));
        })
        .on_layout(move |s: &mut S, rect| {
            lay_ws(s, ComposerAction::CapsuleLayout { capsule: CapsulePopover::Project, rect });
        })
        .on_press(move |s: &mut S| pick_ws(s, ComposerAction::ToggleCapsulePopover(CapsulePopover::Project)))
        .child(icons::folder(12.5, tokens.ink.alpha(0.7), 1.85))
        .child(
            lbl(
                &proj_name,
                11.5,
                400.0,
                16.0,
                if proj_open || ui.hovered_capsule == Some(CapsulePopover::Project) {
                    tokens.ink
                } else {
                    tokens.ink_soft
                },
            )
            .truncate()
            .max_w(150.0),
        )
        .child(chevron(proj_open, 11.0, tokens.ink_soft));

    let disabled: BTreeSet<&str> = store.backend.prefs.disabled_modules.iter().map(String::as_str).collect();
    let mods = store.active_context_modules();
    let ctx_error = store
        .active_workspace()
        .and_then(|ws| store.pending.context_preview_errors.get(&workspace_key(ws)))
        .map(String::as_str);
    let groups: Vec<(ContextGroup, Vec<&ContextModule>)> = CONTEXT_GROUP_ORDER
        .into_iter()
        .filter(|&g| group_capsule_visible(store, g))
        .map(|g| (g, mods.iter().filter(|m| m.group == g).collect::<Vec<_>>()))
        .collect();

    let mut bar = row()
        .key("composer-context-capsules")
        .w_full()
        .px(7.0)
        .mb(8.0)
        .gap(5.0)
        .flex_wrap()
        .center_y()
        .child(project);
    if let Some(err) = ctx_error {
        let retry_ctx = on_action.clone();
        bar = bar
            .child(el().size(3.0, 3.0).mx(2.0).radius(1.5).fill(tokens.line_strong))
            .child(lbl("上下文读取失败", 11.5, 400.0, 16.0, tokens.danger_ink).help(err))
            .child(
                el().role("button")
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut S| retry_ctx(s, ComposerAction::RetryContextPreview))
                    .child(lbl("重试", 11.5, 500.0, 16.0, tokens.accent_ink)),
            );
    } else if !groups.is_empty() {
        bar = bar.child(el().size(3.0, 3.0).mx(2.0).radius(1.5).fill(tokens.line_strong));
    }
    for (g, members) in groups {
        let title = context_group_label(g);
        let hover_action = on_action.clone();
        let kind = CapsulePopover::Group(g);
        let hover = move |s: &mut S, over: bool, _: &mut rune::Tx| {
            hover_action(s, ComposerAction::HoverCapsule(kind, over));
        };
        let highlighted = ui.hovered_capsule == Some(kind) || ui.open_capsule == Some(kind);
        let ink = if highlighted { tokens.ink } else { tokens.ink_faint };
        let enabled = members.iter().filter(|m| m.locked || !disabled.contains(m.id.as_str())).count();
        let open = ui.open_capsule == Some(kind);
        let layout = on_action.clone();
        let press = on_action.clone();
        let cnt = format!("{enabled}/{}", members.len());
        let pill = capsule_pill(&format!("composer-capsule-{title}"), title)
            .on_hover_change(hover)
            .on_layout(move |s: &mut S, rect| {
                layout(s, ComposerAction::CapsuleLayout { capsule: kind, rect });
            })
            .on_press(move |s: &mut S| press(s, ComposerAction::ToggleCapsulePopover(kind)));
        if g == ContextGroup::Skills {
            let on = enabled > 0;
            bar = bar.child(
                pill.role("switch")
                    .checked(on)
                    .gap(5.0)
                    .child(lbl(title, 12.5, 400.0, 17.0, ink))
                    .child(switch(on, tokens)),
            );
            continue;
        }
        let title_label = lbl(title, 12.5, 400.0, 17.0, ink);
        if members.is_empty() {
            bar = bar.child(pill.child(title_label).help("配置 MCP 服务").child(icons::plus(14.0, ink, 1.8)));
            continue;
        }
        let count_color = if enabled < members.len() {
            tokens.accent_ink
        } else {
            ink
        };
        let digits = members.len().to_string().len() as f32;
        let number = |value: String| {
            rune::text(value)
                .font(rune::TextStyle::new(12.0, 400.0).lh(17.0).features("'tnum' 1"))
                .color(count_color)
        };
        let count = row()
            .center_y()
            .child(row().w(7.5 * digits).justify_end().child(number(enabled.to_string())))
            .child(number(format!("/{}", members.len())));
        let pill = pill
            .gap(3.0)
            .label(format!("{title} {cnt}"))
            .child(title_label)
            .child(count)
            .child(chevron(open, 10.0, ink));
        bar = bar.child(pill);
    }
    bar
}

fn switch(on: bool, tokens: &ThemeTokens) -> El {
    let track = row().w(23.0).h(13.0).px(2.0).center_y().radius(6.5).fill(if on {
        tokens.accent
    } else {
        tokens.line_strong
    });
    let track = if on { track.justify_end() } else { track };
    track.child(
        el().size(9.0, 9.0)
            .radius(4.5)
            .fill(if on { tokens.ink_on_accent } else { tokens.canvas }),
    )
}

pub fn capsule_popover_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> Option<(CapsulePopover, f32, El)> {
    let kind = ui.capsule_visible_kind?;
    if !ui.is_capsule_visible() {
        return None;
    }
    let mut rows = Vec::new();
    let action_row = |key: &str, name: &str| {
        let dispatch = on_action.clone();
        let id = key.to_owned();
        let hovered = ui.hovered_module.as_deref() == Some(key);
        let color = if hovered { tokens.ink } else { tokens.ink_soft };
        let item = popover_row(key, name, false).on_hover_change(move |s: &mut S, over, _| {
            dispatch(s, ComposerAction::HoverModule(id.clone(), over));
        });
        (item, color)
    };
    match kind {
        CapsulePopover::Project => {
            for ws in store.workspaces() {
                let (key, name) = (workspace_key(&ws.root), workspace_name(ws));
                let active = store.active_workspace().is_some_and(|r| workspace_key(r) == key);
                let (pick, close) = (on_action.clone(), on_action.clone());
                let (item, ink) = action_row(&format!("capsule-ws-{key}"), &name);
                let mut item = item
                    .px(3.0)
                    .gap(4.0)
                    .role("button")
                    .on_press(move |s: &mut S| {
                        close(s, ComposerAction::CloseCapsulePopover);
                        pick(s, ComposerAction::SelectWorkspace(key.clone()));
                    })
                    .child(icons::folder(12.5, tokens.ink_soft.alpha(0.75), 1.85))
                    .child(
                        lbl(&name, 12.0, 400.0, 16.0, ink)
                            .truncate()
                            .help_when_truncated(&name)
                            .grow(1.0)
                            .min_w(0.0),
                    );
                if active {
                    item = item.child(icons::check(13.5, tokens.accent, 2.4));
                }
                rows.push(item);
            }
            let (add, close) = (on_action.clone(), on_action.clone());
            let (item, ink) = action_row("capsule-ws-add", "添加项目");
            rows.push(
                item.px(3.0)
                    .gap(4.0)
                    .role("button")
                    .on_press(move |s: &mut S| {
                        close(s, ComposerAction::CloseCapsulePopover);
                        add(s, ComposerAction::AddWorkspace);
                    })
                    .child(icons::plus(12.5, tokens.ink_soft, 1.85))
                    .child(lbl("添加项目", 12.0, 400.0, 16.0, ink)),
            );
        }
        CapsulePopover::Group(g) => {
            let disabled: BTreeSet<&str> =
                store.backend.prefs.disabled_modules.iter().map(String::as_str).collect();
            for m in store.active_context_modules().iter().filter(|m| m.group == g) {
                let (on, locked, id, tg) = (
                    m.locked || !disabled.contains(m.id.as_str()),
                    m.locked,
                    m.id.clone(),
                    on_action.clone(),
                );
                let hovered = ui.hovered_module.as_deref() == Some(m.id.as_str());
                let color = if locked {
                    tokens.ink_soft
                } else if hovered {
                    tokens.ink
                } else if on {
                    tokens.ink_soft
                } else {
                    tokens.ink_faint
                };
                let hover_module = on_action.clone();
                let module = m.id.clone();
                let item = popover_row(&format!("capsule-mod-{}", m.id), &m.label, locked)
                    .on_hover_change(move |s: &mut S, over, _| {
                        hover_module(s, ComposerAction::HoverModule(module.clone(), over));
                    })
                    .role("switch")
                    .checked(on)
                    .on_press(move |s: &mut S| {
                        if !locked {
                            tg(
                                s,
                                ComposerAction::ToggleContextModule { module_id: id.clone(), enabled: !on },
                            );
                        }
                    });
                let toggle = switch(on, tokens).shrink_by(0.0);
                let item = item
                    .child(
                        lbl(&m.label, 12.0, 400.0, 17.0, color)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .help_when_truncated(&m.label),
                    )
                    .child(if locked {
                        toggle.fill(tokens.ink_faint)
                    } else {
                        toggle
                    });
                rows.push(item);
            }
            if g == ContextGroup::Mcp {
                let manage = on_action.clone();
                rows.push(el().h(1.0).my(3.0).w_full().fill(tokens.line));
                let (item, ink) = action_row("manage-mcp", "管理 MCP");
                rows.push(
                    item.role("button")
                        .px(2.0)
                        .child(lbl("管理 MCP", 10.5, 400.0, 15.0, ink).grow(1.0))
                        .child(icons::plus(11.5, ink, 1.7))
                        .on_press(move |s: &mut S| manage(s, ComposerAction::ManageMcp)),
                );
            }
            if rows.is_empty() {
                return None;
            }
        }
    }
    let rect = ui.capsule_rect(kind)?;

    let full_height = if kind == CapsulePopover::Group(ContextGroup::Mcp) {
        5.0 + 26.0 * (rows.len() - 1) as f32 + 8.0
    } else {
        5.0 + 26.0 * rows.len() as f32
    };
    let limit = if kind == CapsulePopover::Group(ContextGroup::Mcp) {
        154.0
    } else {
        135.0
    };
    let height = full_height.min((rect[1] - 48.0).clamp(60.0, limit));
    let span = match kind {
        CapsulePopover::Project => 210.0,
        CapsulePopover::Group(ContextGroup::Mcp) => 91.0,
        CapsulePopover::Group(_) => 96.0,
    };
    let shell = if kind == CapsulePopover::Project {
        col().min_w(96.0).max_w(span)
    } else {
        col().w(span)
    };
    let shell = shell
        .key(format!("composer-capsule-popover-{kind:?}"))
        .h(height)
        .shrink_by(0.0)
        .padding(3.0)
        .gap(1.0)
        .radius(11.0)
        .continuous_corners()
        .fill(tokens.raised)
        .scroll(ScrollSpec { stick_bottom: false })
        .children(rows);
    Some((kind, span, apply_shadows(shell, &tokens.shadows.floating)))
}
