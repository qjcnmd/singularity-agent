//! Settings modal (`860 x 630`, `184px` left sidebar) with Appearance, Models,
//! Web Search, Instructions, Skills, and MCP tabs.
//!
//! Mirrors `Settings.tsx` and `settings.css`. Sub-pages, provider/model editors,
//! protocol picker, and reusable dialogs live in `settings_tabs.rs`.

use protocol::ProviderApiProtocol;
use rune::{Color, Cursor, El, ScrollSpec, Shadow, col, el, row};
use rune_kit::{Kit, TextInput};

use crate::icons::{CIRCLE_CHECK, MINUS, PLUS, X, lucide};
use crate::state::prefs::{
    AccentId, MESSAGE_FONT_SIZE_MAX, MESSAGE_FONT_SIZE_MIN, ModelPickerStyle, ThemeMode,
};
use crate::state::{AppStore, ORIGIN_WEB_SEARCH, origin_remove_provider, pending_key};
use crate::theme::{
    RADIUS_MD, RADIUS_MODAL, RADIUS_PILL, RADIUS_SM, SETTINGS_MODAL_HEIGHT, SETTINGS_MODAL_WIDTH,
    SETTINGS_SIDEBAR_WIDTH, ThemeTokens, apply_shadows, hex,
};

use super::mcp::{mcp_editor_dialog, mcp_section_view};
use super::models::{discovered_models_dialog, model_editor_dialog, models_section_view};
use super::skills_instructions::{instructions_section_view, skills_section_view};
use super::widgets::{model_config_error_alert, page_frame};
use super::{
    SettingsAction, SettingsSection, SettingsUi, apply_modal_enter, apply_slide_y_enter, backdrop_alpha,
    confirm_dialog_view, fast_anim, field_col, has_pending_model_mutation, lbl, primary_button,
    settings_card, text_btn,
};

/// Renders the centered Settings modal over a dimmed scrim, including nested confirmation/editor dialogs.
#[expect(
    clippy::cast_possible_truncation,
    reason = "bounded UI/animation math intentionally narrows to f32/u32/u8/usize"
)]
pub fn settings_modal_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    viewport_size: (f32, f32),
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let modal_w = SETTINGS_MODAL_WIDTH.min((viewport_size.0 - 48.0).max(360.0));
    let modal_h = SETTINGS_MODAL_HEIGHT.min((viewport_size.1 - 48.0).max(320.0));
    let busy = has_pending_model_mutation(store);
    let slider_y = if ui.nav_slider.is_initialized() {
        ui.nav_slider.current_y()
    } else {
        ui.active_section.index() as f32 * 34.0
    };
    let slider_pill = apply_shadows(
        el().key("settings-nav-slider")
            .absolute(0.0, slider_y)
            .w_full()
            .h(32.0)
            .radius(RADIUS_MD)
            .fill(tokens.selected),
        &tokens.shadows.selected,
    );
    let mut nav = col().w_full().gap(2.0);
    for section in SettingsSection::ALL {
        let selected = ui.active_section == section;
        let act = on_action.clone();
        let item_el = row()
            .key(format!("settings-nav-{}", section.label()))
            .role("button")
            .w_full()
            .h(32.0)
            .px(11.0)
            .radius(RADIUS_MD)
            .center_y()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| act(s, SettingsAction::SelectSection(section)))
            .child(lbl(
                section.label(),
                13.0,
                if selected { 500.0 } else { 400.0 },
                16.0,
                if selected { tokens.ink } else { tokens.ink_soft },
            ));
        nav = nav.child(if selected {
            item_el
        } else {
            item_el.hover_fill(tokens.soft_fill)
        });
    }
    let nav_stack = el()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(el().w_full().child(slider_pill).child(nav));
    let sidebar = col()
        .w(SETTINGS_SIDEBAR_WIDTH)
        .h_full()
        .fill(tokens.sidebar)
        .px(10.0)
        .pt(16.0)
        .pb(14.0)
        .gap(12.0)
        .child(el().pl(10.0).child(lbl("设置", 15.0, 600.0, 20.0, tokens.ink)))
        .child(nav_stack);

    let pane_body = apply_slide_y_enter(
        el().key(format!("settings-pane-{}", ui.active_section.label())).w_full().child(
            match ui.active_section {
                SettingsSection::Appearance => {
                    appearance_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Models => {
                    models_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::WebSearch => {
                    web_search_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Instructions => {
                    instructions_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Skills => {
                    skills_section_view(store, tokens, kit, ui, on_action.clone(), on_ui.clone())
                }
                SettingsSection::Mcp => mcp_section_view(store, tokens, ui, on_action.clone()),
            },
        ),
        ui.pane_enter.progress(),
        6.0,
    );
    let close_act = on_action.clone();
    let close_btn = el()
        .key("settings-close-btn")
        .role("button")
        .label("关闭设置")
        .pin(None, Some(14.0), Some(16.0), None)
        .size(30.0, 30.0)
        .radius(RADIUS_SM)
        .center()
        .cursor(if busy { Cursor::Default } else { Cursor::Pointer })
        .hover_fill(tokens.soft_fill)
        .opacity(if busy { 0.45 } else { 1.0 })
        .on_press(move |s: &mut S| {
            if !busy {
                close_act(s, SettingsAction::Close);
            }
        })
        .child(lucide(&X, 18.0, tokens.ink_soft));

    let main = el()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(tokens.canvas)
        .child(
            el().w_full()
                .h_full()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(el().w_full().pt(22.0).px(28.0).pb(28.0).child(pane_body)),
        )
        .child(close_btn);
    let card = apply_shadows(
        row()
            .key("settings-modal")
            .w(modal_w)
            .h(modal_h)
            .radius(RADIUS_MODAL)
            .continuous_corners()
            .clip_rounded(RADIUS_MODAL)
            .fill(tokens.canvas)
            .child(sidebar)
            .child(el().w(1.0).h_full().fill(tokens.line))
            .child(main),
        &tokens.shadows.floating,
    );

    let modal_p = ui.modal_enter.progress();
    let card = apply_modal_enter(card, modal_p);
    let scrim_alpha = (71.0 * backdrop_alpha(modal_p)).round() as u8;
    let scrim_act = on_action.clone();
    let mut overlay = el()
        .key("settings-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::srgba_u8(20, 20, 30, scrim_alpha))
        .backdrop_blur(rune::BackdropBlur::new(3.0))
        .center()
        .modal(true, move |s: &mut S| {
            if !busy {
                scrim_act(s, SettingsAction::Close);
            }
        })
        .child(card);

    let sub_p = ui.sub_dialog_enter.progress();
    if let Some(ref mf) = ui.model_editor {
        let proto = ui.provider_editor.as_ref().map_or(ProviderApiProtocol::Messages, |p| p.protocol);
        overlay = overlay.child(model_editor_dialog(
            mf,
            proto,
            sub_p,
            viewport_size,
            tokens,
            kit,
            on_action.clone(),
            on_ui.clone(),
        ));
    }
    if let Some(ref candidates) = ui.discovered_models {
        let existing = ui.provider_editor.as_ref().map_or(&[][..], |p| p.models.as_slice());
        overlay = overlay.child(discovered_models_dialog(
            candidates,
            &ui.discovered_picked,
            existing,
            sub_p,
            viewport_size,
            tokens,
            kit,
            on_action.clone(),
        ));
    }
    if let Some(ref mcp_form) = ui.mcp_editor {
        overlay = overlay.child(mcp_editor_dialog(
            mcp_form,
            ui.mcp_busy,
            ui.mcp_error.as_deref(),
            sub_p,
            viewport_size,
            tokens,
            kit,
            on_action.clone(),
            on_ui,
        ));
    }
    if let Some(ref rm) = ui.provider_confirm_remove {
        let name = rm.display_name.as_deref().unwrap_or(&rm.provider_id);
        let err = store.action_errors.get(&origin_remove_provider(&rm.provider_id)).map(String::as_str);
        let (c_act, ok_act) = (on_action.clone(), on_action.clone());
        overlay = overlay.child(confirm_dialog_view(
            "删除提供方",
            &format!("删除“{name}”及其模型和 API 密钥？"),
            "删除",
            true,
            busy,
            err,
            sub_p,
            viewport_size,
            tokens,
            move |s: &mut S| c_act(s, SettingsAction::CancelRemoveProvider),
            move |s: &mut S| ok_act(s, SettingsAction::ConfirmRemoveProvider),
        ));
    }
    if let Some(ref rm) = ui.mcp_confirm_remove {
        let (c_act, ok_act) = (on_action.clone(), on_action.clone());
        overlay = overlay.child(confirm_dialog_view(
            "删除 MCP",
            &format!("删除“{}”的配置？", rm.server_id),
            "删除",
            true,
            ui.mcp_busy,
            ui.mcp_error.as_deref(),
            sub_p,
            viewport_size,
            tokens,
            move |s: &mut S| c_act(s, SettingsAction::CancelRemoveMcp),
            move |s: &mut S| ok_act(s, SettingsAction::ConfirmRemoveMcp),
        ));
    }
    if ui.protocol_picker_open
        && let Some(ref form) = ui.provider_editor
    {
        let (bd_act, pick_act) = (on_action.clone(), on_action);
        let menu = super::widgets::protocol_picker_floating_menu(
            form.protocol,
            ui.protocol_trigger_rect,
            viewport_size,
            tokens,
            move |s, proto| pick_act(s, SettingsAction::SetProviderProtocol(proto)),
        );
        overlay = overlay.child(
            el().key("protocol-picker-backdrop")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .transition(rune::Transition::none())
                .on_press(move |s: &mut S| bd_act(s, SettingsAction::ToggleProtocolPicker))
                .child(menu),
        );
    }
    overlay
}

fn appearance_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let (a_th, a_sky, a_st) = (on_action.clone(), on_action.clone(), on_action.clone());
    let theme_row = segmented_row(
        "主题",
        &[(ThemeMode::Light, "浅色"), (ThemeMode::Dark, "深色")],
        store.prefs.theme,
        tokens,
        move |s: &mut S, mode| a_th(s, SettingsAction::SetTheme(mode)),
    );
    let sky_row = segmented_row(
        "模型选择器",
        &[
            (ModelPickerStyle::Auto, "自动"),
            (ModelPickerStyle::Day, "白天"),
            (ModelPickerStyle::Night, "星空"),
        ],
        store.prefs.model_picker_style,
        tokens,
        move |s: &mut S, style| a_sky(s, SettingsAction::SetModelPickerStyle(style)),
    );
    let mut swatches = row().gap(6.0).center_y().flex_wrap();
    for accent in AccentId::ALL {
        let selected = store.prefs.accent_color == accent;
        let act = on_action.clone();
        let dot = el()
            .size(22.0, 22.0)
            .radius(RADIUS_PILL)
            .fill(accent.solid())
            .border(1.0, Color::BLACK.alpha(0.14));
        let slot = el().size(28.0, 28.0).radius(RADIUS_PILL).center();
        let wrapped = if selected {
            slot.fill(tokens.card).border(2.0, accent.solid()).child(dot)
        } else {
            slot.child(dot)
        };
        swatches = swatches.child(
            wrapped
                .key(format!("accent-swatch-{}", accent.id()))
                .role("radio")
                .checked(selected)
                .label(accent.label())
                .help(accent.label())
                .hover_scale(1.1)
                .hover_motion(fast_anim(), fast_anim())
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut S| act(s, SettingsAction::SetAccent(accent))),
        );
    }
    let fs = store.prefs.message_font_size;
    let (dec_act, inc_act, commit_act) = (on_action.clone(), on_action.clone(), on_action);
    let font_input = TextInput::new(&ui.font_size_edit)
        .label("消息字号")
        .on_edit_opt(move |s: &mut S| Some(&mut on_ui(s).font_size_edit))
        .on_submit(move |s: &mut S, _tx| commit_act(s, SettingsAction::CommitFontSize))
        .build(kit)
        .w(64.0);
    let stepper = row()
        .gap(6.0)
        .center_y()
        .child(stepper_btn(
            "减小字号",
            &MINUS,
            fs <= MESSAGE_FONT_SIZE_MIN,
            tokens,
            move |s: &mut S| dec_act(s, SettingsAction::SetMessageFontSize(fs - 0.5)),
        ))
        .child(font_input)
        .child(lbl("px", 13.0, 400.0, 16.0, tokens.ink_faint))
        .child(stepper_btn(
            "增大字号",
            &PLUS,
            fs >= MESSAGE_FONT_SIZE_MAX,
            tokens,
            move |s: &mut S| inc_act(s, SettingsAction::SetMessageFontSize(fs + 0.5)),
        ));
    let steps_row = segmented_row(
        "默认执行步骤",
        &[(true, "展开"), (false, "收起")],
        store.prefs.steps_default_expanded,
        tokens,
        move |s: &mut S, exp| a_st(s, SettingsAction::SetStepsDefaultExpanded(exp)),
    );
    page_frame(
        "外观",
        None,
        settings_card(
            vec![
                theme_row,
                sky_row,
                settings_row("强调色", swatches, tokens),
                settings_row("消息字号", stepper, tokens),
                steps_row,
            ],
            tokens,
        ),
        tokens,
    )
}

fn web_search_section_view<S: 'static>(
    store: &AppStore,
    tokens: &ThemeTokens,
    kit: &Kit,
    ui: &SettingsUi,
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let catalog = store.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let saved = catalog.map(|c| &c.web_search);
    let cred_ok = saved.is_some_and(|w| w.credential_configured);
    let unreadable = catalog.is_some_and(|c| c.error.is_some() && c.providers.is_empty());
    let busy = store.pending_actions.contains(&pending_key("model.saveWebSearch", ORIGIN_WEB_SEARCH));
    let mut status_line = row()
        .w_full()
        .center_y()
        .child(lbl("DeepSeek Search & Fetch API", 13.0, 500.0, 18.0, tokens.ink))
        .child(el().grow(1.0));
    if ui.web_search_clear_key {
        status_line = status_line.child(lbl("保存后清除密钥", 12.0, 400.0, 16.0, tokens.ink_faint));
    } else if !cred_ok {
        status_line = status_line.child(lbl("未设密钥", 12.0, 400.0, 16.0, tokens.ink_faint));
    }
    let (l_url, l_key) = (on_ui.clone(), on_ui);
    let url_in = TextInput::new(&ui.web_search_url)
        .label("API 地址")
        .placeholder(saved.map_or("https://api.deepseek.com", |w| w.base_url.as_str()))
        .on_edit_opt(move |s: &mut S| Some(&mut l_url(s).web_search_url))
        .build(kit)
        .w_full();
    let mut key_row = row().w_full().gap(8.0).center_y().child(
        TextInput::new(&ui.web_search_key)
            .label("API 密钥")
            .secure()
            .placeholder(if cred_ok && !ui.web_search_clear_key {
                "已配置，留空保持不变"
            } else {
                "输入 DeepSeek API Key"
            })
            .on_edit_opt(move |s: &mut S| Some(&mut l_key(s).web_search_key))
            .build(kit)
            .grow(1.0)
            .min_w(0.0),
    );
    if cred_ok {
        let tc = on_action.clone();
        let (lbl_t, fg) = if ui.web_search_clear_key {
            ("撤销清除", tokens.ink_soft)
        } else {
            ("清除密钥", tokens.danger_ink)
        };
        key_row = key_row.child(text_btn(lbl_t, fg, tokens.soft_fill, false, move |s: &mut S| {
            tc(s, SettingsAction::ToggleClearWebSearchKey);
        }));
    }
    let mut form = col()
        .w_full()
        .px(16.0)
        .pt(14.0)
        .pb(16.0)
        .gap(12.0)
        .child(status_line)
        .child(field_col("API 地址", url_in, tokens))
        .child(field_col("API 密钥", key_row, tokens));
    if let Some(err) = store.action_errors.get(ORIGIN_WEB_SEARCH) {
        form = form.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let mut saved_el = row().gap(6.0).center_y();
    if ui.web_search_saved {
        saved_el = saved_el.child(lucide(&CIRCLE_CHECK, 14.0, tokens.positive)).child(lbl(
            "已保存",
            12.5,
            400.0,
            16.0,
            tokens.positive,
        ));
    }
    let save_act = on_action.clone();
    form = form.child(row().w_full().center_y().child(saved_el).child(el().grow(1.0)).child(primary_button(
        if busy { "保存中…" } else { "保存配置" },
        busy || unreadable,
        tokens,
        move |s: &mut S| save_act(s, SettingsAction::SaveWebSearch),
    )));
    let mut content = col().w_full().gap(16.0);
    if unreadable && let Some(err) = catalog.and_then(|c| c.error.as_deref()) {
        content = content.child(model_config_error_alert("无法读取模型配置", err, tokens, on_action));
    }
    page_frame("联网搜索", None, content.child(settings_card(vec![form], tokens)), tokens)
}

fn settings_row(label: &'static str, control: El, tokens: &ThemeTokens) -> El {
    row()
        .w_full()
        .min_h(48.0)
        .px(14.0)
        .py(8.0)
        .gap(16.0)
        .center_y()
        .child(lbl(label, 13.5, 400.0, 18.0, tokens.ink))
        .child(el().grow(1.0))
        .child(control)
}

fn segmented_row<S: 'static, T: Copy + PartialEq + 'static>(
    label: &'static str,
    options: &[(T, &'static str)],
    current: T,
    tokens: &ThemeTokens,
    on_pick: impl Fn(&mut S, T) + Clone + 'static,
) -> El {
    let mut group = row().px(2.0).py(2.0).radius(9.0).fill(tokens.surface_muted).gap(2.0);
    for &(val, t) in options {
        let active = val == current;
        let cb = on_pick.clone();
        let pill = el()
            .role("radio")
            .checked(active)
            .h(26.0)
            .px(12.0)
            .radius(7.0)
            .center()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut S| cb(s, val))
            .child(lbl(
                t,
                12.5,
                if active { 500.0 } else { 400.0 },
                14.0,
                if active { tokens.ink } else { tokens.ink_soft },
            ));
        group = group.child(if active {
            pill.fill(if tokens.dark {
                hex("#32323a")
            } else {
                tokens.canvas
            })
            .border(
                0.5,
                if tokens.dark {
                    Color::WHITE.alpha(0.08)
                } else {
                    Color::BLACK.alpha(0.06)
                },
            )
            .box_shadow(Shadow {
                x: 0.0,
                y: 1.0,
                blur: 2.0,
                spread: 0.0,
                color: Color::BLACK.alpha(if tokens.dark { 0.26 } else { 0.10 }),
                inset: false,
            })
        } else {
            pill
        });
    }
    settings_row(label, group, tokens)
}

fn stepper_btn<S: 'static>(
    label: &'static str,
    ic: &'static rune::Icon,
    disabled: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let b = el().role("button").label(label).size(26.0, 26.0).radius(RADIUS_SM).center().child(lucide(
        ic,
        13.0,
        tokens.ink_soft,
    ));
    if disabled {
        b.opacity(0.4)
    } else {
        b.cursor(Cursor::Pointer).hover_fill(tokens.soft_fill).on_press(on_press)
    }
}
