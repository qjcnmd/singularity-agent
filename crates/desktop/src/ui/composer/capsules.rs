//! Native Rune port of Singularity's bottom composer (`Composer.tsx`, `ContextCapsules.tsx`,
//! `composer.css`, `annotations.css`, `images.css`).

use std::collections::BTreeSet;

use protocol::{ContextGroup, ContextModule};
use rune::{Color, Cursor, El, ScrollSpec, col, el, row};

use crate::icons;
use crate::state::AppStore;
use crate::state::copy::{CONTEXT_GROUP_ORDER, context_group_label, workspace_name};
use crate::state::workspace::workspace_key;
use crate::theme::{ThemeTokens, apply_shadows, color_mix_srgb};

use crate::ui::primitives::lbl;

use super::{CapsulePopover, ComposerAction, ComposerUi, chevron};

pub(super) fn capsule_pill(key: &str, open: bool, label: &str, tokens: &ThemeTokens) -> El {
    let bg = if open {
        tokens.soft_fill_hover
    } else {
        Color::TRANSPARENT
    };
    row()
        .key(key)
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(7.0)
        .fill(bg)
        .hover_fill(tokens.soft_fill)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .center_y()
}

pub(super) fn popover_row(key: &str, label: &str, locked: bool, tokens: &ThemeTokens) -> El {
    row()
        .key(key)
        .w_full()
        .h(26.0)
        .px(7.0)
        .gap(6.0)
        .radius(7.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(if locked {
            Color::TRANSPARENT
        } else {
            tokens.surface_hover
        })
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
    let project = capsule_pill("composer-capsule-project", proj_open, "选择项目", tokens)
        .on_layout(move |s: &mut S, rect| {
            lay_ws(s, ComposerAction::CapsuleLayout { capsule: CapsulePopover::Project, rect });
        })
        .on_press(move |s: &mut S| pick_ws(s, ComposerAction::ToggleCapsulePopover(CapsulePopover::Project)))
        .child(icons::folder(12.5, tokens.ink.alpha(0.7), 1.85))
        .child(lbl(&proj_name, 11.5, 400.0, 16.0, tokens.ink).truncate().max_w(150.0))
        .child(chevron(proj_open, 11.0, tokens.ink_soft));

    let disabled: BTreeSet<&str> = store.prefs.disabled_modules.iter().map(String::as_str).collect();
    let mods = store.active_context_modules();
    let ctx_error = store
        .active_workspace()
        .and_then(|ws| store.context_preview_errors.get(&workspace_key(ws)))
        .map(String::as_str);
    let groups: Vec<(ContextGroup, Vec<&ContextModule>)> = CONTEXT_GROUP_ORDER
        .into_iter()
        .map(|g| (g, mods.iter().filter(|m| m.group == g).collect::<Vec<_>>()))
        .filter(|(_, m)| !m.is_empty())
        .collect();

    let mut bar = row()
        .key("composer-context-capsules")
        .w_full()
        .px(10.0)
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
        if g == ContextGroup::Skills && members.len() == 1 && !members[0].locked {
            let (m, on, tg) = (members[0], !disabled.contains(members[0].id.as_str()), on_action.clone());
            let id = m.id.clone();
            let pill = capsule_pill("composer-capsule-skills", false, title, tokens)
                .role("switch")
                .checked(on)
                .gap(5.0)
                .on_press(move |s: &mut S| {
                    tg(s, ComposerAction::ToggleContextModule { module_id: id.clone(), enabled: !on });
                })
                .child(el().size(6.0, 6.0).radius(3.0).fill(if on {
                    tokens.accent
                } else {
                    tokens.ink_faint.alpha(0.35)
                }))
                .child({
                    let fg = if on {
                        tokens.ink_soft
                    } else {
                        tokens.ink_faint.alpha(0.55)
                    };
                    let t = lbl(title, 11.5, 400.0, 16.0, fg);
                    if on { t } else { t.strike(0, title.len(), Some(fg)) }
                });
            bar = bar.child(pill);
            continue;
        }
        let enabled = members.iter().filter(|m| m.locked || !disabled.contains(m.id.as_str())).count();
        let (open, tg, lay_g, cnt) = (
            ui.open_capsule == Some(CapsulePopover::Group(g)),
            on_action.clone(),
            on_action.clone(),
            format!("{enabled}/{}", members.len()),
        );
        let pill =
            capsule_pill(&format!("composer-capsule-{title}"), open, &format!("{title} {cnt}"), tokens)
                .on_layout(move |s: &mut S, rect| {
                    lay_g(s, ComposerAction::CapsuleLayout { capsule: CapsulePopover::Group(g), rect });
                })
                .on_press(move |s: &mut S| {
                    tg(s, ComposerAction::ToggleCapsulePopover(CapsulePopover::Group(g)));
                })
                .child(lbl(title, 11.5, 400.0, 16.0, if open { tokens.ink } else { tokens.ink_soft }))
                .child(lbl(
                    &cnt,
                    11.0,
                    400.0,
                    14.0,
                    if enabled < members.len() {
                        tokens.accent_ink
                    } else {
                        tokens.ink_faint
                    },
                ))
                .child(chevron(open, 10.0, tokens.ink_soft));
        bar = bar.child(pill);
    }
    bar
}

/// Root-level floating popover for the active context capsule (anchored via `on_layout` in `ui/mod.rs`).
pub fn capsule_popover_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> Option<(CapsulePopover, El)> {
    let kind = ui.capsule_visible_kind?;
    if !ui.is_capsule_visible() {
        return None;
    }
    let mut rows = Vec::new();
    match kind {
        CapsulePopover::Project => {
            for ws in store.workspaces() {
                let (key, name) = (workspace_key(&ws.root), workspace_name(ws));
                let active = store.active_workspace().is_some_and(|r| workspace_key(r) == key);
                let (pick, close) = (on_action.clone(), on_action.clone());
                let mut item = popover_row(&format!("capsule-ws-{key}"), &name, false, tokens)
                    .role("button")
                    .on_press(move |s: &mut S| {
                        close(s, ComposerAction::CloseCapsulePopover);
                        pick(s, ComposerAction::SelectWorkspace(key.clone()));
                    })
                    .child(icons::folder(12.5, tokens.ink_soft.alpha(0.75), 1.85))
                    .child(lbl(&name, 12.0, 400.0, 16.0, tokens.ink).truncate().grow(1.0).min_w(0.0));
                if active {
                    item = item.child(icons::check(13.5, tokens.accent, 2.4));
                }
                rows.push(item);
            }
            let (add, close) = (on_action.clone(), on_action.clone());
            rows.push(
                popover_row("capsule-ws-add", "添加项目", false, tokens)
                    .role("button")
                    .on_press(move |s: &mut S| {
                        close(s, ComposerAction::CloseCapsulePopover);
                        add(s, ComposerAction::AddWorkspace);
                    })
                    .child(icons::plus(12.5, tokens.ink_soft, 1.85))
                    .child(lbl("添加项目", 12.0, 400.0, 16.0, tokens.ink)),
            );
        }
        CapsulePopover::Group(g) => {
            let disabled: BTreeSet<&str> = store.prefs.disabled_modules.iter().map(String::as_str).collect();
            for m in store.active_context_modules().iter().filter(|m| m.group == g) {
                let (on, locked, id, tg) = (
                    m.locked || !disabled.contains(m.id.as_str()),
                    m.locked,
                    m.id.clone(),
                    on_action.clone(),
                );
                let bg = if locked {
                    color_mix_srgb(tokens.ink, Color::TRANSPARENT, 0.13)
                } else if on {
                    tokens.accent
                } else {
                    Color::TRANSPARENT
                };
                let ic_col = if locked {
                    tokens.ink_soft.alpha(0.75)
                } else {
                    tokens.ink_on_accent
                };
                let (fill_scale, check_progress) = if locked {
                    (1.0, 1.0)
                } else {
                    ui.checkbox_anim(&m.id, on)
                };
                let cb = el()
                    .size(13.0, 13.0)
                    .radius(4.0)
                    .border(if on || locked { 0.0 } else { 1.2 }, tokens.line_strong)
                    .center()
                    .child(el().absolute(0.0, 0.0).size(13.0, 13.0).radius(4.0).fill(bg).scale(fill_scale))
                    .children((check_progress > 0.01).then(|| {
                        el().size(9.5, 9.5).shape(crate::ui::motion::draw_check_shape(
                            check_progress,
                            9.5,
                            1.8,
                            ic_col,
                        ))
                    }));
                let color = if locked {
                    tokens.ink_soft
                } else if on {
                    tokens.ink
                } else {
                    tokens.ink_faint
                };
                let item = popover_row(&format!("capsule-mod-{}", m.id), &m.label, locked, tokens)
                    .role("switch")
                    .checked(on)
                    .on_press(move |s: &mut S| {
                        if !locked {
                            tg(
                                s,
                                ComposerAction::ToggleContextModule { module_id: id.clone(), enabled: !on },
                            );
                        }
                    })
                    .child(cb)
                    .child(lbl(&m.label, 12.0, 400.0, 16.0, color).truncate().grow(1.0).min_w(0.0));
                rows.push(item);
            }
            if rows.is_empty() {
                return None;
            }
        }
    }
    let lay_pop = on_action;
    let shell = col()
        .key("composer-capsule-popover")
        .min_w(96.0)
        .max_w(210.0)
        .max_h(224.0)
        .padding(4.0)
        .gap(1.0)
        .radius(12.0)
        .continuous_corners()
        .fill(tokens.raised)
        .on_layout(move |s: &mut S, r| {
            lay_pop(s, ComposerAction::CapsulePopoverSize([r[2], r[3]]));
        })
        .scroll(ScrollSpec { stick_bottom: false })
        .children(rows);
    Some((kind, apply_shadows(shell, &tokens.shadows.floating)))
}
