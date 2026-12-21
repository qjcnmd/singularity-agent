//! Right rail floating status panel (G5 porcelain surface).
//!
//! Mirrors `RightRail.tsx`, `RunPanel.tsx`, `ContextPanel.tsx`, `ChangesBlock.tsx`,
//! `TodoProgressPanel.tsx`, `TodoList.tsx`, `BackgroundTasks.tsx`, and `background-tasks.css`.

use protocol::VisibleBackgroundTask;
use rune::{Color, Cursor, El, ScrollSpec, Shadow, TextStyle, col, el, row, text};

use crate::icons::{stop_square_icon, todo_check_icon};
use crate::state::timeline::plain_command_output;
use crate::state::todos::{TodoItem, TodoStatus, todo_progress};
use crate::state::{AppStore, origin_control, pending_key};
use crate::theme::{RADIUS_PILL, ThemeTokens, color_mix_srgb};

use super::{
    FLOW_CYCLE_SEC, GLINT_CYCLE_SEC, RAIL_INNER_W, RightRailAction, RightRailUi, SHEEN_CYCLE_SEC,
    accent_grad, chevron_glyph, hline, hover_tint, lbl, trough_color,
};

pub(super) fn todo_section<S: 'static>(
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
            .child(crate::ui::motion::apply_slide_x_enter(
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
        .animated_width(fill_w, crate::ui::motion::bar_anim())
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
            el().size(10.5, 10.5).shape(crate::ui::motion::draw_check_shape(
                1.0,
                10.5,
                1.8,
                tokens.panel_sage,
            ))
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
            .animated_height_auto(ui.todo_open || !all_done, crate::ui::motion::todo_fold_anim())
            .child(list),
    )
}

pub(super) fn background_tasks_section<S: 'static>(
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
                            act_t(s, RightRailAction::ToggleBackgroundTask(tid_t.clone()));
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
                .animated_height_auto(expanded, crate::ui::motion::disclosure_anim())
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
                                        );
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
