//! Native Rune port of Singularity's bottom composer (`Composer.tsx`, `ContextCapsules.tsx`,
//! `composer.css`, `annotations.css`, `images.css`).

use std::collections::BTreeMap;
use std::time::Instant;

use protocol::{ImageUpload, SessionPhase, SkillCatalog, SkillMetadata};
use rune::{Color, Cursor, El, Pixels, ScrollSpec, SurfaceFit, col, el, row};

use crate::icons;
use crate::state::AppStore;
use crate::state::annotations::DraftAnnotation;
use crate::state::drafts::{InputTrigger, InputTriggerKind, filter_file_candidates, filter_skill_candidates};
use crate::state::models::selected_model;
use crate::state::workspace::{path_base_name, split_path_name_dir};
use crate::theme::{
    FONT_SIZE_BLOCK, FONT_SIZE_META, RADIUS_PANEL, RADIUS_PILL, ThemeTokens, apply_shadows, hex,
};

use super::{CANDIDATE_ROW_HEIGHT, ComposerAction, ComposerUi, chevron, circle_x, lbl};

pub(super) fn resolve_skill_fallback(store: &AppStore, ui: &ComposerUi) -> Option<SkillCatalog> {
    if !ui.skill_candidates.is_empty() {
        return None;
    }
    store.skills.get(store.active_workspace()?, Instant::now()).cloned()
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder for composer candidate popup"
)]
pub(super) fn build_candidate_popup<S: 'static>(
    trigger: &InputTrigger,
    explicit_skills: &[SkillMetadata],
    cached: Option<&SkillCatalog>,
    skills_loading: bool,
    skills_error: Option<&str>,
    file_paths: &[String],
    selected_idx: usize,
    max_height: f32,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> Option<(El, f32, usize)> {
    let mut rows: Vec<El> = Vec::new();
    let empty_label = match trigger.kind {
        InputTriggerKind::Skill => {
            if let Some(err) = skills_error {
                let retry_act = on_action;
                let content = row()
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        lbl(&format!("Skills 读取失败：{err}"), 12.0, 400.0, 16.0, tokens.danger_ink)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        el().role("button")
                            .cursor(Cursor::Pointer)
                            .on_press(move |s: &mut S| retry_act(s, ComposerAction::RetrySkills))
                            .child(lbl("重试", 12.0, 500.0, 16.0, tokens.accent_ink)),
                    );
                let shell = col()
                    .w_full()
                    .padding(5.0)
                    .radius(RADIUS_PANEL)
                    .fill(tokens.raised)
                    .border(1.0, tokens.line_strong)
                    .child(content);
                return Some((apply_shadows(shell, &tokens.shadows.floating), 42.0, 0));
            }
            if skills_loading {
                let shell = col()
                    .w_full()
                    .padding(5.0)
                    .radius(RADIUS_PANEL)
                    .fill(tokens.raised)
                    .border(1.0, tokens.line_strong)
                    .child(el().px(10.0).py(6.0).child(lbl(
                        "正在读取 Skills…",
                        12.5,
                        400.0,
                        18.0,
                        tokens.ink_faint,
                    )));
                return Some((apply_shadows(shell, &tokens.shadows.floating), 42.0, 0));
            }
            let owned;
            let cat = if !explicit_skills.is_empty() {
                owned = SkillCatalog {
                    skills: explicit_skills.to_vec(),
                    diagnostics: Vec::new(),
                };
                &owned
            } else if let Some(c) = cached {
                c
            } else {
                owned = SkillCatalog {
                    skills: Vec::new(),
                    diagnostics: Vec::new(),
                };
                &owned
            };
            let matches = filter_skill_candidates(cat, &trigger.query);
            let active = selected_idx.min(matches.len().saturating_sub(1));
            for (idx, skill) in matches.iter().enumerate() {
                let (sel, name, st, en, act) =
                    (idx == active, skill.name.clone(), trigger.start, trigger.end, on_action.clone());
                let lead = row()
                    .gap(1.0)
                    .max_w(260.0)
                    .center_y()
                    .child(lbl("/", 13.0, 400.0, 18.0, tokens.ink_faint))
                    .child(
                        lbl(&skill.name, 13.0, 500.0, 18.0, if sel { tokens.accent_ink } else { tokens.ink })
                            .truncate(),
                    );
                let r = cand_row(
                    &format!("composer-candidate-skill-{}", skill.name),
                    &format!("/{}", skill.name),
                    sel,
                    12.0,
                    tokens,
                    move |s| {
                        act(
                            s,
                            ComposerAction::SelectSkillCandidate { name: name.clone(), start: st, end: en },
                        );
                    },
                );
                rows.push(
                    r.child(lead).child(
                        lbl(&skill.description, 12.5, 400.0, 16.0, tokens.ink_faint)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
                );
            }
            "没有匹配的 Skills"
        }
        InputTriggerKind::File => {
            let matches = filter_file_candidates(file_paths, &trigger.query);
            let active = selected_idx.min(matches.len().saturating_sub(1));
            for (idx, path) in matches.iter().enumerate() {
                let (sel, (name, dir)) = (idx == active, split_path_name_dir(path));
                let (fp, st, en, act) = ((*path).to_owned(), trigger.start, trigger.end, on_action.clone());
                let r =
                    cand_row(&format!("composer-candidate-file-{idx}"), path, sel, 10.0, tokens, move |s| {
                        act(s, ComposerAction::SelectFileCandidate { path: fp.clone(), start: st, end: en });
                    });
                rows.push(
                    r.child(icons::file_type_icon(path, 14.0, tokens.dark))
                        .child(
                            lbl(&name, 13.0, 500.0, 18.0, if sel { tokens.accent_ink } else { tokens.ink })
                                .truncate(),
                        )
                        .child(
                            lbl(&dir, 12.5, 400.0, 16.0, tokens.ink_faint).truncate().grow(1.0).min_w(0.0),
                        ),
                );
            }
            "没有匹配的文件"
        }
    };
    let mut content = col()
        .key("composer-candidates")
        .w_full()
        .gap(1.0)
        .scroll(ScrollSpec { stick_bottom: false });
    let count = rows.len();
    let est_h = if count == 0 {
        content =
            content.child(el().px(10.0).py(6.0).child(lbl(empty_label, 12.5, 400.0, 18.0, tokens.ink_faint)));
        42.0
    } else {
        content = content.children(rows);
        ((count as f32) * (CANDIDATE_ROW_HEIGHT + 1.0) + 10.0).min(max_height)
    };
    let shell = col()
        .w_full()
        .max_h(max_height)
        .padding(5.0)
        .radius(RADIUS_PANEL)
        .continuous_corners()
        .fill(tokens.raised)
        .border(1.0, tokens.line_strong)
        .child(content);
    Some((apply_shadows(shell, &tokens.shadows.floating), est_h, count))
}

pub(super) fn cand_row<S: 'static>(
    key: &str,
    label: &str,
    sel: bool,
    gap: f32,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let bg = if sel {
        tokens.soft_fill_hover
    } else {
        Color::TRANSPARENT
    };
    row()
        .key(key)
        .w_full()
        .h(CANDIDATE_ROW_HEIGHT)
        .px(10.0)
        .gap(gap)
        .radius(9.0)
        .fill(bg)
        .hover_fill(tokens.soft_fill_hover)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("option")
        .label(label)
        .center_y()
        .on_press(on_press)
}

pub(super) fn draft_annotations_tray<S: 'static>(
    annotations: &[DraftAnnotation],
    expanded: bool,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let (toggle, clear, count_lbl) =
        (on_action.clone(), on_action.clone(), format!("{} 条批注", annotations.len()));
    let head = row()
        .w_full()
        .center_y()
        .child(
            row()
                .key("composer-annotations-toggle")
                .h(26.0)
                .px(8.0)
                .gap(6.0)
                .radius(8.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(tokens.soft_fill)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label(count_lbl.clone())
                .center_y()
                .on_press(move |s: &mut S| toggle(s, ComposerAction::ToggleAnnotationsTray))
                .child(icons::message_square_text(13.5, tokens.ink_soft, 1.75))
                .child(lbl(&count_lbl, 12.5, 500.0, 16.0, tokens.ink_soft))
                .child(chevron(!expanded, 11.0, tokens.ink_faint)),
        )
        .child(el().grow(1.0))
        .child(
            el().key("composer-annotations-clear")
                .h(24.0)
                .px(8.0)
                .radius(7.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(tokens.soft_fill)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("button")
                .label("清空批注")
                .center()
                .on_press(move |s: &mut S| clear(s, ComposerAction::ClearAnnotations))
                .child(lbl("清空", 12.0, 400.0, 16.0, tokens.ink_faint)),
        );
    let tray = col()
        .key("composer-annotations-tray")
        .w_full()
        .pb(6.0)
        .mb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], tokens.line)
        .child(head);

    let mut list = col().w_full().max_h(168.0).pt(4.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    for (idx, ann) in annotations.iter().enumerate() {
        let (jid, ja, rid, ra) = (ann.id.clone(), on_action.clone(), ann.id.clone(), on_action.clone());
        let mut body = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(lbl(ann.quote.trim(), FONT_SIZE_META, 400.0, 16.8, tokens.ink_soft).truncate());
        if !ann.comment.trim().is_empty() {
            body = body.child(lbl(ann.comment.trim(), 12.5, 400.0, 17.5, tokens.ink).truncate());
        }
        let badge = el()
            .min_w(17.0)
            .h(17.0)
            .px(4.0)
            .radius(RADIUS_PILL)
            .fill(tokens.accent_soft)
            .center()
            .child(lbl(&format!("{}", idx + 1), 10.5, 600.0, 12.0, tokens.accent_ink));
        let jump = row()
            .grow(1.0)
            .min_w(0.0)
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label(ann.quote.trim())
            .on_press(move |s: &mut S| ja(s, ComposerAction::JumpToAnnotation(jid.clone())))
            .child(badge)
            .child(body);
        let rm = circle_x(
            &format!("composer-ann-rm-{}", ann.id),
            24.0,
            Color::TRANSPARENT,
            tokens.soft_fill_hover,
            icons::x(13.0, tokens.ink_faint, 1.8),
            "移除批注",
            move |s| {
                ra(s, ComposerAction::RemoveAnnotation(rid.clone()));
            },
        )
        .mr(4.0);
        list = list.child(
            row()
                .key(format!("composer-ann-{}", ann.id))
                .w_full()
                .gap(4.0)
                .radius(10.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(tokens.soft_fill)
                .center_y()
                .child(jump)
                .child(rm),
        );
    }
    tray.child(
        el().key("composer-annotations-body")
            .w_full()
            .animated_height_auto(expanded, crate::ui::motion::smooth_anim())
            .child(list),
    )
}

pub(super) fn draft_images_row<S: 'static>(
    images: &[ImageUpload],
    decoded: &BTreeMap<String, Pixels>,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let mut r = row().key("composer-draft-images").w_full().gap(8.0).mb(8.0).flex_wrap();
    for (idx, img) in images.iter().enumerate() {
        let base = el()
            .size(64.0, 64.0)
            .radius(14.0)
            .clip_rounded(14.0)
            .fill(tokens.canvas)
            .border(1.0, tokens.line);
        let preview = match decoded.get(&img.data_url) {
            Some(px) => base.pixels_fit(px, SurfaceFit::Fill),
            None => base.center().child(
                lbl(&path_base_name(&img.name), 10.0, 400.0, 13.0, tokens.ink_faint)
                    .truncate()
                    .max_w(54.0),
            ),
        };
        let (open_act, name_c, url_c) = (on_action.clone(), img.name.clone(), img.data_url.clone());
        let preview = preview
            .role("button")
            .label(format!("预览图片：{}", img.name))
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| {
                open_act(
                    s,
                    ComposerAction::OpenImage {
                        name: name_c.clone(),
                        data_url: url_c.clone(),
                    },
                );
            });
        let rm = on_action.clone();
        let x_btn = circle_x(
            &format!("composer-img-rm-{idx}"),
            20.0,
            Color::BLACK.alpha(0.55),
            Color::BLACK.alpha(0.75),
            icons::x(12.0, Color::WHITE, 2.0),
            "移除图片",
            move |s| {
                rm(s, ComposerAction::RemoveImage(idx));
            },
        )
        .absolute(40.0, 4.0);
        r = r.child(el().key(format!("composer-img-{idx}")).size(64.0, 64.0).child(preview).child(x_btn));
    }
    r
}

pub(super) fn file_chips_row<S: 'static>(
    files: &[String],
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let mut r = row().key("composer-file-chips").w_full().gap(6.0).mb(8.0).flex_wrap();
    for (idx, path) in files.iter().enumerate() {
        let rm = on_action.clone();
        let x_btn = circle_x(
            &format!("composer-file-rm-{idx}"),
            18.0,
            Color::TRANSPARENT,
            tokens.soft_fill_hover,
            icons::x(12.0, tokens.ink_faint, 1.85),
            "移除文件",
            move |s| {
                rm(s, ComposerAction::RemoveFile(idx));
            },
        );
        let chip = row()
            .key(format!("composer-file-{idx}"))
            .h(30.0)
            .max_w(240.0)
            .pl(10.0)
            .pr(6.0)
            .gap(6.0)
            .radius(12.0)
            .fill(tokens.fill)
            .center_y()
            .child(icons::file_type_icon(path, 14.0, tokens.dark))
            .child(lbl(&path_base_name(path), FONT_SIZE_BLOCK, 400.0, 18.0, tokens.ink).truncate().min_w(0.0))
            .child(x_btn);
        r = r.child(chip);
    }
    r
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(super) fn composer_toolbar<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &ComposerUi,
    attach_off: bool,
    shows_stop: bool,
    phase: SessionPhase,
    can_send: bool,
    on_action: impl Fn(&mut S, ComposerAction) + Clone + 'static,
) -> El {
    let attach_act = on_action.clone();
    let attach_btn = el()
        .key("composer-attach")
        .size(30.0, 30.0)
        .radius(15.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(if attach_off {
            Color::TRANSPARENT
        } else {
            tokens.surface_hover
        })
        .press_fill(if attach_off {
            Color::TRANSPARENT
        } else {
            tokens.soft_fill_hover
        })
        .cursor(if attach_off {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focusable(!attach_off)
        .disabled(attach_off)
        .role("button")
        .label("添加附件")
        .help("添加附件")
        .center()
        .on_press(move |s: &mut S| {
            if !attach_off {
                attach_act(s, ComposerAction::Attach);
            }
        })
        .child(icons::plus(
            16.0,
            if attach_off {
                tokens.ink_soft.alpha(0.45)
            } else {
                tokens.ink_soft
            },
            1.8,
        ));

    let catalog = store.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let sel = store.model_selection();
    let choice = selected_model(catalog, sel.as_ref());
    let model_lbl = choice.as_ref().map_or("选择模型", |c| c.model.model_id.as_str());
    let trig_off = store.active_workspace().is_none();
    let picker_act = on_action.clone();
    let picker_lay = on_action.clone();
    let mut picker = row()
        .key("model-picker-trigger")
        .h(26.0)
        .max_w(240.0)
        .px(8.0)
        .gap(5.0)
        .radius(RADIUS_PILL)
        .fill(if ui.model_picker_open {
            tokens.fill
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if trig_off { Color::TRANSPARENT } else { tokens.fill })
        .cursor(if trig_off {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .focusable(!trig_off)
        .disabled(trig_off)
        .role("button")
        .label("切换模型与推理强度")
        .center_y()
        .on_layout(move |s: &mut S, rect| {
            picker_lay(s, ComposerAction::ModelTriggerLayout(rect));
        })
        .on_press(move |s: &mut S| {
            if !trig_off {
                picker_act(s, ComposerAction::ToggleModelPicker);
            }
        })
        .child(
            lbl(
                model_lbl,
                12.5,
                400.0,
                16.0,
                if trig_off {
                    tokens.ink_faint.alpha(0.45)
                } else {
                    tokens.ink
                },
            )
            .truncate()
            .min_w(0.0),
        );
    if let Some(eff) = choice.as_ref().and_then(|c| c.effort) {
        picker = picker.child(lbl(eff, 12.5, 400.0, 16.0, tokens.ink_faint).shrink_by(0.0));
    }

    let mode = if !shows_stop && can_send {
        SendMode::Send
    } else if matches!(phase, SessionPhase::Compacting | SessionPhase::Stopping) {
        SendMode::Busy
    } else if shows_stop {
        SendMode::Stop
    } else {
        SendMode::Idle
    };
    let (core_bg, core_icon) = match mode {
        SendMode::Send => (tokens.accent, icons::arrow_up(16.0, tokens.ink_on_accent, 2.2)),
        SendMode::Stop => (tokens.ink, icons::stop_square_icon(10.0, tokens.canvas)),
        SendMode::Busy => (
            tokens.fill,
            el().rotate((ui.busy_spin_sec / 0.75) * std::f32::consts::TAU).child(icons::loader_circle(
                15.0,
                tokens.ink_soft,
                2.0,
            )),
        ),
        SendMode::Idle => (
            if tokens.dark { hex("#2d2d2d") } else { tokens.fill },
            icons::arrow_up(
                16.0,
                if tokens.dark {
                    hex("#888888")
                } else {
                    tokens.ink_faint
                },
                2.2,
            ),
        ),
    };
    let on = matches!(mode, SendMode::Send | SendMode::Stop);
    let label = match mode {
        SendMode::Send => "发送消息",
        SendMode::Stop => "停止当前回合",
        SendMode::Busy => "正在处理",
        SendMode::Idle => store.submission_state().blocked_reason.unwrap_or("发送消息"),
    };
    let core = el().size(30.0, 30.0).radius(15.0).fill(core_bg).center().child(core_icon);
    let send_btn = el()
        .key("composer-send-button")
        .size(32.0, 32.0)
        .center()
        .cursor(if on { Cursor::Pointer } else { Cursor::Default })
        .focusable(on)
        .disabled(!on)
        .role("button")
        .label(label)
        .help(label)
        .press_scale(if on { 0.94 } else { 1.0 })
        .hover_scale(if on { 1.02 } else { 1.0 })
        .on_press(move |s: &mut S| match mode {
            SendMode::Send => on_action(s, ComposerAction::Submit),
            SendMode::Stop => on_action(s, ComposerAction::Abort),
            SendMode::Busy | SendMode::Idle => {}
        })
        .child(core);

    row()
        .w_full()
        .mt(8.0)
        .ml(-7.0)
        .center_y()
        .child(attach_btn)
        .child(el().grow(1.0))
        .child(row().gap(6.0).center_y().child(picker).child(send_btn))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SendMode {
    Send,
    Stop,
    Busy,
    Idle,
}

pub(super) fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = byte_idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}
