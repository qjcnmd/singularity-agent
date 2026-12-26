use std::collections::BTreeSet;

use protocol::{ModelConfigurationInput, ProviderApiProtocol, RedactedProvider};
use rune::{Cursor, El, ScrollSpec, col, el, row};
use rune_kit::{Checkbox, Kit};

use crate::icons::{PLUS, TRASH_2, lucide};
use crate::model_icons::{MODEL_ICONS, find_model_icon, render_model_icon};
use crate::state::models::{
    provider_protocol_label, provider_supports_thinking_toggle, reasoning_options_for,
};
use crate::state::{AppStore, origin_save_provider};
use crate::theme::{RADIUS_MD, RADIUS_PILL, RADIUS_SM, ThemeTokens};
use crate::ui::CachedTheme;
use crate::ui::primitives::{close_button, dialog_body_max_h, dialog_footer, icon_button};

use super::{
    ModelFormState, ProviderFormState, SettingsAction, SettingsUi, field_col, format_model_summary, hline,
    lbl, primary_button, provider_is_busy, secondary_button, settings_card, text_btn,
};

use super::widgets::{
    chevron, dialog_shell, input_field, model_config_error_alert, page_frame, protocol_picker_view,
};

pub(crate) fn models_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let catalog = store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let providers = catalog.map_or(&[][..], |c| c.providers.as_slice());
    let unreadable = catalog.is_some_and(|c| c.error.is_some() && providers.is_empty());
    let busy = store.pending.pending_actions.iter().any(|action| {
        matches!(
            action,
            crate::state::PendingAction::SaveProvider(_) | crate::state::PendingAction::RemoveProvider(_)
        )
    });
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
    if let Some(form) = ui.provider_editor.as_ref().filter(|e| e.is_new) {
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

#[expect(
    clippy::too_many_arguments,
    reason = "flat parameter list for UI/state helper; wrapper struct adds boilerplate"
)]
pub(super) fn provider_row_view<S: 'static>(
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
        head = head.child(icon_button(
            28.0,
            RADIUS_SM,
            "删除提供方",
            tokens.danger_soft,
            lucide(&TRASH_2, 14.5, tokens.danger),
            move |s: &mut S| rm_act(s, SettingsAction::RequestRemoveProvider(rm.clone())),
        ));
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
            .animated_height_auto(expanded, crate::ui::motion::disclosure_anim())
            .child(body),
    )
}

pub(super) fn provider_editor_view<S: 'static>(
    form: &ProviderFormState,
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let busy = provider_is_busy(store, form.active_id());
    let save_err = store.pending.action_errors.get(&origin_save_provider(form.active_id()));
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

    let can_disc = !form.is_fetching() && !form.base_url.text.trim().is_empty();
    let d_act = on_action.clone();
    let mut catalog = col().w_full().pt(12.0).gap(6.0).child(hline(tokens.line)).child(
        row()
            .w_full()
            .center_y()
            .child(lbl("模型目录", 13.0, 600.0, 18.0, tokens.ink))
            .child(el().grow(1.0))
            .child(text_btn(
                if form.is_fetching() {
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
            let icon_el = m
                .icon
                .as_deref()
                .and_then(find_model_icon)
                .map(|spec| render_model_icon(spec, 15.0, tokens.ink));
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
                    .children(icon_el)
                    .child(lbl(&m.model_id, 13.0, 400.0, 18.0, tokens.ink).max_w(240.0).min_w(0.0).truncate())
                    .child(
                        lbl(format_model_summary(m), 12.0, 400.0, 16.0, tokens.ink_faint)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(text_btn("编辑", tokens.ink_soft, tokens.soft_fill, busy, move |s| {
                        e_act(s, SettingsAction::EditModel(idx));
                    }))
                    .child(
                        close_button(
                            26.0,
                            14.0,
                            "删除模型",
                            tokens.danger,
                            tokens.danger_soft,
                            move |s: &mut S| {
                                if !busy {
                                    r_act(s, SettingsAction::RemoveModel(idx));
                                }
                            },
                        )
                        .shrink_by(0.0)
                        .cursor(if busy { Cursor::Default } else { Cursor::Pointer })
                        .opacity(if busy { 0.45 } else { 1.0 }),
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
                c_act(s, SettingsAction::CloseProviderEditor);
            }))
            .child(primary_button(
                if busy { "保存中…" } else { "保存配置" },
                busy,
                tokens,
                move |s| s_act(s, SettingsAction::SaveProvider),
            )),
    )
}

pub(crate) fn model_editor_dialog<S: 'static>(
    form: &ModelFormState,
    protocol: ProviderApiProtocol,
    enter_progress: f32,
    viewport_size: (f32, f32),
    theme: &CachedTheme,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let (tokens, kit) = (&theme.tokens, &theme.kit);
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
    let icon_chip = |active: bool, icon_el: Option<El>, label_text: &'static str, value: Option<String>| {
        let act = on_action.clone();
        row()
            .role("button")
            .h(30.0)
            .px(10.0)
            .gap(6.0)
            .radius(RADIUS_MD)
            .fill(if active { tokens.accent_soft } else { tokens.card })
            .hover_fill(if active {
                tokens.accent_soft
            } else {
                tokens.fill_hover
            })
            .border(if active { 1.25 } else { 1.0 }, if active { tokens.accent } else { tokens.line_strong })
            .center_y()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| act(s, SettingsAction::SetModelIcon(value.clone())))
            .children(icon_el)
            .child(lbl(
                label_text,
                12.5,
                if active { 500.0 } else { 400.0 },
                14.0,
                if active { tokens.accent_ink } else { tokens.ink },
            ))
    };
    let active_icon = form.icon.as_deref().and_then(find_model_icon).map(|spec| spec.id);
    let mut icon_chips =
        row()
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .child(icon_chip(active_icon.is_none(), None, "无", None));
    for spec in MODEL_ICONS {
        let active = active_icon == Some(spec.id);
        icon_chips = icon_chips.child(icon_chip(
            active,
            Some(render_model_icon(spec, 15.0, tokens.ink)),
            spec.label,
            Some(spec.id.to_owned()),
        ));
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
        .child(field_col("模型图标", icon_chips, tokens))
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
    let body_max_h = dialog_body_max_h(viewport_size.1);
    let (cl, ca, ok) = (on_action.clone(), on_action.clone(), on_action);
    let footer = dialog_footer(
        secondary_button("取消", false, tokens, move |s| ca(s, SettingsAction::CloseModelEditor)),
        primary_button("确定", !can_save, tokens, move |s| ok(s, SettingsAction::ConfirmModelEditor)),
    );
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

pub(crate) fn discovered_models_dialog<S: 'static>(
    candidates: &[String],
    picked: &BTreeSet<String>,
    existing: &[ModelConfigurationInput],
    enter_progress: f32,
    viewport_size: (f32, f32),
    theme: &CachedTheme,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
) -> El {
    let (tokens, kit) = (&theme.tokens, &theme.kit);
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
    let list_max_h = dialog_body_max_h(viewport_size.1);
    let (cl, ca, ok) = (on_action.clone(), on_action.clone(), on_action);
    let footer = dialog_footer(
        secondary_button("取消", false, tokens, move |s| ca(s, SettingsAction::CloseDiscoveredModels)),
        primary_button("添加模型", picked.is_empty(), tokens, move |s| {
            ok(s, SettingsAction::AdoptDiscoveredModels);
        }),
    );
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
