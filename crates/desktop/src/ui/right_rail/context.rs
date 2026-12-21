//! Right rail floating status panel (G5 porcelain surface).
//!
//! Mirrors `RightRail.tsx`, `RunPanel.tsx`, `ContextPanel.tsx`, `ChangesBlock.tsx`,
//! `TodoProgressPanel.tsx`, `TodoList.tsx`, `BackgroundTasks.tsx`, and `background-tasks.css`.

use protocol::{ChangedFile, ChangedFileStatus, ContextGroup, ContextModule, SessionOperation, SessionPhase};
use rune::{Cursor, El, ScrollSpec, col, el, row};

use crate::icons::file_type_icon_with_deleted;
use crate::state::copy::{CONTEXT_GROUP_ORDER, context_group_label, format_token_count};
use crate::state::execution::SessionView;
use crate::state::sync::{ContextUsageStats, ContextUsageTone, context_usage_stats};
use crate::state::workspace::{FileTab, split_path_name_dir};
use crate::state::{AppStore, origin_session, pending_key};
use crate::theme::{RADIUS_PILL, ThemeTokens, hex};

use super::{
    RAIL_INNER_W, RightRailAction, RightRailUi, accent_grad, capsule_button, chevron_glyph,
    disclosure_toggle, format_approx_tokens, format_compact_diff, hover_tint, lbl, metric_cell, trough_color,
};

pub(super) fn run_section<S: 'static>(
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
            t_act(s, RightRailAction::ToggleContextBreakdown);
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
            super::CapsuleButtonState {
                confirm: btn_cfm,
                error: btn_err,
                disabled: btn_disabled,
                done: ui.compact_done,
                busy: compacting,
            },
            ui.time_sec,
            move |s| {
                if compact_err || confirming {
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
                .animated_width(fill_w, crate::ui::motion::bar_anim())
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
            .animated_height_auto(ui.context_open, crate::ui::motion::smooth_anim())
            .child(context_drawer(
                store.active_context_modules(),
                ui.active_context_group,
                ui.context_error.as_deref(),
                tokens,
                on_action,
            )),
    )
}

pub(super) fn context_drawer<S: 'static>(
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
                .animated_height_auto(open, crate::ui::motion::disclosure_anim())
                .child(inner),
        );
    }
    out
}

pub(super) fn changes_section<S: 'static>(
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
            super::CapsuleButtonState::default(),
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
                .help(format!("{} · {}", crate::ui::file_panel::changed_status_label(f.status), f.path))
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
                item = item.child(lbl(
                    crate::ui::file_panel::changed_status_label(f.status),
                    10.5,
                    400.0,
                    12.0,
                    c,
                ));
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
            .animated_height_auto(open, crate::ui::motion::smooth_anim())
            .child(list),
    )
}
