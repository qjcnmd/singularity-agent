use protocol::ProviderApiProtocol;
use rune::{Color, Cursor, El, ScrollSpec, col, el, row};
use rune_kit::{Kit, TextInput};

use crate::icons::{MINUS, PLUS, lucide};
use crate::state::prefs::{
    AccentId, MESSAGE_FONT_SIZE_MAX, MESSAGE_FONT_SIZE_MIN, ModelPickerStyle, ThemeMode,
};
use crate::state::{AppStore, ORIGIN_WEB_SEARCH, PendingAction, origin_remove_provider};
use crate::theme::{
    RADIUS_MD, RADIUS_MODAL, RADIUS_PILL, RADIUS_SM, SETTINGS_MODAL_HEIGHT, SETTINGS_MODAL_WIDTH,
    SETTINGS_SIDEBAR_WIDTH, ThemeTokens, apply_shadows, hex,
};
use crate::ui::CachedTheme;
use crate::ui::activity_icons::ActivityIcon;
use crate::ui::primitives::{close_button, icon_button, vline};

use super::mcp::{mcp_editor_dialog, mcp_section_view};
use super::models::{discovered_models_dialog, model_editor_dialog, models_section_view};
use super::skills_instructions::{instructions_section_view, skills_section_view};
use super::widgets::{model_config_error_alert, page_frame};
use super::{
    SettingsAction, SettingsSection, SettingsUi, confirm_dialog_view, fast_anim, field_col,
    has_pending_model_mutation, lbl, primary_button, settings_card, text_btn,
};

#[expect(
    clippy::cast_possible_truncation,
    reason = "Rune tweens take the shared subsecond durations as f32"
)]
pub fn settings_modal_view<S: 'static>(
    store: &AppStore,
    theme: &CachedTheme,
    ui: &SettingsUi,
    viewport_size: (f32, f32),
    on_action: impl Fn(&mut S, SettingsAction) + Clone + 'static,
    on_ui: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsUi + Clone + 'static,
) -> El {
    let (tokens, kit) = (&theme.tokens, &theme.kit);
    let modal_w = SETTINGS_MODAL_WIDTH.min((viewport_size.0 - 48.0).max(360.0));
    let modal_h = SETTINGS_MODAL_HEIGHT.min((viewport_size.1 - 48.0).max(320.0));
    let busy = has_pending_model_mutation(store);
    let mut nav = col().w_full();
    for section in SettingsSection::ALL {
        let selected = ui.active_section == section;
        let act = on_action.clone();
        let key = format!("settings-nav-{}", section.label());
        let icon = match section {
            SettingsSection::Skills => Some(ActivityIcon::ReadSkill),
            SettingsSection::Mcp => Some(ActivityIcon::Mcp),
            SettingsSection::Subagents => Some(ActivityIcon::Subagent),
            SettingsSection::WebSearch => Some(ActivityIcon::WebSearch),
            SettingsSection::Models => Some(ActivityIcon::Model),
            SettingsSection::Instructions => Some(ActivityIcon::Instructions),
            SettingsSection::Appearance => None,
        };
        let item_el = if let Some(icon) = icon {
            ui.icon_row(row(), key, icon, tokens, on_action.clone())
        } else {
            row()
                .key(key)
                .gap(9.0)
                .child(crate::icons::current_theme(tokens.dark, 16.0, tokens.ink_soft))
        }
        .role("button")
        .w_full()
        .h(36.0)
        .px(11.0)
        .radius(RADIUS_MD)
        .center_y()
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut S, tx: &mut rune::Tx| {
            tx.instant();
            act(s, SettingsAction::SelectSection(section));
        })
        .child(lbl(
            section.label(),
            13.0,
            if selected { 500.0 } else { 400.0 },
            16.0,
            if selected { tokens.ink } else { tokens.ink_soft },
        ));
        nav = nav.child(if selected {
            item_el.fill(tokens.soft_fill_hover)
        } else {
            item_el.hover_fill(tokens.soft_fill)
        });
    }
    let nav_stack = col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(nav);
    let sidebar = col()
        .w(SETTINGS_SIDEBAR_WIDTH)
        .h_full()
        .fill(tokens.sidebar)
        .px(10.0)
        .pt(16.0)
        .pb(14.0)
        .gap(12.0)
        .child(
            row()
                .pl(10.0)
                .center_y()
                .gap(9.0)
                .child(crate::icons::settings(16.0, tokens.ink, 1.65))
                .child(lbl("设置", 15.0, 600.0, 20.0, tokens.ink)),
        )
        .child(nav_stack);

    let pane_body = col()
        .key(format!("settings-pane-{}", ui.active_section.label()))
        .w_full()
        .min_w(0.0)
        .child(match ui.active_section {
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
                skills_section_view(store, theme, ui, on_action.clone(), on_ui.clone())
            }
            SettingsSection::Subagents => super::subagents::view(store, tokens, ui, on_action.clone()),
            SettingsSection::Mcp => mcp_section_view(store, tokens, ui, on_action.clone()),
        });
    let close_act = on_action.clone();
    let close_btn =
        close_button(30.0, 18.0, "关闭设置", tokens.ink_soft, tokens.soft_fill, move |s: &mut S| {
            if !busy {
                close_act(s, SettingsAction::Close);
            }
        })
        .key("settings-close-btn")
        .pin(None, Some(14.0), Some(16.0), None)
        .cursor(if busy { Cursor::Default } else { Cursor::Pointer })
        .opacity(if busy { 0.45 } else { 1.0 });

    let main = el()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(tokens.canvas)
        .child(
            col()
                .w_full()
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(col().w_full().min_w(0.0).pt(22.0).px(28.0).pb(28.0).child(pane_body)),
        )
        .child(close_btn);
    let panel = row()
        .w_full()
        .h_full()
        .radius(RADIUS_MODAL)
        .continuous_corners()
        .clip_rounded(RADIUS_MODAL)
        .fill(tokens.canvas)
        .child(sidebar)
        .child(vline(tokens.line))
        .child(main);
    let card = apply_shadows(
        row()
            .key("settings-modal")
            .w(modal_w)
            .h(modal_h)
            .radius(RADIUS_MODAL)
            .continuous_corners()
            .child(panel),
        &tokens.shadows.floating,
    );

    let scrim_act = on_action.clone();
    let card = card.role("dialog").label("设置").modal(true, move |s: &mut S| {
        if !busy {
            scrim_act(s, SettingsAction::Close);
        }
    });
    let mut overlay = el()
        .key("settings-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(tokens.canvas.alpha(0.32))
        .child(card)
        .transition(rune::Transition::opacity())
        .transition_motion(
            rune::Curve::tween(crate::ui::motion::DUR_FADE as f32, rune::Easing::EASE_OUT),
            rune::Curve::tween(crate::ui::motion::DUR_MENU as f32, rune::Easing::EASE_IN),
        );

    let sub_p = ui.sub_dialog_enter.progress();
    if let Some(ref mf) = ui.model_editor {
        let proto = ui.provider_editor.as_ref().map_or(ProviderApiProtocol::Messages, |p| p.protocol);
        overlay = overlay.child(model_editor_dialog(
            mf,
            proto,
            sub_p,
            viewport_size,
            theme,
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
            theme,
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
        let err = store
            .pending
            .action_errors
            .get(&origin_remove_provider(&rm.provider_id))
            .map(String::as_str);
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
        store.backend.prefs.theme,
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
        store.backend.prefs.model_picker_style,
        tokens,
        move |s: &mut S, style| a_sky(s, SettingsAction::SetModelPickerStyle(style)),
    );
    let mut swatches = row().gap(6.0).center_y().flex_wrap();
    for accent in AccentId::ALL {
        let selected = store.backend.prefs.accent_color == accent;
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
                .hover_motion(fast_anim(), fast_anim())
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut S| act(s, SettingsAction::SetAccent(accent))),
        );
    }
    let fs = store.backend.prefs.message_font_size;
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
        store.backend.prefs.steps_default_expanded,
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
    let catalog = store.backend.sync.bootstrap.as_ref().map(|b| &b.model_catalog);
    let saved = catalog.map(|c| &c.web_search);
    let cred_ok = saved.is_some_and(|w| w.credential_configured);
    let unreadable = catalog.is_some_and(|c| c.error.is_some() && c.providers.is_empty());
    let busy = store.is_pending(&PendingAction::SaveWebSearch);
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
    if let Some(err) = store.pending.action_errors.get(ORIGIN_WEB_SEARCH) {
        form = form.child(lbl(err, 12.5, 400.0, 17.0, tokens.danger_ink).wrap_anywhere());
    }
    let save_act = on_action.clone();
    form = form.child(row().w_full().center_y().child(el().grow(1.0)).child(primary_button(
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
    settings_row(label, segmented(options, current, tokens, on_pick), tokens)
}

pub(super) fn segmented<S: 'static, T: Copy + PartialEq + 'static>(
    options: &[(T, &str)],
    current: T,
    tokens: &ThemeTokens,
    on_pick: impl Fn(&mut S, T) + Clone + 'static,
) -> El {
    let mut group = row().flex_wrap().px(2.0).py(2.0).radius(9.0).fill(tokens.surface_muted).gap(2.0);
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
        } else {
            pill
        });
    }
    group
}

fn stepper_btn<S: 'static>(
    label: &'static str,
    ic: &'static rune::Icon,
    disabled: bool,
    tokens: &ThemeTokens,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let icon_el = lucide(ic, 13.0, tokens.ink_soft);
    if disabled {
        el().role("button")
            .label(label)
            .size(26.0, 26.0)
            .radius(RADIUS_SM)
            .center()
            .opacity(0.4)
            .child(icon_el)
    } else {
        icon_button(26.0, RADIUS_SM, label, tokens.soft_fill, icon_el, on_press)
    }
}
