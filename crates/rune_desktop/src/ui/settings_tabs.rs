//! Settings sub-pages (Models, ProviderEditor, ModelEditor, ProtocolPicker, MCP, Skills,
//! Instructions) and reusable Dialog / ConfirmDialog shells.
//!
//! Mirrors `ManagePages.tsx`, `McpSettings.tsx`, `ProviderEditor.tsx`, `ModelEditor.tsx`,
//! `ProtocolPicker.tsx`, and `Dialog.tsx`.
//! Per `docs/decisions.md`, MCP setting cards never display approximate token counts.

use std::collections::BTreeSet;

use protocol::{
    McpConnectionState, McpTransportConfig, ModelConfigurationInput, ProviderApiProtocol, RedactedProvider,
    SkillMetadata,
};
use rune::{Color, Cursor, El, ScrollSpec, TextEdit, TextStyle, col, el, row, text};
use rune_kit::{Checkbox, Kit, TextArea, TextInput};

use crate::icons::{
    ARROW_LEFT, CHECK, CHEVRON_RIGHT, CIRCLE_CHECK, PLUS, REFRESH_CW, SEARCH, TRASH_2, X, lucide,
};
use crate::state::copy::workspace_name;
use crate::state::models::{
    PROVIDER_PROTOCOL_LIST, provider_protocol_label, provider_supports_thinking_toggle, reasoning_options_for,
};
use crate::state::workspace::workspace_key;
use crate::state::{AppStore, origin_save_provider};
use crate::theme::{
    RADIUS_LG, RADIUS_MD, RADIUS_MODAL, RADIUS_PILL, RADIUS_SM, ThemeTokens, apply_shadows, color_mix_srgb,
};

use super::file_panel::{code_view, markdown_document_view};
use super::settings::{
    McpFormState, McpTransportKind, ModelFormState, ProviderFormState, SettingsAction, SettingsUi,
    danger_button, field_col, format_model_summary, hline, lbl, primary_button, provider_is_busy,
    secondary_button, settings_card, text_btn,
};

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

fn chevron(expanded: bool, size: f32, color: Color) -> El {
    let angle = if expanded {
        std::f32::consts::FRAC_PI_2
    } else {
        0.0
    };
    el().size(size, size)
        .center()
        .rotate(angle)
        .rotate_motion(super::motion::smooth_anim())
        .child(lucide(&CHEVRON_RIGHT, size, color))
}

fn tab_pill<S: 'static>(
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

fn input_field<S: 'static>(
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

fn area_field<S: 'static>(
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

struct DialogConfig<'a> {
    key: &'static str,
    width: f32,
    header_title: &'a str,
    show_close: bool,
    enter_progress: f32,
    viewport_size: (f32, f32),
}

fn dialog_shell_inner<S: 'static>(
    cfg: DialogConfig<'_>,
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
    let modal = super::motion::apply_modal_enter(modal, cfg.enter_progress);
    let scrim_alpha = (71.0 * super::motion::backdrop_alpha(cfg.enter_progress)).round() as u8;
    el().key(cfg.key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::srgba_u8(20, 20, 30, scrim_alpha))
        .backdrop_blur(rune::BackdropBlur::new(3.0))
        .center()
        .modal(true, on_close)
        .child(modal)
}

#[allow(clippy::too_many_arguments)]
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
        DialogConfig {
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

#[allow(clippy::too_many_arguments)]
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
        DialogConfig {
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
                .rotate_motion(super::motion::smooth_anim())
                .child(lucide(&CHEVRON_RIGHT, 14.0, tokens.ink_faint)),
        )
}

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
            rune::Curve::tween(super::motion::DUR_MENU as f32, rune::Easing::EASE_OUT),
            rune::Curve::tween(super::motion::DUR_MENU as f32, rune::Easing::EASE_IN),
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
            on_action(s, SettingsAction::RefreshModels)
        }))
}

pub(crate) fn models_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let catalog = store.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let providers = catalog.map_or(&[][..], |c| c.providers.as_slice());
    let unreadable = catalog.is_some_and(|c| c.error.is_some() && providers.is_empty());
    let busy = store
        .pending_actions
        .iter()
        .any(|k| k.starts_with("model.saveProvider:") || k.starts_with("model.removeProvider:"));
    let mut rows = Vec::new();
    for p in providers {
        let expanded = ui
            .provider_editor
            .as_ref()
            .is_some_and(|e| !e.is_new && e.original_id.as_deref() == Some(p.provider_id.as_str()));
        rows.push(provider_row_view(
            p,
            expanded,
            busy,
            store,
            tokens,
            kit,
            ui,
            on_action.clone(),
            on_ui.clone(),
        ));
    }
    if let Some(ref form) = ui.provider_editor.as_ref().filter(|e| e.is_new) {
        rows.push(provider_editor_view(form, store, tokens, kit, ui, on_action.clone(), on_ui));
    } else {
        let add = on_action.clone();
        rows.push(
            el().role("button")
                .w_full()
                .min_h(48.0)
                .px(14.0)
                .center_y()
                .cursor(if unreadable || busy {
                    Cursor::Default
                } else {
                    Cursor::Pointer
                })
                .hover_fill(tokens.surface_hover)
                .opacity(if unreadable || busy { 0.45 } else { 1.0 })
                .on_press(move |s: &mut S| {
                    if !unreadable && !busy {
                        add(s, SettingsAction::OpenNewProvider);
                    }
                })
                .child(lbl("添加提供方", 13.5, 400.0, 18.0, tokens.accent_ink)),
        );
    }
    let mut content = col().w_full().gap(16.0);
    if ui.provider_editor.is_none()
        && let Some(err) = catalog.and_then(|c| c.error.as_deref())
    {
        content = content.child(model_config_error_alert(
            if unreadable {
                "无法读取模型配置"
            } else {
                "默认模型不可用"
            },
            err,
            tokens,
            on_action,
        ));
    }
    page_frame("模型", None, content.child(settings_card(rows, tokens)), tokens)
}

#[allow(clippy::too_many_arguments)]
fn provider_row_view<S: 'static>(
    p: &RedactedProvider,
    expanded: bool,
    busy: bool,
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let title = p.display_name.as_deref().unwrap_or(&p.provider_id);
    let sub =
        format!("{} · {} 个模型 · {}", provider_protocol_label(p.api_protocol), p.models.len(), p.base_url);
    let (pid, act_t) = (p.provider_id.clone(), on_action.clone());
    let mut toggle = row()
        .role("button")
        .expanded(expanded)
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(12.0)
        .radius(12.0)
        .center_y()
        .cursor(if busy { Cursor::Default } else { Cursor::Pointer })
        .hover_fill(tokens.surface_hover)
        .on_press(move |s: &mut S| {
            if !busy {
                act_t(s, SettingsAction::ToggleProvider(pid.clone()));
            }
        })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(lbl(title, 13.5, 500.0, 18.0, tokens.ink).truncate())
                .child(lbl(sub, 12.0, 400.0, 16.0, tokens.ink_faint).truncate()),
        );
    if !p.credential_configured {
        toggle = toggle.child(lbl("未设密钥", 12.0, 400.0, 16.0, tokens.ink_faint));
    }
    let mut head = row().w_full().px(8.0).py(4.0).gap(6.0).center_y().child(toggle.child(chevron(
        expanded,
        16.0,
        tokens.ink_faint,
    )));
    if expanded {
        let (rm, rm_act) = (p.clone(), on_action.clone());
        head = head.child(
            el().role("button")
                .label("删除提供方")
                .size(28.0, 28.0)
                .radius(RADIUS_SM)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.danger_soft)
                .on_press(move |s: &mut S| rm_act(s, SettingsAction::RequestRemoveProvider(rm.clone())))
                .child(lucide(&TRASH_2, 14.5, tokens.danger)),
        );
    }
    let body = if expanded && let Some(ref form) = ui.provider_editor {
        provider_editor_view(form, store, tokens, kit, ui, on_action, on_ui)
    } else {
        el()
    };
    col().w_full().min_w(0.0).child(head).child(
        col()
            .key(format!("provider-body-{}", p.provider_id))
            .w_full()
            .min_w(0.0)
            .clip_soft(0.0)
            .animated_height_auto(expanded, super::motion::disclosure_anim())
            .child(body),
    )
}

fn provider_editor_view<S: 'static>(
    form: &ProviderFormState,
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let busy = provider_is_busy(store, form.active_id());
    let save_err = store.action_errors.get(&origin_save_provider(form.active_id()));
    let (l_id, l_url, l_name, l_key) = (on_ui.clone(), on_ui.clone(), on_ui.clone(), on_ui);
    let mut box_el = col().w_full().px(18.0).pt(4.0).pb(18.0).gap(12.0);
    if form.is_new {
        box_el = box_el.child(input_field(
            "提供方 ID",
            &form.provider_id,
            "",
            false,
            busy,
            tokens,
            kit,
            move |s| l_id(s).provider_editor.as_mut().map(|p| &mut p.provider_id),
        ));
    }
    let (tp, pp) = (on_action.clone(), on_action.clone());
    box_el = box_el
        .child(input_field("API 地址", &form.base_url, "", false, busy, tokens, kit, move |s| {
            l_url(s).provider_editor.as_mut().map(|p| &mut p.base_url)
        }))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    input_field("显示名称", &form.display_name, "", false, busy, tokens, kit, move |s| {
                        l_name(s).provider_editor.as_mut().map(|p| &mut p.display_name)
                    })
                    .grow(1.0),
                )
                .child(
                    field_col(
                        "API 协议",
                        protocol_picker_view(
                            form.protocol,
                            ui.protocol_picker_open,
                            tokens,
                            move |s| tp(s, SettingsAction::ToggleProtocolPicker),
                            move |s, rect| pp(s, SettingsAction::ProtocolTriggerLayout(rect)),
                        ),
                        tokens,
                    )
                    .grow(1.0),
                ),
        )
        .child(input_field(
            "API 密钥",
            &form.api_key,
            if form.credential_configured {
                "已配置，留空保持不变"
            } else {
                "输入 API Key"
            },
            true,
            busy,
            tokens,
            kit,
            move |s| l_key(s).provider_editor.as_mut().map(|p| &mut p.api_key),
        ));

    let can_disc = !form.fetching && !form.base_url.text.trim().is_empty();
    let d_act = on_action.clone();
    let mut catalog = col().w_full().pt(12.0).gap(6.0).child(hline(tokens.line)).child(
        row()
            .w_full()
            .center_y()
            .child(lbl("模型目录", 13.0, 600.0, 18.0, tokens.ink))
            .child(el().grow(1.0))
            .child(text_btn(
                if form.fetching {
                    "获取中…"
                } else {
                    "获取模型"
                },
                tokens.accent_ink,
                tokens.soft_fill,
                !can_disc,
                move |s| d_act(s, SettingsAction::DiscoverModels),
            )),
    );
    if form.models.is_empty() {
        catalog = catalog.child(lbl("尚无模型。", 13.0, 400.0, 18.0, tokens.ink_faint));
    } else {
        for (idx, m) in form.models.iter().enumerate() {
            let (e_act, r_act) = (on_action.clone(), on_action.clone());
            catalog = catalog.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .min_h(36.0)
                    .pl(10.0)
                    .pr(4.0)
                    .gap(8.0)
                    .radius(10.0)
                    .center_y()
                    .hover_fill(tokens.fill_hover)
                    .child(lbl(&m.model_id, 13.0, 400.0, 18.0, tokens.ink).max_w(240.0).min_w(0.0).truncate())
                    .child(
                        lbl(format_model_summary(m), 12.0, 400.0, 16.0, tokens.ink_faint)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(text_btn("编辑", tokens.ink_soft, tokens.soft_fill, busy, move |s| {
                        e_act(s, SettingsAction::EditModel(idx))
                    }))
                    .child(
                        el().role("button")
                            .label("删除模型")
                            .size(26.0, 26.0)
                            .shrink_by(0.0)
                            .radius(RADIUS_SM)
                            .center()
                            .cursor(if busy { Cursor::Default } else { Cursor::Pointer })
                            .opacity(if busy { 0.45 } else { 1.0 })
                            .hover_fill(tokens.danger_soft)
                            .on_press(move |s: &mut S| {
                                if !busy {
                                    r_act(s, SettingsAction::RemoveModel(idx));
                                }
                            })
                            .child(lucide(&X, 14.0, tokens.danger)),
                    ),
            );
            if !provider_supports_thinking_toggle(form.protocol)
                && m.reasoning_variants.as_ref().is_some_and(|v| v.iter().any(|x| x == "on"))
            {
                catalog = catalog.child(
                    col().w_full().min_w(0.0).pl(10.0).child(
                        lbl(
                            format!(
                                "{} 须选择具体思考档位，不支持 on 开关。",
                                provider_protocol_label(form.protocol)
                            ),
                            12.0,
                            400.0,
                            16.0,
                            tokens.danger_ink,
                        )
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                    ),
                );
            }
        }
    }
    let add_m = on_action.clone();
    box_el = box_el.child(
        catalog.child(
            row()
                .role("button")
                .h(32.0)
                .px(10.0)
                .gap(4.0)
                .radius(9.0)
                .center_y()
                .cursor(if busy { Cursor::Default } else { Cursor::Pointer })
                .opacity(if busy { 0.45 } else { 1.0 })
                .hover_fill(tokens.accent_soft)
                .on_press(move |s: &mut S| {
                    if !busy {
                        add_m(s, SettingsAction::OpenNewModel);
                    }
                })
                .child(lucide(&PLUS, 14.0, tokens.accent_ink))
                .child(lbl("添加模型", 13.0, 400.0, 16.0, tokens.accent_ink)),
        ),
    );
    if let Some(err) = form.failure.as_deref().or(save_err.map(String::as_str)) {
        box_el = box_el.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let (c_act, s_act) = (on_action.clone(), on_action);
    box_el.child(
        row()
            .w_full()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(secondary_button("取消", busy, tokens, move |s| {
                c_act(s, SettingsAction::CloseProviderEditor)
            }))
            .child(primary_button(
                if busy { "保存中…" } else { "保存配置" },
                busy,
                tokens,
                move |s| s_act(s, SettingsAction::SaveProvider),
            )),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn model_editor_dialog<S: 'static>(
    form: &ModelFormState,
    protocol: ProviderApiProtocol,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
    kit: &Kit,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let can_save = !form.model_id.text.trim().is_empty()
        && !form.context_text.text.trim().is_empty()
        && !form.output_text.text.trim().is_empty();
    let mut chips = row().w_full().gap(6.0).flex_wrap();
    for opt in reasoning_options_for(Some(&form.reasoning_variants), protocol) {
        let active = form.reasoning_variants.iter().any(|v| v == &opt);
        let (val, act) = (opt.clone(), on_action.clone());
        chips = chips.child(
            el().role("button")
                .h(30.0)
                .px(12.0)
                .radius(RADIUS_PILL)
                .fill(if active { tokens.accent } else { tokens.card })
                .border(1.0, if active { tokens.accent } else { tokens.line_strong })
                .center()
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut S| act(s, SettingsAction::ToggleModelReasoning(val.clone())))
                .child(lbl(opt, 13.0, 400.0, 14.0, if active { tokens.ink_on_accent } else { tokens.ink })),
        );
    }
    let (li, lc, lo) = (on_ui.clone(), on_ui.clone(), on_ui);
    let mut body = col()
        .w_full()
        .px(24.0)
        .py(8.0)
        .gap(14.0)
        .child(input_field("模型 ID", &form.model_id, "", false, false, tokens, kit, move |s| {
            li(s).model_editor.as_mut().map(|m| &mut m.model_id)
        }))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    input_field(
                        "上下文窗口",
                        &form.context_text,
                        "200K",
                        false,
                        false,
                        tokens,
                        kit,
                        move |s| lc(s).model_editor.as_mut().map(|m| &mut m.context_text),
                    )
                    .grow(1.0),
                )
                .child(
                    input_field(
                        "最大输出",
                        &form.output_text,
                        "16K",
                        false,
                        false,
                        tokens,
                        kit,
                        move |s| lo(s).model_editor.as_mut().map(|m| &mut m.output_text),
                    )
                    .grow(1.0),
                ),
        )
        .child(field_col("推理强度", chips, tokens));
    if let Some(ref err) = form.error {
        body = body.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let body_max_h = (560.0_f32.min((viewport_size.1 - 48.0).max(240.0)) - 120.0).max(140.0);
    let (cl, ca, ok) = (on_action.clone(), on_action.clone(), on_action);
    let footer = row()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(8.0)
        .child(el().grow(1.0))
        .child(secondary_button("取消", false, tokens, move |s| {
            ca(s, SettingsAction::CloseModelEditor)
        }))
        .child(primary_button("确定", !can_save, tokens, move |s| {
            ok(s, SettingsAction::ConfirmModelEditor)
        }));
    dialog_shell(
        "model-editor-dialog",
        520.0,
        if form.index.is_none() {
            "添加模型"
        } else {
            "编辑模型"
        },
        enter_progress,
        viewport_size,
        body.max_h(body_max_h).scroll(ScrollSpec { stick_bottom: false }),
        Some(footer),
        tokens,
        move |s| cl(s, SettingsAction::CloseModelEditor),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn discovered_models_dialog<S: 'static>(
    candidates: &[String],
    picked: &BTreeSet<String>,
    existing: &[ModelConfigurationInput],
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
    kit: &Kit,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let mut list = col().w_full().min_w(0.0).px(24.0).py(8.0).gap(6.0);
    for id in candidates {
        let checked = picked.contains(id);
        let (val, act) = (id.clone(), on_action.clone());
        let mut r = row()
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(10.0)
            .gap(12.0)
            .radius(14.0)
            .fill(if checked { tokens.accent_soft } else { tokens.card })
            .border(1.0, if checked { tokens.accent } else { tokens.line })
            .center_y()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| act(s, SettingsAction::ToggleDiscoveredModel(val.clone())))
            .child(Checkbox::new(checked).build(kit))
            .child(lbl(id, 13.0, 500.0, 18.0, tokens.ink).grow(1.0).min_w(0.0).truncate());
        if existing.iter().any(|m| m.model_id.trim() == id) {
            r = r.child(lbl("已添加", 12.0, 400.0, 16.0, tokens.accent_ink).shrink_by(0.0));
        }
        list = list.child(r);
    }
    let list_max_h = (560.0_f32.min((viewport_size.1 - 48.0).max(240.0)) - 120.0).max(140.0);
    let (cl, ca, ok) = (on_action.clone(), on_action.clone(), on_action);
    let footer = row()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(8.0)
        .child(el().grow(1.0))
        .child(secondary_button("取消", false, tokens, move |s| {
            ca(s, SettingsAction::CloseDiscoveredModels)
        }))
        .child(primary_button("添加模型", picked.is_empty(), tokens, move |s| {
            ok(s, SettingsAction::AdoptDiscoveredModels)
        }));
    dialog_shell(
        "discovered-models-dialog",
        520.0,
        "选择可用模型",
        enter_progress,
        viewport_size,
        list.max_h(list_max_h).scroll(ScrollSpec { stick_bottom: false }),
        Some(footer),
        tokens,
        move |s| cl(s, SettingsAction::CloseDiscoveredModels),
    )
}

pub(crate) fn mcp_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let servers = store
        .active_workspace()
        .and_then(|r| store.mcp_servers.get(&Some(workspace_key(r))))
        .or_else(|| store.mcp_servers.get(&None))
        .map_or(&[][..], Vec::as_slice);
    let mut rows = Vec::new();
    for state in servers {
        let srv = &state.server;
        let open = ui.mcp_expanded_id.as_deref() == Some(srv.server_id.as_str());
        let (tl, ep) = match &srv.transport {
            McpTransportConfig::Stdio { command, args, .. } => {
                ("stdio", format!("{command} {}", args.join(" ")).trim().to_owned())
            }
            McpTransportConfig::Http { url, .. } => ("HTTP", url.clone()),
        };
        // Per docs/decisions.md: MCP settings cards show tool count only, never approximate tokens.
        let (sl, sc) = match &state.connection {
            McpConnectionState::NotConnected => ("尚未连接".into(), tokens.ink_faint),
            McpConnectionState::Connecting => ("连接中…".into(), tokens.warning),
            McpConnectionState::Connected { tools } => (format!("{} 个工具", tools.len()), tokens.positive),
            McpConnectionState::Failed { .. } => ("连接失败".into(), tokens.danger_ink),
        };
        let (sid, t_act) = (srv.server_id.clone(), on_action.clone());
        let mut head = row().w_full().px(8.0).py(4.0).gap(6.0).center_y().child(
            row()
                .role("button")
                .expanded(open)
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .py(8.0)
                .gap(12.0)
                .radius(12.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.surface_hover)
                .on_press(move |s: &mut S| t_act(s, SettingsAction::ToggleMcpServer(sid.clone())))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(lbl(&srv.server_id, 13.5, 500.0, 18.0, tokens.ink).truncate())
                        .child(
                            text(format!("{tl} · {ep}"))
                                .font(TextStyle::new(11.5, 400.0).mono())
                                .color(tokens.ink_faint)
                                .truncate(),
                        ),
                )
                .child(lbl(sl, 12.0, 400.0, 16.0, sc))
                .child(chevron(open, 15.0, tokens.ink_faint)),
        );
        if open {
            let (e_srv, r_srv, e_act, r_act) =
                (srv.clone(), srv.clone(), on_action.clone(), on_action.clone());
            head = head
                .child(text_btn("编辑", tokens.ink_soft, tokens.soft_fill, false, move |s| {
                    e_act(s, SettingsAction::EditMcp(e_srv.clone()))
                }))
                .child(text_btn("删除", tokens.danger_ink, tokens.danger_soft, false, move |s| {
                    r_act(s, SettingsAction::RequestRemoveMcp(r_srv.clone()))
                }));
        }
        let mut item = col().w_full().child(head);
        let detail_opt = match &state.connection {
            McpConnectionState::Failed { error } => {
                let (rid, ract) = (srv.server_id.clone(), on_action.clone());
                Some(
                    col().w_full().child(hline(tokens.line)).child(
                        col()
                            .w_full()
                            .px(14.0)
                            .py(12.0)
                            .gap(10.0)
                            .child(lbl(error, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere())
                            .child(secondary_button(
                                "重试连接",
                                ui.mcp_busy || ui.mcp_loading,
                                tokens,
                                move |s| ract(s, SettingsAction::ReconnectMcp(rid.clone())),
                            )),
                    ),
                )
            }
            McpConnectionState::Connected { tools } if !tools.is_empty() => {
                let mut tl_el = col().w_full().px(14.0).py(6.0);
                for (idx, tool) in tools.iter().enumerate() {
                    if idx > 0 {
                        tl_el = tl_el.child(hline(tokens.line));
                    }
                    let mut t = col().w_full().min_w(0.0).py(7.0).gap(3.0).child(
                        text(&tool.name)
                            .font(TextStyle::new(12.0, 500.0).mono())
                            .color(tokens.ink)
                            .wrap_anywhere(),
                    );
                    if !tool.description.is_empty() {
                        t = t.child(
                            lbl(&tool.description, 12.0, 400.0, 17.0, tokens.ink_soft).wrap_anywhere(),
                        );
                    }
                    tl_el = tl_el.child(t);
                }
                Some(col().w_full().child(hline(tokens.line)).child(tl_el))
            }
            _ => None,
        };
        if let Some(detail) = detail_opt {
            item = item.child(
                el().key(format!("mcp-body-{}", srv.server_id))
                    .w_full()
                    .animated_height_auto(open, super::motion::smooth_anim())
                    .child(detail),
            );
        }
        rows.push(item);
    }
    let add = on_action.clone();
    rows.push(
        el().role("button")
            .w_full()
            .min_h(48.0)
            .px(14.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(tokens.surface_hover)
            .on_press(move |s: &mut S| add(s, SettingsAction::OpenNewMcp))
            .child(lbl("添加 MCP", 13.5, 400.0, 18.0, tokens.accent_ink)),
    );
    let mut content = col().w_full().gap(12.0);
    if let Some(ref err) = ui.mcp_error {
        content = content.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).grow(1.0).min_w(0.0).wrap_anywhere())
                .child(
                    text_btn("重新读取", tokens.accent_ink, tokens.soft_fill, false, move |s| {
                        on_action(s, SettingsAction::RetryLoadMcp)
                    })
                    .shrink_by(0.0),
                ),
        );
    }
    page_frame("MCP", None, content.child(settings_card(rows, tokens)), tokens)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mcp_editor_dialog<S: 'static>(
    form: &McpFormState,
    busy: bool,
    mutation_error: Option<&str>,
    enter_progress: f32,
    viewport_size: (f32, f32),
    tokens: &ThemeTokens,
    kit: &Kit,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let (li, la, lb) = (on_ui.clone(), on_action.clone(), on_action.clone());
    let mut f = col()
        .w_full()
        .px(24.0)
        .py(8.0)
        .gap(12.0)
        .child(input_field("名称", &form.server_id, "", false, !form.is_new, tokens, kit, move |s| {
            li(s).mcp_editor.as_mut().map(|m| &mut m.server_id)
        }))
        .child(field_col(
            "连接方式",
            row()
                .px(2.0)
                .py(2.0)
                .radius(9.0)
                .fill(tokens.surface_muted)
                .gap(2.0)
                .child(tab_pill(
                    "本地进程（stdio）".into(),
                    form.transport_kind == McpTransportKind::Stdio,
                    tokens,
                    move |s| la(s, SettingsAction::SetMcpTransportKind(McpTransportKind::Stdio)),
                ))
                .child(tab_pill(
                    "远程服务（HTTP）".into(),
                    form.transport_kind == McpTransportKind::Http,
                    tokens,
                    move |s| lb(s, SettingsAction::SetMcpTransportKind(McpTransportKind::Http)),
                )),
            tokens,
        ));
    match form.transport_kind {
        McpTransportKind::Stdio => {
            let (l1, l2, l3, l4) = (on_ui.clone(), on_ui.clone(), on_ui.clone(), on_ui.clone());
            f = f
                .child(input_field("命令", &form.command, "", false, false, tokens, kit, move |s| {
                    l1(s).mcp_editor.as_mut().map(|m| &mut m.command)
                }))
                .child(area_field("参数 (JSON 数组)", &form.args_json, 64.0, tokens, kit, move |s| {
                    l2(s).mcp_editor.as_mut().map(|m| &mut m.args_json)
                }))
                .child(input_field(
                    "工作目录",
                    &form.cwd,
                    "默认使用项目目录",
                    false,
                    false,
                    tokens,
                    kit,
                    move |s| l3(s).mcp_editor.as_mut().map(|m| &mut m.cwd),
                ))
                .child(area_field("环境变量 (JSON)", &form.env_json, 64.0, tokens, kit, move |s| {
                    l4(s).mcp_editor.as_mut().map(|m| &mut m.env_json)
                }));
        }
        McpTransportKind::Http => {
            let (l1, l2) = (on_ui.clone(), on_ui.clone());
            f = f
                .child(input_field("服务地址", &form.url, "", false, false, tokens, kit, move |s| {
                    l1(s).mcp_editor.as_mut().map(|m| &mut m.url)
                }))
                .child(area_field("请求头 (JSON)", &form.headers_json, 68.0, tokens, kit, move |s| {
                    l2(s).mcp_editor.as_mut().map(|m| &mut m.headers_json)
                }));
        }
    }
    let (ls, lt) = (on_ui.clone(), on_ui);
    f = f.child(
        row()
            .w_full()
            .gap(14.0)
            .child(
                input_field(
                    "连接超时（秒）",
                    &form.startup_timeout,
                    "",
                    false,
                    false,
                    tokens,
                    kit,
                    move |s| ls(s).mcp_editor.as_mut().map(|m| &mut m.startup_timeout),
                )
                .grow(1.0),
            )
            .child(
                input_field(
                    "调用超时（秒）",
                    &form.tool_timeout,
                    "",
                    false,
                    false,
                    tokens,
                    kit,
                    move |s| lt(s).mcp_editor.as_mut().map(|m| &mut m.tool_timeout),
                )
                .grow(1.0),
            ),
    );
    if let Some(err) = form.error.as_deref().or(mutation_error) {
        f = f.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let form_max_h = (560.0_f32.min((viewport_size.1 - 48.0).max(240.0)) - 120.0).max(140.0);
    let (cl, ca, ok) = (on_action.clone(), on_action.clone(), on_action);
    let footer = row()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(8.0)
        .child(el().grow(1.0))
        .child(secondary_button("取消", busy, tokens, move |s| ca(s, SettingsAction::CloseMcpEditor)))
        .child(primary_button(if busy { "保存中…" } else { "保存" }, busy, tokens, move |s| {
            ok(s, SettingsAction::SaveMcp)
        }));
    dialog_shell(
        "mcp-editor-dialog",
        520.0,
        if form.is_new { "添加 MCP" } else { "编辑 MCP" },
        enter_progress,
        viewport_size,
        f.max_h(form_max_h).scroll(ScrollSpec { stick_bottom: false }),
        Some(footer),
        tokens,
        move |s| cl(s, SettingsAction::CloseMcpEditor),
    )
}

pub(crate) fn skills_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let root = store
        .active_workspace()
        .map(str::to_owned)
        .or_else(|| store.workspaces().first().map(|w| w.root.clone()));
    if let Some(ref skill) = ui.selected_skill {
        return skill_detail_view(skill, root.as_deref(), store, tokens, kit, ui, on_action);
    }
    let catalog = root.as_deref().and_then(|r| store.skills.get(r, std::time::Instant::now()));
    let skill_loading = ui.skill_loading;
    let r_act = on_action.clone();
    let refresh_btn = el()
        .role("button")
        .label("刷新 Skills 列表")
        .size(32.0, 32.0)
        .radius(9.0)
        .fill(tokens.card)
        .border(1.0, tokens.line_strong)
        .center()
        .cursor(if skill_loading {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .opacity(if skill_loading { 0.5 } else { 1.0 })
        .hover_fill(tokens.fill_subtle)
        .on_press(move |s: &mut S| {
            if !skill_loading {
                r_act(s, SettingsAction::RefreshSkills);
            }
        })
        .child(if skill_loading {
            el().size(15.0, 15.0)
                .center()
                .rotate(ui.skill_spin_sec / 0.8 * std::f32::consts::TAU)
                .child(lucide(&REFRESH_CW, 15.0, tokens.ink_soft))
        } else {
            lucide(&REFRESH_CW, 15.0, tokens.ink_soft)
        });
    let (skills, diagnostics) = (
        catalog.map_or(&[][..], |c| c.skills.as_slice()),
        catalog.map_or(&[][..], |c| c.diagnostics.as_slice()),
    );
    let mut content = col().w_full().gap(12.0);
    if !skills.is_empty() {
        content = content.child(
            row()
                .w_full()
                .h(36.0)
                .px(12.0)
                .gap(8.0)
                .radius(RADIUS_LG)
                .fill(tokens.card)
                .border(1.0, tokens.line_strong)
                .center_y()
                .child(lucide(&SEARCH, 14.0, tokens.ink_faint))
                .child(
                    TextInput::new(&ui.skill_search)
                        .label("搜索 Skills")
                        .plain()
                        .placeholder(format!("搜索 {} 个技能…", skills.len()))
                        .on_edit_opt(move |s: &mut S| Some(&mut on_ui(s).skill_search))
                        .build(kit)
                        .grow(1.0),
                ),
        );
    }
    if let Some(ref err) = ui.skill_error {
        content = content.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    if !diagnostics.is_empty() {
        let mut dbox = col()
            .w_full()
            .px(12.0)
            .py(12.0)
            .gap(4.0)
            .radius(RADIUS_LG)
            .fill(tokens.danger_soft)
            .border(1.0, color_mix_srgb(tokens.danger, Color::TRANSPARENT, 0.24))
            .child(lbl(
                format!("部分技能未能加载（{}）", diagnostics.len()),
                12.5,
                600.0,
                17.0,
                tokens.danger_ink,
            ));
        for d in diagnostics {
            dbox = dbox.child(lbl(d, 12.0, 400.0, 16.0, tokens.danger_ink).wrap_anywhere());
        }
        content = content.child(dbox);
    }
    let q = ui.skill_search.text.trim().to_ascii_lowercase();
    let filtered: Vec<&SkillMetadata> = skills
        .iter()
        .filter(|sk| {
            q.is_empty()
                || sk.name.to_ascii_lowercase().contains(&q)
                || sk.description.to_ascii_lowercase().contains(&q)
        })
        .collect();
    if ui.skill_loading && catalog.is_none() {
        content = content.child(lbl("读取中…", 12.5, 400.0, 17.0, tokens.ink_faint));
    } else if skills.is_empty() {
        content = content.child(lbl("没有可用的 Skills", 12.5, 400.0, 17.0, tokens.ink_faint));
    } else if filtered.is_empty() {
        content = content.child(lbl("没有匹配的 Skills", 12.5, 400.0, 17.0, tokens.ink_faint));
    } else {
        let mut list = col().w_full().px(4.0).py(4.0).gap(1.0);
        for sk in filtered {
            let (sk_c, o_act) = (sk.clone(), on_action.clone());
            let mut hline_row = row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(lbl(&sk.name, 13.5, 500.0, 19.0, tokens.ink).min_w(0.0).truncate());
            let scope = match (sk.user_invocable, sk.disable_model_invocation) {
                (false, true) => Some("不可调用"),
                (false, false) => Some("仅模型"),
                (true, true) => Some("仅手动"),
                (true, false) => None,
            };
            if let Some(tag) = scope {
                hline_row = hline_row.child(
                    el().px(6.0)
                        .py(1.0)
                        .shrink_by(0.0)
                        .radius(RADIUS_PILL)
                        .fill(tokens.soft_fill)
                        .child(lbl(tag, 11.0, 400.0, 14.0, tokens.ink_faint)),
                );
            }
            list = list.child(
                row()
                    .role("button")
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(10.0)
                    .gap(12.0)
                    .radius(RADIUS_LG)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(tokens.soft_fill)
                    .on_press(move |s: &mut S| o_act(s, SettingsAction::SelectSkill(sk_c.clone())))
                    .child(
                        col().grow(1.0).min_w(0.0).gap(2.0).child(hline_row).child(
                            lbl(&sk.description, 12.5, 400.0, 18.0, tokens.ink_faint)
                                .wrap_anywhere()
                                .max_lines(2),
                        ),
                    )
                    .child(lucide(&CHEVRON_RIGHT, 14.0, tokens.ink_faint)),
            );
        }
        content = content.child(settings_card(vec![list], tokens));
    }
    page_frame("Skills", Some(refresh_btn), content, tokens)
}

fn skill_detail_view<S: 'static>(
    skill: &SkillMetadata,
    root: Option<&str>,
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let norm = crate::state::workspace::normalize_path(&skill.path);
    let doc = store
        .open_documents
        .get(&norm)
        .or_else(|| root.and_then(|r| store.open_documents.get(&format!("{}\0{norm}", workspace_key(r)))));
    let (b_act, t_act) = (on_action.clone(), on_action.clone());
    let mut nav = row()
        .w_full()
        .pr(36.0)
        .pb(10.0)
        .center_y()
        .child(
            row()
                .role("button")
                .gap(5.0)
                .px(8.0)
                .h(28.0)
                .radius(RADIUS_SM)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(tokens.soft_fill)
                .on_press(move |s: &mut S| b_act(s, SettingsAction::BackToSkills))
                .child(lucide(&ARROW_LEFT, 14.0, tokens.ink_soft))
                .child(lbl("返回 Skills", 13.0, 400.0, 16.0, tokens.ink_soft)),
        )
        .child(el().grow(1.0));
    if doc.is_some() {
        nav = nav.child(text_btn(
            if ui.skill_show_source { "预览" } else { "源码" },
            tokens.ink_soft,
            tokens.soft_fill,
            false,
            move |s| t_act(s, SettingsAction::ToggleSkillSource),
        ));
    }
    let mut page = col().w_full().min_w(0.0).gap(8.0).child(nav).child(
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .pb(6.0)
            .child(lbl(&skill.name, 18.0, 600.0, 24.0, tokens.ink).wrap_anywhere())
            .child(
                text(doc.map_or(skill.path.as_str(), |d| d.path.as_str()))
                    .font(TextStyle::new(11.5, 400.0).mono())
                    .color(tokens.ink_soft)
                    .wrap_anywhere(),
            ),
    );
    if let Some(d) = doc {
        let body = if ui.skill_show_source {
            code_view(&d.content, "markdown", tokens, kit)
        } else {
            markdown_document_view(&d.content, true, tokens, kit)
        };
        page = page.child(el().w_full().min_w(0.0).scroll_x().child(body));
    } else if let Some(ref err) = ui.skill_error {
        page = page.child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).grow(1.0).min_w(0.0).wrap_anywhere())
                .child(
                    text_btn("重试", tokens.accent_ink, tokens.soft_fill, false, move |s| {
                        on_action(s, SettingsAction::RetrySkillDetail)
                    })
                    .shrink_by(0.0),
                ),
        );
    } else {
        page = page.child(lbl("读取中…", 12.5, 400.0, 17.0, tokens.ink_faint));
    }
    super::motion::apply_slide_x_enter(page, ui.skill_detail_enter.progress(), 14.0)
}

pub(crate) fn instructions_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let g_act = on_action.clone();
    let mut tabs = row()
        .self_start()
        .max_w_full()
        .scroll_x()
        .px(2.0)
        .py(2.0)
        .radius(RADIUS_LG)
        .fill(tokens.fill)
        .gap(2.0)
        .child(tab_pill("全局".into(), ui.instructions_target.is_none(), tokens, move |s| {
            g_act(s, SettingsAction::SelectInstructionsTarget(None))
        }));
    for ws in store.workspaces() {
        let key = workspace_key(&ws.root);
        let raw_root = ws.root.clone();
        let active = ui.instructions_target.as_deref().map(workspace_key).as_deref() == Some(key.as_str());
        let act = on_action.clone();
        tabs = tabs.child(tab_pill(workspace_name(ws), active, tokens, move |s| {
            act(s, SettingsAction::SelectInstructionsTarget(Some(raw_root.clone())))
        }));
    }
    let lookup = ui.instructions_target.as_deref().map(workspace_key);
    let dkey = lookup.clone().unwrap_or_else(|| "global".into());
    let saved = store.instructions.get(&lookup);
    let fallback = TextEdit::new(saved.map_or("", |d| d.content.as_str()));
    let draft = ui.instructions_drafts.get(&dkey).unwrap_or(&fallback);
    let dirty = saved.is_some_and(|d| draft.text != d.content);
    let dkey_e = dkey;
    let editor = TextArea::new(draft)
        .label("自定义指令内容")
        .plain()
        .return_inserts_newline(true)
        .disabled(saved.is_none() || ui.instructions_loading)
        .rows(20)
        .max_height(340.0)
        .scroll_bar(true)
        .on_edit_opt(move |s: &mut S| on_ui(s).instructions_drafts.get_mut(&dkey_e))
        .build(kit)
        .w_full();

    let mut status = row().gap(6.0).center_y();
    if ui.instructions_saved {
        status = status.child(lucide(&CIRCLE_CHECK, 14.0, tokens.positive)).child(lbl(
            "保存成功",
            12.0,
            400.0,
            16.0,
            tokens.positive,
        ));
    } else if ui.instructions_loading {
        status = status.child(lbl("读取中…", 12.0, 400.0, 16.0, tokens.ink_faint));
    } else if dirty {
        status = status.child(lbl("有未保存修改", 12.0, 400.0, 16.0, tokens.ink_faint));
    }
    let inst_path = saved.map_or(
        if ui.instructions_loading {
            "读取中…"
        } else {
            "—"
        },
        |d| d.path.as_str(),
    );
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .min_h(36.0)
                .px(14.0)
                .py(8.0)
                .fill(tokens.fill_subtle)
                .center_y()
                .child(
                    text(inst_path)
                        .font(TextStyle::new(11.5, 400.0).mono())
                        .color(tokens.ink_soft)
                        .help(saved.map_or("", |d| d.path.as_str()))
                        .truncate(),
                ),
        )
        .child(hline(tokens.line));
    if let Some(ref err) = ui.instructions_error {
        card =
            card.child(
                col().w_full().min_w(0.0).px(14.0).pt(10.0).child(
                    lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).w_full().min_w(0.0).wrap_anywhere(),
                ),
            );
    }
    card = card.child(el().w_full().px(14.0).py(10.0).child(editor)).child(hline(tokens.line)).child(
        row()
            .w_full()
            .px(14.0)
            .py(9.0)
            .fill(tokens.fill_subtle)
            .center_y()
            .child(status)
            .child(el().grow(1.0))
            .child(primary_button(
                if ui.instructions_saving {
                    "保存中…"
                } else {
                    "保存"
                },
                !dirty || ui.instructions_saving || ui.instructions_loading,
                tokens,
                move |s| on_action(s, SettingsAction::SaveInstructions),
            )),
    );
    let mut framed = apply_shadows(
        card.radius(14.0)
            .continuous_corners()
            .clip_rounded(14.0)
            .fill(tokens.card)
            .border(1.0, tokens.card_border),
        &tokens.shadows.card,
    );
    if ui.instructions_enter.is_active() {
        framed = framed.opacity(super::motion::ease_out(f64::from(ui.instructions_enter.progress())));
    }
    page_frame("自定义指令", None, col().w_full().gap(12.0).child(tabs).child(framed), tokens)
}
