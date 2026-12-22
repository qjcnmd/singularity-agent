//! Primary Singularity conversation stream view with rich Markdown, Shiki, RaTeX, Mermaid,
//! activity disclosures, tool/diff/question cards, cross-block selection, and scroll-to-latest.
//!
//! Mirrors `Conversation.tsx`, `TimelineItem.tsx`, `MarkdownBody.tsx`, and `conversation.css`.

use std::rc::Rc;

use protocol::{HistoryItem, TurnStatus};
use rune::{Cursor, El, col, el, row};
use rune_kit::Markdown;

use crate::icons;
use crate::state::workspace::{MarkdownLinkTarget, classify_markdown_href};
use crate::theme::{RADIUS_LG, RADIUS_MD, RADIUS_PORCELAIN, RADIUS_SM, apply_shadows};
use crate::ui::primitives::{MdCodeFrameColors, markdown_code_link_href, md_code_frame};

use super::cards::{icon_btn, mono_txt, txt};
use super::tool_cards::{attached_images_view, file_chips_view};

use super::activity::format_clock;
use super::{
    AnnotationsAction, ConvCtx, ConversationAction, annotation_badges_view, markdown_annotation_highlights,
};

pub(super) fn render_assistant_message<S: 'static>(
    item_key: &str,
    item: &HistoryItem,
    ctx: &ConvCtx<'_, S>,
) -> El {
    let HistoryItem::Message {
        id: message_id,
        status,
        text: body_text,
        at,
        images,
        files,
        ..
    } = item
    else {
        return el();
    };
    let (status, at) = (*status, at.as_deref());
    let (annotations, session_id, tokens, md_style, reduced_motion, ui, annotations_ui, session_images, cb) = (
        ctx.annotations,
        ctx.session_id,
        &ctx.theme.tokens,
        &ctx.theme.markdown_style,
        ctx.reduced_motion,
        ctx.ui,
        ctx.annotations_ui,
        ctx.session_images,
        ctx.cb,
    );
    let (streaming, is_error) = (status == TurnStatus::Running, status == TurnStatus::Failed);
    let highlights = if !streaming && !is_error {
        markdown_annotation_highlights(body_text, message_id, annotations, annotations_ui, tokens)
    } else {
        Vec::new()
    };
    let code_colors = MdCodeFrameColors::from_tokens(tokens);
    let (diag_tok, mid_c, mid_d) = (tokens.clone(), message_id.to_owned(), message_id.to_owned());
    let (copied_c, shown_src, menu_key, hovered_code, cb_c, cb_d, cb_l) = (
        ui.copied_key.get().cloned(),
        ui.mermaid_source_shown.clone(),
        ui.mermaid_menu_key.clone(),
        ui.hovered_code_key.clone(),
        std::rc::Rc::clone(cb),
        std::rc::Rc::clone(cb),
        std::rc::Rc::clone(cb),
    );
    let code_prefix = format!("copy-code-{message_id}-");
    let copied_for_msg = ui
        .copied_key
        .get()
        .map(String::as_str)
        .filter(|k| k.starts_with(code_prefix.as_str()))
        .map(str::to_owned);
    let hovered_for_msg = ui
        .hovered_code_key
        .as_deref()
        .filter(|k| k.starts_with(&format!("code-{message_id}-")))
        .map(str::to_owned);
    let diag_prefix = format!("{message_id}:");
    let shown_src_for_msg: Vec<String> = ui
        .mermaid_source_shown
        .iter()
        .filter(|k| k.starts_with(diag_prefix.as_str()))
        .cloned()
        .collect();
    let menu_for_msg = ui
        .mermaid_menu_key
        .as_deref()
        .filter(|k| k.starts_with(diag_prefix.as_str()))
        .map(str::to_owned);

    let mut md_builder = Markdown::new(body_text)
        .key(format!("md-{message_id}"))
        .selectable(true)
        .scroll_wide(true)
        .stable_block_paths(true)
        .streaming(streaming)
        .streaming_motion(streaming && !reduced_motion);
    if streaming && !reduced_motion {
        md_builder = md_builder.reveal_graphemes(0.14);
    }
    let md = md_builder
        .highlights(highlights)
        .on_link_key(0u8)
        .on_link(move |s: &mut S, url: &str| match classify_markdown_href(url) {
            MarkdownLinkTarget::External(href) => cb_l(s, ConversationAction::OpenExternalUrl { url: href }),
            MarkdownLinkTarget::File(path) => cb_l(s, ConversationAction::OpenFile { path }),
            MarkdownLinkTarget::None => {}
        })
        .code_link(tokens.accent_ink, markdown_code_link_href)
        .code_frame_key((tokens.dark, tokens.message_font_size.to_bits(), copied_for_msg, hovered_for_msg))
        .code_frame(move |card, frame| {
            let cid = format!("copy-code-{mid_c}-{}", frame.index);
            let box_key = format!("code-{mid_c}-{}", frame.index);
            let is_copied = copied_c.as_deref() == Some(cid.as_str());
            let (cb_cp, src, cid_p) = (std::rc::Rc::clone(&cb_c), frame.source.to_owned(), cid.clone());
            let ic = if is_copied {
                icons::check(13.5, code_colors.positive, 2.0)
            } else {
                icons::copy(13.5, code_colors.ink_faint, 1.75)
            };
            let copy_btn = icon_btn(
                cid,
                24.0,
                RADIUS_SM,
                if is_copied { "已复制" } else { "复制代码" },
                true,
                ic,
                Rc::new(move |s: &mut S, tx| {
                    tx.copy(src.clone());
                    cb_cp(s, ConversationAction::Copied { key: cid_p.clone() });
                }),
            );
            let show_float = hovered_code.as_deref() == Some(box_key.as_str()) || is_copied;
            let frame_el = md_code_frame(
                Some(box_key.clone()),
                frame.language,
                card,
                copy_btn,
                code_colors,
                true,
                true,
                Some(if show_float { 1.0 } else { 0.0 }),
            );
            if frame.language.is_none() {
                let cb_h = std::rc::Rc::clone(&cb_c);
                frame_el.on_hover_change(move |s: &mut S, over, _| {
                    cb_h(s, ConversationAction::HoverCodeKey(over.then(|| box_key.clone())));
                })
            } else {
                frame_el
            }
        })
        .diagram_frame_key((tokens.dark, tokens.message_font_size.to_bits(), shown_src_for_msg, menu_for_msg))
        .diagram_frame(move |card, frame| {
            let fk = format!("{mid_d}:{}", frame.index);
            let (s_card, s_btn, s_code, s_copy, fk_t, fk_m, fk_cp) = (
                frame.source.to_owned(),
                frame.source.to_owned(),
                frame.source.to_owned(),
                frame.source.to_owned(),
                fk.clone(),
                fk.clone(),
                fk.clone(),
            );
            let show_src = shown_src.contains(&fk);
            let menu_open = menu_key.as_deref() == Some(fk.as_str());
            let (cb_oc, cb_ob, cb_tm, cb_ts, cb_cp) = (
                std::rc::Rc::clone(&cb_d),
                std::rc::Rc::clone(&cb_d),
                std::rc::Rc::clone(&cb_d),
                std::rc::Rc::clone(&cb_d),
                std::rc::Rc::clone(&cb_d),
            );
            let tools = row()
                .pin(None, Some(6.0), Some(6.0), None)
                .px(2.0)
                .gap(2.0)
                .radius(RADIUS_SM)
                .fill(diag_tok.card.alpha(0.92))
                .border(0.75, diag_tok.line)
                .center_y()
                .child(icon_btn(
                    format!("mermaid-menu-{fk}"),
                    24.0,
                    RADIUS_SM,
                    "更多操作",
                    false,
                    icons::ellipsis(14.0, diag_tok.ink_faint, 1.8),
                    Rc::new(move |s: &mut S, _| {
                        cb_tm(s, ConversationAction::ToggleMermaidMenu { key: fk_m.clone() });
                    }),
                ))
                .child(icon_btn(
                    format!("mermaid-zoom-{fk}"),
                    24.0,
                    RADIUS_SM,
                    "放大查看图",
                    false,
                    icons::maximize_2(13.5, diag_tok.ink_faint, 1.8),
                    Rc::new(move |s: &mut S, _| {
                        cb_ob(s, ConversationAction::OpenDiagram { source: s_btn.clone() });
                    }),
                ));
            let mut stage = col()
                .w_full()
                .min_w(0.0)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut S| {
                    cb_oc(s, ConversationAction::OpenDiagram { source: s_card.clone() });
                })
                .child(el().w_full().min_w(0.0).scroll_x().child(card))
                .child(tools);
            if menu_open {
                let menu_row = |label: &'static str| {
                    el().role("menuitem")
                        .w_full()
                        .h(28.0)
                        .px(8.0)
                        .radius(RADIUS_SM)
                        .hover_fill(diag_tok.soft_fill)
                        .cursor(Cursor::Pointer)
                        .center_y()
                        .child(txt(label, 12.0, 400.0, diag_tok.ink))
                };
                let menu = apply_shadows(
                    col()
                        .w(108.0)
                        .px(4.0)
                        .py(4.0)
                        .gap(2.0)
                        .radius(RADIUS_MD)
                        .fill(diag_tok.raised)
                        .border(0.75, diag_tok.line)
                        .child(menu_row("复制代码").on_press(move |s: &mut S, tx: &mut rune::Tx| {
                            tx.copy(s_copy.clone());
                            cb_cp(s, ConversationAction::Copied { key: format!("mermaid-{fk_cp}") });
                            cb_cp(s, ConversationAction::ToggleMermaidMenu { key: fk_cp.clone() });
                        }))
                        .child(menu_row(if show_src { "隐藏代码" } else { "查看代码" }).on_press(
                            move |s: &mut S| {
                                cb_ts(s, ConversationAction::ToggleMermaidSource { key: fk_t.clone() });
                            },
                        )),
                    &diag_tok.shadows.floating,
                );
                stage = stage.child(el().pin(None, Some(36.0), Some(6.0), None).child(menu));
            }
            let mut wrap = col().key(format!("mermaid-card-{fk}")).w_full().min_w(0.0).gap(6.0).child(stage);
            if show_src {
                wrap = wrap.child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .px(12.0)
                        .py(10.0)
                        .radius(RADIUS_LG)
                        .fill(diag_tok.fill_subtle)
                        .border(0.75, diag_tok.line)
                        .scroll_x()
                        .child(
                            mono_txt(s_code, diag_tok.block_font_size, 20.0, diag_tok.ink_soft)
                                .selectable(true),
                        ),
                );
            }
            wrap
        })
        .render(md_style);

    let mut content = col().key(item_key.to_owned()).w_full().min_w(0.0).gap(8.0);
    let cb_a = std::rc::Rc::clone(cb);
    if !streaming
        && !is_error
        && let Some(badges) =
            annotation_badges_view(annotations, message_id, tokens, annotations_ui, move |s: &mut S, a| {
                cb_a(s, ConversationAction::Annotation(a));
            })
    {
        content = content.child(badges);
    }
    let body_node = if is_error {
        row()
            .w_full()
            .min_w(0.0)
            .px(14.0)
            .py(10.0)
            .gap(8.0)
            .radius(RADIUS_PORCELAIN)
            .continuous_corners()
            .fill(tokens.danger_soft)
            .border(1.0, tokens.danger.alpha(0.22))
            .child(icons::circle_alert(15.0, tokens.danger, 1.8))
            .child(el().grow(1.0).min_w(0.0).child(md))
    } else {
        let (mid_sel, cb_sel) = (message_id.to_owned(), std::rc::Rc::clone(cb));
        let mut wrap = col()
            .key(format!("msg-annotatable-{message_id}"))
            .w_full()
            .min_w(0.0)
            .selection_group(!streaming);
        if !streaming {
            wrap = wrap.on_selection_change(move |s: &mut S, change, _| {
                let text = change.selection().map(|sel| sel.text().to_owned());
                cb_sel(
                    s,
                    ConversationAction::Annotation(AnnotationsAction::SelectionChanged {
                        message_id: Some(mid_sel.clone()),
                        text,
                    }),
                );
            });
        }
        wrap.child(md)
    };
    content = content.child(body_node);
    if !images.is_empty() {
        let (sid_i, cb_i) = (session_id.to_owned(), std::rc::Rc::clone(cb));
        let on_img: super::cards::OpenImageCb<S> = Rc::new(move |s: &mut S, img| {
            cb_i(s, ConversationAction::OpenImage { session_id: sid_i.clone(), image: img });
        });
        content = content.child(attached_images_view(images, session_id, session_images, tokens, &on_img));
    }
    if let Some(chips) = file_chips_view(files, tokens) {
        content = content.child(chips);
    }
    if let Some(ts) = at {
        let hovered = ui.hovered_turn_key.as_deref() == Some(item_key);
        content = content.child(el().w_full().h(0.0).child(
            el().absolute(0.0, -4.0).opacity(if hovered { 0.82 } else { 0.0 }).child(txt(
                format_clock(ts),
                11.0,
                400.0,
                tokens.ink_faint,
            )),
        ));
    }
    let (hk, cb_h) = (item_key.to_owned(), std::rc::Rc::clone(cb));
    let row_el = content.on_hover_change(move |s: &mut S, inside, _| {
        cb_h(s, ConversationAction::HoverTurnKey(inside.then(|| hk.clone())));
    });
    if streaming && !reduced_motion {
        row_el.streaming(true).adaptive_stream(12.0)
    } else {
        row_el.arrives_whole()
    }
}
