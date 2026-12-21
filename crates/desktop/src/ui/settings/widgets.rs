//! Settings sub-pages (Models, ProviderEditor, ModelEditor, ProtocolPicker, MCP, Skills,
//! Instructions) and reusable Dialog / ConfirmDialog shells.
//!
//! Mirrors `ManagePages.tsx`, `McpSettings.tsx`, `ProviderEditor.tsx`, `ModelEditor.tsx`,
//! `ProtocolPicker.tsx`, and `Dialog.tsx`.
//! Per `docs/decisions.md`, MCP setting cards never display approximate token counts.

use protocol::ProviderApiProtocol;
use rune::{Color, Cursor, El, ScrollSpec, TextEdit, TextStyle, col, el, row, text};
use rune_kit::{Kit, TextArea, TextInput};

use crate::icons::{CHECK, CHEVRON_RIGHT, X, lucide};
use crate::state::models::{PROVIDER_PROTOCOL_LIST, provider_protocol_label};
use crate::theme::{RADIUS_MD, RADIUS_MODAL, RADIUS_SM, ThemeTokens, apply_shadows};

use super::{SettingsAction, danger_button, field_col, lbl, primary_button, secondary_button};

pub(crate) fn page_frame(title: &'static str, action: Option<El>, body: El, tokens: &ThemeTokens) -> El {
    let mut header = row()
        .w_full()
        .pb(18.0)
        .pr(36.0)
        .gap(14.0)
        .center_y()
        .child(text(title).font(TextStyle::new(18.0, 600.0).lh(24.0).tracking(-0.27)).color(tokens.ink))
        .child(el().grow(1.0));
    if let Some(act) = action {
        header = header.child(act);
    }
    col().w_full().child(header).child(body)
}

pub(super) fn chevron(expanded: bool, size: f32, color: Color) -> El {
    let angle = if expanded {
        std::f32::consts::FRAC_PI_2
    } else {
        0.0
    };
    el().size(size, size)
        .center()
        .rotate(angle)
        .rotate_motion(crate::ui::motion::smooth_anim())
        .child(lucide(&CHEVRON_RIGHT, size, color))
}

pub(super) fn tab_pill<S: 'static>(
    label: String,
    active: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let p = el()
        .role("tab")
        .h(28.0)
        .px(12.0)
        .shrink_by(0.0)
        .radius(RADIUS_MD)
        .center()
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(lbl(
            label,
            12.5,
            if active { 500.0 } else { 400.0 },
            14.0,
            if active { tokens.ink } else { tokens.ink_soft },
        ));
    if active { p.fill(tokens.card) } else { p }
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat view builder parameters; single-use props struct adds boilerplate"
)]
pub(super) fn input_field<S: 'static>(
    label: &'static str,
    edit: &TextEdit,
    placeholder: &str,
    secure: bool,
    disabled: bool,
    tokens: &ThemeTokens,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> Option<&'a mut TextEdit> + 'static,
) -> El {
    let mut inp = TextInput::new(edit).label(label).disabled(disabled).on_edit_opt(lens);
    if !placeholder.is_empty() {
        inp = inp.placeholder(placeholder);
    }
    if secure {
        inp = inp.secure();
    }
    field_col(label, inp.build(kit).w_full(), tokens)
}

pub(super) fn area_field<S: 'static>(
    label: &'static str,
    edit: &TextEdit,
    height: f32,
    tokens: &ThemeTokens,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> Option<&'a mut TextEdit> + 'static,
) -> El {
    field_col(
        label,
        TextArea::new(edit).label(label).on_edit_opt(lens).build(kit).w_full().h(height),
        tokens,
    )
}

pub(super) struct DialogConfig<'a> {
    key: &'static str,
    width: f32,
    header_title: &'a str,
    show_close: bool,
    enter_progress: f32,
    viewport_size: (f32, f32),
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub(super) fn dialog_shell_inner<S: 'static>(
    cfg: &DialogConfig<'_>,
    body: El,
    footer: Option<El>,
    tokens: &ThemeTokens,
    on_close: impl Fn(&mut S) + Clone + 'static,
) -> El {
    let modal_w = cfg.width.min((cfg.viewport_size.0 - 48.0).max(260.0));
    let modal_max_h = 560.0_f32.min((cfg.viewport_size.1 - 48.0).max(240.0));
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .px(22.0)
        .pt(18.0)
        .pb(10.0)
        .gap(12.0)
        .center_y()
        .child(lbl(cfg.header_title, 15.5, 600.0, 20.0, tokens.ink).min_w(0.0).truncate());
    if cfg.show_close {
        header = header.child(el().grow(1.0)).child(
            el().role("button")
                .label("关闭对话框")
                .size(28.0, 28.0)
                .shrink_by(0.0)
                .radius(RADIUS_SM)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.soft_fill)
                .on_press(on_close.clone())
                .child(lucide(&X, 16.0, tokens.ink_soft)),
        );
    }
    let mut card = col().w(modal_w).max_h(modal_max_h).child(header).child(body);
    if let Some(foot) = footer {
        card = card.child(foot);
    }
    let modal = apply_shadows(
        card.radius(RADIUS_MODAL)
            .continuous_corners()
            .clip_rounded(RADIUS_MODAL)
            .fill(tokens.canvas)
            .border(1.0, tokens.line),
        &tokens.shadows.floating,
    );
    let modal = crate::ui::motion::apply_modal_enter(modal, cfg.enter_progress);
    let scrim_alpha = (71.0 * crate::ui::motion::backdrop_alpha(cfg.enter_progress)).round() as u8;
    el().key(cfg.key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::srgba_u8(20, 20, 30, scrim_alpha))
        .backdrop_blur(rune::BackdropBlur::new(3.0))
        .center()
        .modal(true, on_close)
        .child(modal)
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub fn dialog_shell<S: 'static>(
    key: &'static str,
    width: f32,
    header_title: &str,
    enter_progress: f32,
    viewport_size: (f32, f32),
    body: El,
    footer: Option<El>,
    tokens: &ThemeTokens,
    on_close: impl Fn(&mut S) + Clone + 'static,
) -> El {
    dialog_shell_inner(
        &DialogConfig {
            key,
            width,
            header_title,
            show_close: true,
            enter_progress,
            viewport_size,
        },
        body,
        footer,
        tokens,
        on_close,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub fn confirm_dialog_view<S: 'static>(
    title: &str,
    message: &str,
    confirm_label: &'static str,
    danger: bool,
    pending: bool,
    error: Option<&str>,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
    on_cancel: impl Fn(&mut S) + Clone + 'static,
    on_confirm: impl Fn(&mut S) + 'static,
) -> El {
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .px(22.0)
        .pb(6.0)
        .gap(10.0)
        .child(lbl(message, 13.5, 400.0, 20.0, tokens.ink_soft).wrap_anywhere());
    if let Some(err) = error {
        body = body.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let confirm_btn = if danger {
        danger_button(confirm_label, pending, tokens, on_confirm)
    } else {
        primary_button(confirm_label, pending, tokens, on_confirm)
    };
    let cancel_btn = el()
        .role("button")
        .label("取消")
        .h(32.0)
        .px(14.0)
        .radius(RADIUS_MD)
        .fill(tokens.surface_muted)
        .center()
        .cursor(if pending { Cursor::Default } else { Cursor::Pointer })
        .hover_fill(tokens.soft_fill_hover)
        .on_press(on_cancel.clone())
        .child(lbl("取消", 13.0, 400.0, 14.0, tokens.ink));
    let footer = row()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(8.0)
        .child(el().grow(1.0))
        .child(cancel_btn)
        .child(confirm_btn);
    dialog_shell_inner(
        &DialogConfig {
            key: "confirm-dialog",
            width: 420.0,
            header_title: title,
            show_close: false,
            enter_progress,
            viewport_size,
        },
        body,
        Some(footer),
        tokens,
        on_cancel,
    )
}

pub fn protocol_picker_view<S: 'static>(
    value: ProviderApiProtocol,
    open: bool,
    tokens: &ThemeTokens,
    on_toggle: impl Fn(&mut S) + 'static,
    on_layout: impl Fn(&mut S, [f32; 4]) + 'static,
) -> El {
    row()
        .key("protocol-picker-trigger")
        .role("button")
        .expanded(open)
        .label("API 协议")
        .w_full()
        .h(32.0)
        .px(10.0)
        .radius(RADIUS_MD)
        .fill(tokens.canvas)
        .border(1.0, if open { tokens.accent } else { tokens.line_strong })
        .center_y()
        .cursor(Cursor::Pointer)
        .on_layout(move |s: &mut S, rect| on_layout(s, rect))
        .on_press(on_toggle)
        .child(lbl(provider_protocol_label(value), 13.0, 400.0, 16.0, tokens.ink))
        .child(el().grow(1.0))
        .child(
            el().size(14.0, 14.0)
                .center()
                .rotate(if open {
                    -std::f32::consts::FRAC_PI_2
                } else {
                    std::f32::consts::FRAC_PI_2
                })
                .rotate_motion(crate::ui::motion::smooth_anim())
                .child(lucide(&CHEVRON_RIGHT, 14.0, tokens.ink_faint)),
        )
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub(crate) fn protocol_picker_floating_menu<S: 'static>(
    value: ProviderApiProtocol,
    trigger_rect: Option<[f32; 4]>,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
    on_pick: impl Fn(&mut S, ProviderApiProtocol) + Clone + 'static,
) -> El {
    let menu_w = trigger_rect.map_or(220.0, |r| r[2].max(160.0));
    let mut menu = col().key("protocol-picker-menu").w(menu_w).px(5.0).py(5.0).gap(2.0);
    for proto in PROVIDER_PROTOCOL_LIST {
        let selected = proto == value;
        let pick = on_pick.clone();
        let mut opt = row()
            .role("option")
            .w_full()
            .h(34.0)
            .px(10.0)
            .radius(9.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(tokens.surface_hover)
            .on_press(move |s: &mut S| pick(s, proto))
            .child(lbl(
                provider_protocol_label(proto),
                13.0,
                if selected { 500.0 } else { 400.0 },
                16.0,
                tokens.ink,
            ))
            .child(el().grow(1.0));
        if selected {
            opt = opt.child(lucide(&CHECK, 15.0, tokens.accent));
        }
        menu = menu.child(opt);
    }
    let menu_h = PROVIDER_PROTOCOL_LIST.len() as f32 * 36.0 + 10.0;
    let (left, top) = match trigger_rect {
        Some(r) => {
            let l = r[0].clamp(8.0, (viewport_size.0 - menu_w - 8.0).max(8.0));
            let below = r[1] + r[3] + 4.0;
            let t = if below + menu_h > viewport_size.1 - 12.0 {
                (r[1] - menu_h - 4.0).max(8.0)
            } else {
                below
            };
            (l, t)
        }
        None => ((viewport_size.0 - menu_w) * 0.5, (viewport_size.1 - menu_h) * 0.5),
    };
    apply_shadows(menu.radius(14.0).fill(tokens.raised).border(1.0, tokens.line), &tokens.shadows.floating)
        .absolute(left, top)
        .transition(rune::Transition::opacity())
        .transition_motion(
            rune::Curve::tween(crate::ui::motion::DUR_MENU as f32, rune::Easing::EASE_OUT),
            rune::Curve::tween(crate::ui::motion::DUR_MENU as f32, rune::Easing::EASE_IN),
        )
}

pub(crate) fn model_config_error_alert<S: 'static>(
    title: &'static str,
    error: &str,
    tokens: &ThemeTokens,
    on_action: impl Fn(&mut S, SettingsAction) + 'static,
) -> El {
    col()
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .radius(16.0)
        .fill(tokens.surface_muted)
        .border(1.0, tokens.line)
        .child(lbl(title, 13.5, 600.0, 18.0, tokens.ink))
        .child(
            col().w_full().min_w(0.0).max_h(120.0).scroll(ScrollSpec { stick_bottom: false }).child(
                text(error)
                    .font(TextStyle::new(12.0, 400.0).mono().lh(17.0))
                    .color(tokens.ink_soft)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            ),
        )
        .child(secondary_button("重新读取", false, tokens, move |s: &mut S| {
            on_action(s, SettingsAction::RefreshModels);
        }))
}
