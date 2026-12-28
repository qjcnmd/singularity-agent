use std::collections::BTreeMap;
use std::rc::Rc;

use rune::{Color, Cursor, El, Gradient, TextEdit, TextStyle, Tx, col, el, row, text};

use crate::icons;
use crate::state::activity::ActivityIconKind;
use crate::state::timeline::TurnFileEdit;
use crate::state::tool_catalog::ToolIconKind;
use crate::state::workspace::{normalize_path, split_path_name_dir, workspace_relative_path};
use crate::theme::{FONT_SIZE_BLOCK, RADIUS_PILL, RADIUS_SM, ThemeTokens};
use crate::ui::activity_icons::{ActivityIcon, render_activity_icon};
pub(super) use crate::ui::primitives::txt;
use crate::ui::primitives::{diff_counts_row, rotating_chevron};
use protocol::{TodoItem, TodoStatus};

pub(super) type StrCb<S> = Rc<dyn Fn(&mut S, String)>;
pub(super) type OptStrCb<S> = Rc<dyn Fn(&mut S, Option<String>)>;
pub(super) type TxCb<S> = Rc<dyn Fn(&mut S, &mut Tx)>;
pub(super) type EditLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut TextEdit>;
use super::question::QuestionCardEvent;

pub(super) type QuestionCb<S> = Rc<dyn Fn(&mut S, QuestionCardEvent)>;

pub(super) fn mono_txt(content: impl Into<String>, size: f32, lh: f32, color: Color) -> El {
    text(content.into()).font(TextStyle::new(size, 400.0).mono().lh(lh)).color(color)
}

pub(super) fn icon_btn<S: 'static>(
    key: String,
    size: f32,
    radius: f32,
    label: &'static str,
    keep_sel: bool,
    icon_el: El,
    on_press: TxCb<S>,
) -> El {
    let b = el()
        .key(key)
        .size(size, size)
        .radius(radius)
        .hover_fill(Color::srgba_u8(128, 128, 128, 28))
        .press_fill(Color::srgba_u8(128, 128, 128, 48))
        .press_scale(0.94)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .center()
        .on_press(move |s: &mut S, tx: &mut Tx| on_press(s, tx))
        .child(icon_el);
    if keep_sel { b.keeps_text_selection() } else { b }
}

pub(super) fn expand_chevron(expanded: bool, size: f32, color: Color) -> El {
    rotating_chevron(expanded, size, color, 1.75, crate::ui::motion::smooth_anim())
}

pub(super) fn ease_in_out_cos(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    0.5 - 0.5 * (u * std::f32::consts::PI).cos()
}

pub(super) fn typing_breathe_frame(time_sec: f32, delay_sec: f32) -> (f32, f32) {
    let phase = (time_sec - delay_sec).rem_euclid(1.25) / 1.25;
    if phase < 0.4 {
        let u = crate::ui::motion::ease_css_in_out(f64::from(phase / 0.4));
        (0.26 + 0.62 * u, 0.86 + 0.14 * u)
    } else if phase < 0.8 {
        let u = crate::ui::motion::ease_css_in_out(f64::from((phase - 0.4) / 0.4));
        (0.88 - 0.62 * u, 1.0 - 0.14 * u)
    } else {
        (0.26, 0.86)
    }
}

pub(super) const STEP_DECODE_MAX_DUR_SEC: f32 = 0.58;

pub(super) fn step_visual_colors(
    running: bool,
    failed: bool,
    hovered: bool,
    tokens: &ThemeTokens,
) -> (Color, Color, Color, Color) {
    if failed {
        return (tokens.danger_ink, tokens.danger_ink, tokens.step_gleam, tokens.step_faint);
    }
    if hovered {
        return (tokens.ink, tokens.ink, tokens.step_gleam, tokens.ink_soft);
    }
    if running {
        return (tokens.step_faint, tokens.step_faint, tokens.step_gleam, tokens.step_faint.alpha(0.84));
    }
    (tokens.step_faint, tokens.step_done, tokens.step_gleam, tokens.step_faint.alpha(0.76))
}

fn visual_units(s: &str, max_chars: usize) -> f32 {
    s.chars().take(max_chars).map(|ch| if ch.is_ascii() { 1.0_f32 } else { 1.75_f32 }).sum()
}

fn apply_subpixel_reveal(el: El, progress: f32, base: Color, gleam: Color, edge_span: f32) -> El {
    if progress <= 0.001 {
        return el.opacity(0.0);
    }
    if progress >= 0.999 {
        return el;
    }
    let front = progress * (1.0 + edge_span);
    let settled = (front - edge_span).clamp(0.0, 1.0);
    let peak = (front - edge_span * 0.35).clamp(settled, 1.0);
    let edge = front.clamp(peak, 1.0);
    let clear = Color::TRANSPARENT;
    el.text_gradient(Gradient::linear_deg(
        90.0,
        [
            (0.0, base),
            (settled, base),
            (peak, gleam),
            (edge, clear),
            (1.0, clear),
        ],
    ))
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "bounded decode frontier character indices"
)]
fn scramble_ascii_frontier(src: &str, progress: f32, age_sec: f32) -> String {
    const REGULAR: [char; 8] = ['c', 'e', 'n', 'r', 's', 'v', 'x', 'z'];
    const NARROW: [char; 4] = ['/', '-', ':', '.'];
    const UPPER: [char; 8] = ['A', 'C', 'E', 'H', 'N', 'R', 'S', 'X'];
    let chars: Vec<char> = src.chars().collect();
    let active_len = chars.len().min(48);
    if active_len == 0 {
        return src.to_owned();
    }
    let resolved = (progress * active_len as f32).floor() as usize;
    let band_end = (resolved + 3).min(active_len);
    let tick = (age_sec * 60.0) as usize;
    let mut out = String::with_capacity(src.len());
    for (idx, &ch) in chars.iter().enumerate() {
        if idx >= resolved && idx < band_end && ch.is_ascii() && !ch.is_whitespace() {
            let sub = if matches!(ch, 'i' | 'l' | 't' | 'f' | 'j' | '1' | '.' | ':' | '/' | '-' | '_') {
                NARROW[(idx * 3 + tick) % NARROW.len()]
            } else if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
                UPPER[(idx * 5 + tick) % UPPER.len()]
            } else {
                REGULAR[(idx * 5 + tick) % REGULAR.len()]
            };
            out.push(sub);
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) struct StepTextsRender {
    pub title_el: El,
    pub preview_el: Option<El>,
    pub icon_opacity: f32,
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat text styling and reveal timing parameters"
)]
pub(super) fn render_step_texts(
    title: &str,
    preview: Option<&str>,
    ticker: Option<f32>,
    age_sec: Option<f32>,
    running: bool,
    verb_c: Color,
    gleam_c: Color,
    arg_c: Color,
    font_size: f32,
    time_sec: f32,
    reduced_motion: bool,
) -> StepTextsRender {
    let ticker_text = |p: &str, pending: f32| {
        let line = txt(p, font_size, 400.0, arg_c);
        if reduced_motion {
            return line.truncate_head();
        }
        // Hide the pending suffix past the right edge. Once full, the line moves left
        // continuously instead of dropping a whole glyph at each head truncation.
        row()
            .max_w_full()
            .shrink_by(1.0)
            .min_w(0.0)
            .justify_end()
            .clip_rounded(0.0)
            .child(line.shrink_by(0.0).mr(-pending))
    };
    let preview_active = if ticker.is_some() {
        None
    } else {
        preview.filter(|s| !s.is_empty())
    };
    let title_units = visual_units(title, 32).max(2.0);
    let preview_units = preview_active.map_or(0.0, |p| visual_units(p, 48));
    let total_units = (title_units + preview_units).max(2.0);
    let dur = (total_units * 0.0115).clamp(0.24, STEP_DECODE_MAX_DUR_SEC);

    let active_age = age_sec.filter(|&a| !reduced_motion && (0.0..dur).contains(&a));
    let Some(age) = active_age else {
        let title_el = running_shimmer_text_colored(
            txt(title, font_size, 400.0, verb_c),
            running,
            verb_c,
            gleam_c,
            time_sec,
        )
        .shrink_by(0.0);
        let preview_el = preview.filter(|s| !s.is_empty()).map(|p| {
            if let Some(pending) = ticker {
                ticker_text(p, pending)
            } else {
                txt(p, font_size, 400.0, arg_c).truncate()
            }
        });
        return StepTextsRender { title_el, preview_el, icon_opacity: 1.0 };
    };

    let u = (age / dur).clamp(0.0, 1.0);
    let split = (title_units / total_units).clamp(0.18, 1.0);
    let u_title = (u / split).clamp(0.0, 1.0);
    let title_el =
        apply_subpixel_reveal(txt(title, font_size, 400.0, verb_c), u_title, verb_c, gleam_c, 0.24)
            .shrink_by(0.0);

    let preview_el = preview.filter(|s| !s.is_empty()).map(|p| {
        if let Some(pending) = ticker {
            ticker_text(p, pending).opacity(u_title)
        } else {
            let u_prev = ((u - split) / (1.0 - split).max(0.01)).clamp(0.0, 1.0);
            let display = if u_prev > 0.001 && u_prev < 0.999 {
                scramble_ascii_frontier(p, u_prev, age)
            } else {
                p.to_owned()
            };
            apply_subpixel_reveal(
                txt(display, font_size, 400.0, arg_c).truncate(),
                u_prev,
                arg_c,
                gleam_c,
                0.18,
            )
        }
    });

    StepTextsRender {
        title_el,
        preview_el,
        icon_opacity: (age / 0.10).clamp(0.0, 1.0),
    }
}

pub(super) fn running_shimmer_text_colored(
    el: El,
    running: bool,
    base: Color,
    gleam: Color,
    time_sec: f32,
) -> El {
    if !running {
        return el;
    }
    let p = ease_in_out_cos(time_sec.rem_euclid(1.40) / 1.40);
    let center = -0.25 + 1.50 * p;
    let half = 0.22;
    let s0 = (center - half).clamp(0.0, 1.0);
    let sc = center.clamp(0.0, 1.0);
    let s1 = (center + half).clamp(0.0, 1.0);
    el.text_gradient(Gradient::linear_deg(
        90.0,
        [(0.0, base), (s0, base), (sc, gleam), (s1, base), (1.0, base)],
    ))
}

pub(super) fn activity_group_icon(
    kind: ActivityIconKind,
    size: f32,
    color: Color,
    running: bool,
    time_sec: f32,
) -> El {
    let icon = match kind {
        ActivityIconKind::Terminal => ActivityIcon::Command,
        ActivityIconKind::File => ActivityIcon::ReadFile,
        ActivityIconKind::Edit => ActivityIcon::EditFile,
        ActivityIconKind::Search => ActivityIcon::WebSearch,
        ActivityIconKind::Question => ActivityIcon::AskUser,
        ActivityIconKind::Thinking => ActivityIcon::Thinking,
        ActivityIconKind::Steps => ActivityIcon::StepsSummary,
    };
    render_activity_icon(icon, size, color, running, time_sec)
}

pub(super) fn tool_step_icon(
    icon: Option<ToolIconKind>,
    size: f32,
    color: Color,
    running: bool,
    time_sec: f32,
) -> El {
    let kind = match icon {
        Some(ToolIconKind::Terminal) => ActivityIcon::Command,
        Some(ToolIconKind::File) => ActivityIcon::ReadFile,
        Some(ToolIconKind::Edit) => ActivityIcon::EditFile,
        Some(ToolIconKind::Search) => ActivityIcon::LocalSearch,
        Some(ToolIconKind::Web) => ActivityIcon::WebSearch,
        Some(ToolIconKind::Skill) => ActivityIcon::ReadSkill,
        Some(ToolIconKind::Subagent) => ActivityIcon::Subagent,
        Some(ToolIconKind::Todo) => ActivityIcon::Todo,
        Some(ToolIconKind::Mcp) => ActivityIcon::Mcp,
        Some(ToolIconKind::Question) => ActivityIcon::AskUser,
        None => ActivityIcon::OtherTool,
    };
    render_activity_icon(kind, size, color, running, time_sec)
}

pub(super) fn typing_indicator(tokens: &ThemeTokens, time_sec: f32, reduced_motion: bool) -> El {
    row()
        .w_full()
        .h(28.0)
        .px(6.0)
        .center_y()
        .child(typing_dots(tokens, time_sec, reduced_motion))
}

pub(super) fn typing_dots(tokens: &ThemeTokens, time_sec: f32, reduced_motion: bool) -> El {
    let dot = |delay: f32| {
        let (opacity, scale) = if reduced_motion {
            (0.55, 1.0)
        } else {
            typing_breathe_frame(time_sec, delay)
        };
        el().size(5.0, 5.0)
            .radius(RADIUS_PILL)
            .fill(tokens.ink_faint)
            .scale(scale)
            .opacity(opacity)
    };
    row()
        .key("typing-indicator")
        .role("status")
        .label("正在等待回复")
        .h(24.0)
        .px(2.0)
        .gap(5.0)
        .center_y()
        .child(dot(0.0))
        .child(dot(0.18))
        .child(dot(0.36))
}

pub(super) fn copy_button<S: 'static>(
    key: String,
    payload: String,
    label: &'static str,
    copied: bool,
    tokens: &ThemeTokens,
    on_copied: &StrCb<S>,
) -> El {
    let (ck, cb) = (key.clone(), std::rc::Rc::clone(on_copied));
    let ic = if copied {
        icons::check(13.5, tokens.positive, 2.0)
    } else {
        icons::copy(13.5, tokens.ink_faint, 1.75)
    };
    icon_btn(
        key,
        24.0,
        RADIUS_SM,
        if copied { "已复制" } else { label },
        true,
        ic,
        Rc::new(move |s: &mut S, tx| {
            tx.copy(payload.clone());
            cb(s, ck.clone());
        }),
    )
}

pub(super) fn diff_counts(added: u32, deleted: u32, show_zero: bool, tokens: &ThemeTokens) -> Option<El> {
    if !show_zero && added == 0 && deleted == 0 {
        return None;
    }
    Some(diff_counts_row(added, deleted, show_zero, false, 12.5, 500.0, 15.0, 5.0, tokens))
}

pub(super) fn command_output_view<S: 'static>(
    key_prefix: &str,
    command: &str,
    output: &str,
    duration: Option<&str>,
    copied_key: Option<&str>,
    tokens: &ThemeTokens,
    on_copied: &StrCb<S>,
) -> El {
    let plain = output;
    let payload = if plain.is_empty() {
        command.to_owned()
    } else {
        format!("{command}\n\n{plain}")
    };
    let copy_id = format!("copy-cmd-{key_prefix}");
    let head = row()
        .w_full()
        .pl(14.0)
        .pr(8.0)
        .pt(8.0)
        .pb(if plain.is_empty() { 8.0 } else { 2.0 })
        .gap(8.0)
        .child(mono_txt("$", 12.5, 19.5, tokens.ink_faint).shrink_by(0.0))
        .child(
            col().grow(1.0).min_w(0.0).child(
                mono_txt(command, 12.5, 19.5, tokens.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .selectable(true),
            ),
        )
        .children(duration.map(|d| txt(d, 11.5, 400.0, tokens.ink_faint).shrink_by(0.0)))
        .child(copy_button(
            copy_id.clone(),
            payload,
            "复制命令与输出",
            copied_key == Some(copy_id.as_str()),
            tokens,
            on_copied,
        ));
    let mut body = col().w_full().min_w(0.0).child(head);
    if !plain.is_empty() {
        body = body.child(
            col().w_full().min_w(0.0).px(14.0).py(10.0).child(
                mono_txt(plain, 12.5, 19.5, tokens.ink_soft)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .selectable(true),
            ),
        );
    }
    body
}

pub(super) struct SummarizedTurnFile {
    raw_path: String,
    rel_path: String,
    in_workspace: bool,
    name: String,
    dir: String,
    added: u32,
    deleted: u32,
    created: bool,
}

pub(super) fn summarize_turn_files(edits: &[TurnFileEdit], cwd: &str) -> Vec<SummarizedTurnFile> {
    let mut by_key: BTreeMap<String, SummarizedTurnFile> = BTreeMap::new();
    for edit in edits {
        let rel = workspace_relative_path(&edit.path, cwd);
        let in_workspace = rel.is_some();
        let rel_path = rel.unwrap_or_else(|| normalize_path(&edit.path));
        #[cfg(windows)]
        let key = rel_path.to_lowercase();
        #[cfg(not(windows))]
        let key = rel_path.clone();
        if let Some(existing) = by_key.get_mut(&key) {
            existing.added += edit.added;
            existing.deleted += edit.deleted;
        } else {
            let (name, dir) = split_path_name_dir(&rel_path);
            by_key.insert(
                key,
                SummarizedTurnFile {
                    raw_path: edit.path.clone(),
                    rel_path,
                    in_workspace,
                    name,
                    dir,
                    added: edit.added,
                    deleted: edit.deleted,
                    created: edit.created,
                },
            );
        }
    }
    by_key.into_values().collect()
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder for turn changes summary card"
)]
pub(super) fn turn_changes_card<S: 'static>(
    item_key: &str,
    edits: &[TurnFileEdit],
    cwd: &str,
    ui: &super::ConversationUi,
    has_git_changes: bool,
    changes_visible: bool,
    tokens: &ThemeTokens,
    cb: &super::ConvCb<S>,
    on_open_changes: &OptStrCb<S>,
    on_open_file: &StrCb<S>,
) -> Option<El> {
    const HEADER_HEIGHT: f32 = 34.0;
    const ROW_HEIGHT: f32 = 30.0;
    const GAP: f32 = 1.0;
    const BOTTOM_PAD: f32 = 6.0;
    let files = summarize_turn_files(edits, cwd);
    if files.is_empty() {
        return None;
    }
    let (added, deleted): (u32, u32) =
        (files.iter().map(|f| f.added).sum(), files.iter().map(|f| f.deleted).sum());
    let on_review = std::rc::Rc::clone(on_open_changes);
    let expanded = ui.expanded_keys.contains(item_key);
    let card_key = item_key.to_owned();
    let on_toggle = Rc::clone(cb);
    let mut head = row().w_full().h(HEADER_HEIGHT).px(12.0).gap(8.0).center_y().child(
        row()
            .key(format!("turn-changes-toggle-{item_key}"))
            .grow(1.0)
            .h(28.0)
            .gap(8.0)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label(format!("本轮改动 {} 个文件", files.len()))
            .center_y()
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_toggle(s, super::ConversationAction::ToggleChanges { key: card_key.clone() });
                if !expanded {
                    tx.release_stick_bottom("conversation-scroll");
                }
            })
            .child(txt(format!("本轮改动 {} 个文件", files.len()), FONT_SIZE_BLOCK, 500.0, tokens.ink))
            .children(diff_counts(added, deleted, false, tokens))
            .child(expand_chevron(expanded, 13.0, tokens.ink_faint)),
    );
    if has_git_changes && !changes_visible {
        head = head.child(
            el().key(format!("turn-changes-review-{item_key}"))
                .h(24.0)
                .px(8.0)
                .radius(RADIUS_SM)
                .hover_fill(tokens.soft_fill)
                .press_fill(tokens.soft_fill_hover)
                .press_scale(0.97)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("查看改动")
                .center()
                .on_press(move |s: &mut S| on_review(s, None))
                .child(txt("查看改动", 12.0, 500.0, tokens.ink_soft)),
        );
    }
    let mut list = col().w_full().pb(BOTTOM_PAD).gap(GAP);
    let mut list_height = BOTTOM_PAD - GAP;
    for file in files {
        list_height += ROW_HEIGHT + GAP;
        let (open_c, open_f, focus, raw) = (
            std::rc::Rc::clone(on_open_changes),
            std::rc::Rc::clone(on_open_file),
            file.in_workspace.then(|| file.rel_path.clone()),
            file.raw_path,
        );
        let stats = diff_counts(file.added, file.deleted, false, tokens).or_else(|| {
            Some(txt(
                if file.created { "新增" } else { "修改" },
                11.5,
                500.0,
                if file.created {
                    tokens.diff_added_ink
                } else {
                    tokens.ink_faint
                },
            ))
        });
        list =
            list.child(
                row()
                    .w_full()
                    .h(ROW_HEIGHT)
                    .px(12.0)
                    .gap(8.0)
                    .cursor(Cursor::Pointer)
                    .hover_fill(tokens.soft_fill)
                    .center_y()
                    .on_press(move |s: &mut S| match focus.as_ref() {
                        Some(rel) => open_c(s, Some(rel.clone())),
                        None => open_f(s, raw.clone()),
                    })
                    .child(icons::file_type_icon_with_deleted(&file.rel_path, 15.0, tokens.dark, false))
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .center_y()
                            .children((!file.dir.is_empty()).then(|| {
                                txt(format!("{}/", file.dir), 12.5, 400.0, tokens.ink_faint).truncate()
                            }))
                            .child(txt(file.name, 12.5, 500.0, tokens.ink).shrink_by(0.0)),
                    )
                    .children(stats),
            );
    }
    let mut panel = el()
        .key(format!("turn-changes-list-{item_key}"))
        .w_full()
        .animated_height_auto(expanded, crate::ui::motion::smooth_anim())
        .child(list);
    // Early reveals clamp to the partially expanded scroll range. Reveal once at full height.
    if ui.revealing_changes.as_deref() == Some(item_key) {
        let key = item_key.to_owned();
        let done = Rc::clone(cb);
        panel = panel.on_layout_tx(move |s: &mut S, [_, _, _, h], tx| {
            if h < list_height - 0.5 {
                tx.live_only();
                return;
            }
            done(s, super::ConversationAction::ChangesRevealed);
            let target = key.clone();
            tx.read_layout("conversation-scroll", move |_: &mut S, rect, tx| {
                if rect.is_some_and(|r| h + HEADER_HEIGHT > r[3]) {
                    // Rune aligns oversized centered rows at their leading edge.
                    tx.scroll_center(target);
                } else {
                    tx.scroll_into_view(target);
                }
            });
        });
    }
    let card = col()
        .key(item_key.to_owned())
        .w_full()
        .radius(14.0)
        .continuous_corners()
        .clip_rounded(14.0)
        .fill(tokens.card)
        .border(0.75, tokens.line_strong)
        .child(head)
        .child(panel);
    Some(card)
}

pub(super) fn todo_list_view(todos: &[TodoItem], tokens: &ThemeTokens) -> El {
    if todos.is_empty() {
        return el().px(14.0).py(10.0).child(txt("暂无待办", FONT_SIZE_BLOCK, 400.0, tokens.ink_faint));
    }
    let mut list = col().w_full().px(12.0).py(8.0).gap(4.0);
    for item in todos {
        let (ic, clr) = match item.status {
            TodoStatus::Completed => (icons::step_check_icon(14.0, tokens.positive), tokens.ink_soft),
            TodoStatus::InProgress => (icons::loader_circle(13.5, tokens.accent, 1.8), tokens.ink),
            TodoStatus::Pending => (icons::circle(13.0, tokens.ink_faint, 1.6), tokens.ink),
        };
        list = list.child(row().w_full().gap(8.0).center_y().child(ic).child(txt(
            &item.content,
            FONT_SIZE_BLOCK,
            400.0,
            clr,
        )));
    }
    list
}
