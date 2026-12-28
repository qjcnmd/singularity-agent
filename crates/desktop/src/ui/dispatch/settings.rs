use std::time::Instant;

use rune::TextEdit;

use crate::state::workspace::{normalize_path, workspace_doc_key, workspace_key};
use crate::state::{PendingAction, SettingsCompletion};
use crate::ui::settings::{DiscoveredModels, McpFormState, ModelFormState, ProviderFormState, optional_text};

use super::{
    DesktopApp, SettingsAction, SettingsSection, ensure_data_loaded, rect_close, refresh_context_preview,
};

pub(super) fn open_settings_section(app: &mut DesktopApp, section: SettingsSection) {
    app.store.open_settings();
    app.settings.active_section = section;
    app.settings.sync_from_store(&app.store);
    fetch_settings_section(app, section);
}

fn fetch_settings_section(app: &mut DesktopApp, section: SettingsSection) {
    match (section, &app.bridge) {
        (SettingsSection::Instructions, bridge) => {
            let key = app.settings.instructions_key();
            let loaded = app.settings.sync_instruction_draft(&app.store, key);
            if let Some(bridge) = bridge {
                app.settings.instructions_loading = !loaded;
                bridge.read_instructions(app.settings.instructions_target.clone());
            }
        }
        (SettingsSection::Subagents, Some(bridge)) => app.store.sync_subagent_settings(bridge, None),
        (SettingsSection::Models, Some(bridge)) => bridge.read_models(),
        (SettingsSection::Mcp, Some(bridge)) => {
            bridge.mcp_list(app.store.active_workspace().map(str::to_owned));
        }
        (SettingsSection::Skills, _) => fetch_skills(app, false),
        (SettingsSection::Appearance | SettingsSection::WebSearch, _) | (_, None) => {}
    }
}

fn fetch_skills(app: &mut DesktopApp, refresh: bool) {
    if let (Some(ws), Some(bridge)) = (app.store.settings_workspace(), &app.bridge) {
        app.settings.skill_loading = true;
        app.settings.skill_error = None;
        bridge.list_skills(ws.to_owned(), refresh);
    }
}

fn close_provider_popups(app: &mut DesktopApp) {
    app.store.pending.discovery = None;
    app.settings.discovered_models = None;
    app.settings.protocol_picker_open = false;
}

fn finish_provider_edit(app: &mut DesktopApp, id: &str) {
    if app.settings.provider_editor.as_ref().is_some_and(|editor| editor.active_id() == id) {
        app.store.pending.discovery = None;
        app.settings.protocol_picker_open = false;
        app.settings.provider_editor = None;
    }
}

fn set_font_size(app: &mut DesktopApp, size: f32) {
    let normalized = app.store.set_message_font_size(size, app.bridge.as_ref());
    app.settings.sync_font_size(normalized);
}

#[expect(
    clippy::cognitive_complexity,
    reason = "flat sequential event/action router kept together for readability"
)]
pub fn handle_settings(app: &mut DesktopApp, action: SettingsAction) {
    match action {
        SettingsAction::HoverIcon(key, over) => {
            if over && !app.reduced_motion.get() {
                app.settings.hovered_icon = Some(key);
                app.settings.icon_motion.restart();
            } else if app.settings.hovered_icon.as_ref() == Some(&key) {
                app.settings.hovered_icon = None;
                app.settings.icon_motion.snap_settled();
            }
        }
        SettingsAction::Close => {
            if app.store.pending.has_pending_settings_save() {
                app.store.push_toast("请等待当前设置保存完成后再关闭。".to_owned());
                return;
            }
            close_provider_popups(app);
            app.store.ui.settings_modal_open = false;
            refresh_context_preview(app);
            ensure_data_loaded(app);
        }
        SettingsAction::SelectSection(section) => {
            app.settings.active_section = section;
            fetch_settings_section(app, section);
        }
        SettingsAction::SetTheme(theme) => app.store.set_theme(theme, app.bridge.as_ref()),
        SettingsAction::SetModelPickerStyle(style) => {
            app.store.set_model_picker_style(style, app.bridge.as_ref());
        }
        SettingsAction::SetAccent(accent) => app.store.set_accent_color(accent, app.bridge.as_ref()),
        SettingsAction::SetMessageFontSize(size) => set_font_size(app, size),
        SettingsAction::CommitFontSize => {
            if let Ok(parsed) = app.settings.font_size_edit.text.trim().parse::<f32>() {
                set_font_size(app, parsed);
            }
        }
        SettingsAction::SetStepsDefaultExpanded(expanded) => {
            app.store.backend.prefs.steps_default_expanded = expanded;
            app.store.schedule_prefs_save(Instant::now());
        }
        SettingsAction::RefreshModels => fetch_settings_section(app, SettingsSection::Models),
        SettingsAction::OpenNewProvider => {
            close_provider_popups(app);
            app.settings.provider_editor = Some(ProviderFormState::new_blank());
        }
        SettingsAction::ToggleProvider(id) => {
            close_provider_popups(app);
            if app
                .settings
                .provider_editor
                .as_ref()
                .is_some_and(|e| e.original_id.as_deref() == Some(id.as_str()))
            {
                app.settings.provider_editor = None;
            } else if let Some(p) = app.store.provider(&id) {
                app.settings.provider_editor = Some(ProviderFormState::from_provider(p));
            }
        }
        SettingsAction::CloseProviderEditor => {
            close_provider_popups(app);
            app.settings.provider_editor = None;
        }
        SettingsAction::SetProviderProtocol(proto) => {
            if let Some(form) = app.settings.provider_editor.as_mut() {
                form.protocol = proto;
                app.settings.invalidate_discovery_if_changed(&mut app.store);
            }
            app.settings.protocol_picker_open = false;
        }
        SettingsAction::ToggleProtocolPicker => {
            app.settings.protocol_picker_open = !app.settings.protocol_picker_open;
        }
        SettingsAction::ProtocolTriggerLayout(rect) => {
            if !rect_close(app.settings.protocol_trigger_rect, rect) {
                app.settings.protocol_trigger_rect = Some(rect);
            }
        }
        SettingsAction::DiscoverModels => {
            if let Some(form) = app.settings.provider_editor.as_mut() {
                form.failure = None;
                app.store.discover_models(
                    form.provider_id.text.trim(),
                    form.protocol,
                    form.base_url.text.trim(),
                    optional_text(&form.api_key),
                    app.bridge.as_ref(),
                );
            }
        }
        SettingsAction::ToggleDiscoveredModel(id) => app.settings.toggle_discovered(&id),
        SettingsAction::AdoptDiscoveredModels => app.settings.adopt_discovered(),
        SettingsAction::CloseDiscoveredModels => app.settings.discovered_models = None,
        SettingsAction::OpenNewModel => {
            app.settings.sub_dialog_enter.restart();
            app.settings.model_editor = Some(ModelFormState::new_blank());
        }
        SettingsAction::EditModel(idx) => {
            if let Some(m) = app.settings.provider_editor.as_ref().and_then(|f| f.models.get(idx)) {
                app.settings.sub_dialog_enter.restart();
                app.settings.model_editor = Some(ModelFormState::from_model(idx, m));
            }
        }
        SettingsAction::ToggleModelReasoning(tier) => {
            if let Some(m) = app.settings.model_editor.as_mut() {
                if let Some(pos) = m.reasoning_variants.iter().position(|v| v == &tier) {
                    m.reasoning_variants.remove(pos);
                } else {
                    m.reasoning_variants.push(tier);
                }
            }
        }
        SettingsAction::SetModelIcon(icon) => {
            if let Some(m) = app.settings.model_editor.as_mut() {
                m.icon = icon;
            }
        }
        SettingsAction::ConfirmModelEditor => {
            if let (Some(model), Some(provider)) =
                (app.settings.model_editor.as_mut(), app.settings.provider_editor.as_mut())
            {
                match model.apply_to(&mut provider.models) {
                    Ok(()) => app.settings.model_editor = None,
                    Err(error) => model.error = Some(error),
                }
            }
        }
        SettingsAction::CloseModelEditor => app.settings.model_editor = None,
        SettingsAction::RemoveModel(idx) => {
            if let Some(p_form) = app.settings.provider_editor.as_mut()
                && idx < p_form.models.len()
            {
                p_form.models.remove(idx);
            }
        }
        SettingsAction::SaveProvider => {
            if let (Some(form), Some(bridge)) = (app.settings.provider_editor.as_mut(), app.bridge.as_ref()) {
                let provider = match form.configuration(&app.store) {
                    Ok(provider) => provider,
                    Err(error) => {
                        form.failure = Some(error);
                        return;
                    }
                };
                form.failure = None;
                if app.store.begin_pending(PendingAction::SaveProvider(provider.provider_id.clone())) {
                    bridge.save_provider(provider, optional_text(&form.api_key));
                }
            }
        }
        SettingsAction::RequestRemoveProvider(p) => {
            app.settings.sub_dialog_enter.restart();
            app.settings.provider_confirm_remove = Some(p);
        }
        SettingsAction::ConfirmRemoveProvider => {
            if let (Some(p), Some(bridge)) =
                (app.settings.provider_confirm_remove.as_ref(), app.bridge.as_ref())
            {
                if !app.store.begin_pending(PendingAction::RemoveProvider(p.provider_id.clone())) {
                    return;
                }
                bridge.remove_provider(p.provider_id.clone());
            }
        }
        SettingsAction::CancelRemoveProvider => app.settings.provider_confirm_remove = None,
        SettingsAction::ToggleClearWebSearchKey => {
            app.settings.web_search_clear_key = !app.settings.web_search_clear_key;
        }
        SettingsAction::EditSubagents(draft) => {
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.sync_subagent_settings(bridge, Some(*draft));
            }
        }
        SettingsAction::SaveWebSearch => {
            if let Some(bridge) = app.bridge.as_ref() {
                if !app.store.begin_pending(PendingAction::SaveWebSearch) {
                    return;
                }
                let seq = app.store.begin_save_web_search();
                app.store.pending.web_search_saving =
                    Some((seq, crate::state::content_hash(&app.settings.web_search_key.text)));
                let key = if app.settings.web_search_clear_key {
                    Some(String::new())
                } else {
                    optional_text(&app.settings.web_search_key)
                };
                bridge.save_web_search(app.settings.web_search_url.text.trim().to_owned(), key, seq);
            }
        }
        SettingsAction::ToggleMcpServer(id) => app.settings.toggle_mcp_expanded(&id),
        SettingsAction::OpenNewMcp => {
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_editor = Some(McpFormState::new_blank());
        }
        SettingsAction::EditMcp(input) => {
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_editor = Some(McpFormState::from_server(&input));
        }
        SettingsAction::SetMcpTransportKind(kind) => {
            if let Some(f) = app.settings.mcp_editor.as_mut() {
                f.transport_kind = kind;
            }
        }
        SettingsAction::SaveMcp => {
            if let (Some(form), Some(bridge)) = (app.settings.mcp_editor.as_ref(), app.bridge.as_ref()) {
                let server = match form.server(&app.store) {
                    Ok(server) => server,
                    Err(error) => {
                        app.settings.mcp_error = Some(error);
                        return;
                    }
                };
                app.settings.mcp_error = None;
                if app.store.begin_pending(PendingAction::SaveMcp(server.server_id.clone())) {
                    bridge.mcp_save(app.store.active_workspace().map(str::to_owned), server);
                }
            }
        }
        SettingsAction::CloseMcpEditor => {
            app.settings.mcp_error = None;
            app.settings.mcp_editor = None;
        }
        SettingsAction::RequestRemoveMcp(s) => {
            app.settings.mcp_error = None;
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_confirm_remove = Some(s);
        }
        SettingsAction::ConfirmRemoveMcp => {
            if let (Some(s), Some(bridge)) = (app.settings.mcp_confirm_remove.take(), app.bridge.as_ref())
                && app.store.begin_pending(PendingAction::RemoveMcp(s.server_id.clone()))
            {
                bridge.mcp_remove(app.store.active_workspace().map(str::to_owned), s.server_id);
            }
        }
        SettingsAction::CancelRemoveMcp => app.settings.mcp_confirm_remove = None,
        SettingsAction::ReconnectMcp(id) => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.mcp_reconnect(app.store.active_workspace().map(str::to_owned), id);
            }
        }
        SettingsAction::RetryLoadMcp => fetch_settings_section(app, SettingsSection::Mcp),
        SettingsAction::RefreshSkills => fetch_skills(app, true),
        SettingsAction::SelectSkill(skill) => {
            app.settings.skill_detail_enter.restart();
            if let (Some(ws), Some(bridge)) = (app.store.settings_workspace(), app.bridge.as_ref()) {
                bridge.read_text_file(ws.to_owned(), normalize_path(&skill.path));
            }
            app.settings.selected_skill = Some(skill);
        }
        SettingsAction::BackToSkills => app.settings.selected_skill = None,
        SettingsAction::ToggleSkillSource => {
            app.settings.skill_show_source = !app.settings.skill_show_source;
        }
        SettingsAction::RetrySkillDetail => {
            if let (Some(skill), Some(ws), Some(bridge)) =
                (app.settings.selected_skill.as_ref(), app.store.settings_workspace(), app.bridge.as_ref())
            {
                let ws = ws.to_owned();
                app.store.pending.file_reads.remove(&workspace_doc_key(&ws, &skill.path));
                bridge.read_text_file(ws, normalize_path(&skill.path));
            }
        }
        SettingsAction::SelectInstructionsTarget(target) => {
            app.store.pending.instructions_save_seq = None;
            app.settings.instructions_error = None;
            app.settings.instructions_target = target;
            app.settings.instructions_enter.restart();
            fetch_settings_section(app, SettingsSection::Instructions);
        }
        SettingsAction::SaveInstructions => {
            let key = app.settings.instructions_key();
            if let (Some(draft), Some(bridge)) = (app.settings.instructions_drafts.get(&key), &app.bridge)
                && app.store.begin_pending(PendingAction::SaveInstructions(key))
            {
                let target = app.settings.instructions_target.clone();
                let seq = app.store.begin_save_instructions(target.as_deref());
                app.store.pending.instructions_save_seq = Some(seq);
                bridge.save_instructions(target, draft.editor.text.clone(), seq);
            }
        }
    }
}

pub(super) fn sync_settings_after_state_change(app: &mut DesktopApp) -> bool {
    app.settings.invalidate_discovery_if_changed(&mut app.store);

    let current_inst_key = app.settings.instructions_key();
    if app.store.ui.settings_modal_open {
        app.settings.sync_from_store(&app.store);
        app.settings.sync_instruction_draft(&app.store, current_inst_key.clone());
        if let Some(ws) = app.store.settings_workspace() {
            if app.store.backend.skills.get(ws, Instant::now()).is_some() {
                app.settings.skill_loading = false;
                app.settings.skill_error = None;
            } else if let Some(err) = app.store.pending.skills_errors.get(&workspace_key(ws)) {
                app.settings.skill_loading = false;
                app.settings.skill_error = Some(err.clone());
            }
        }
        if let Some(err) = app.store.pending.instructions_errors.get(&current_inst_key) {
            app.settings.instructions_loading = false;
            app.settings.instructions_error = Some(err.clone());
        }
    }
    if let Some(result) = app.store.pending.take_discovery_result()
        && app.store.ui.settings_modal_open
        && let Some(form) = app.settings.provider_editor.as_mut()
    {
        form.failure = match result {
            Ok(models) if models.is_empty() => Some("未获取到任何模型。".to_owned()),
            Ok(candidates) => {
                app.settings.discovered_models =
                    Some(DiscoveredModels { candidates, picked: Default::default() });
                app.settings.sub_dialog_enter.restart();
                None
            }
            Err(err) => Some(err),
        };
    }
    let mut needs_context_refresh = false;
    for comp in std::mem::take(&mut app.store.pending.settings_completions) {
        match comp {
            SettingsCompletion::ProviderSaved(saved_pid) => {
                finish_provider_edit(app, &saved_pid);
                needs_context_refresh = true;
            }
            SettingsCompletion::ProviderRemoved(removed_pid) => {
                if app
                    .settings
                    .provider_confirm_remove
                    .as_ref()
                    .is_some_and(|p| p.provider_id == removed_pid)
                {
                    app.settings.provider_confirm_remove = None;
                }
                finish_provider_edit(app, &removed_pid);
                needs_context_refresh = true;
            }
            SettingsCompletion::WebSearchSaved { key_hash } => {
                if key_hash == crate::state::content_hash(&app.settings.web_search_key.text) {
                    app.settings.web_search_key = TextEdit::new("");
                    app.settings.web_search_clear_key = false;
                }
                needs_context_refresh = true;
            }
            SettingsCompletion::McpSaved { server_id, error } => {
                let matches_editor =
                    app.settings.mcp_editor.as_ref().is_some_and(|e| e.server_id.text.trim() == server_id);
                if let Some(err) = error {
                    app.settings.mcp_error = Some(err);
                } else {
                    if matches_editor {
                        app.settings.mcp_editor = None;
                        app.settings.mcp_error = None;
                    }
                    needs_context_refresh = true;
                }
            }
            SettingsCompletion::InstructionsSaved { seq, target_key, error } => {
                let succeeded = error.is_none();
                if app.store.pending.instructions_save_seq == Some(seq) && target_key == current_inst_key {
                    app.store.pending.instructions_save_seq = None;
                    app.settings.instructions_error = error;
                }
                if succeeded {
                    needs_context_refresh = true;
                }
            }
        }
    }
    needs_context_refresh
}
