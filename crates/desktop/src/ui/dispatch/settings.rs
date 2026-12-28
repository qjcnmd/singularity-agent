use std::time::Instant;

use protocol::{McpServerInput, McpTransportConfig, ModelConfigurationInput, ProviderConfigurationInput};
use rune::TextEdit;

use crate::state::PendingAction;
use crate::state::models::{capacity_configuration_error, parse_capacity};
use crate::state::workspace::{normalize_path, workspace_doc_key, workspace_key};

use super::DesktopApp;

use super::{
    McpTransportKind, SettingsAction, SettingsSection, ensure_data_loaded, fetch_settings_section,
    rect_close, refresh_context_preview, settings_workspace, sync_instruction_draft,
};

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
            app.store.cancel_discover_models();
            if let Some(form) = app.settings.provider_editor.as_mut() {
                form.clear_discovery();
            }
            app.settings.discovered_models = None;
            app.settings.discovered_picked.clear();
            app.settings.protocol_picker_open = false;
            app.settings.expanded_subagent = None;
            app.store.ui.settings_modal_open = false;
            refresh_context_preview(app);
            ensure_data_loaded(app);
        }
        SettingsAction::SelectSection(section) => {
            if app.settings.active_section != section {
                app.settings.expanded_subagent = None;
                app.settings.active_section = section;
            }
            fetch_settings_section(app, section);
        }
        SettingsAction::SetTheme(theme) => app.store.set_theme(theme, app.bridge.as_ref()),
        SettingsAction::SetModelPickerStyle(style) => {
            app.store.set_model_picker_style(style, app.bridge.as_ref());
        }
        SettingsAction::SetAccent(accent) => app.store.set_accent_color(accent, app.bridge.as_ref()),
        SettingsAction::SetMessageFontSize(size) => {
            let n = app.store.set_message_font_size(size, app.bridge.as_ref());
            app.settings.last_synced_font_size = n;
            app.settings.font_size_edit = TextEdit::new(crate::ui::settings::format_font_size(n));
        }
        SettingsAction::CommitFontSize => {
            if let Ok(parsed) = app.settings.font_size_edit.text.trim().parse::<f32>() {
                let n = app.store.set_message_font_size(parsed, app.bridge.as_ref());
                app.settings.last_synced_font_size = n;
                app.settings.font_size_edit = TextEdit::new(crate::ui::settings::format_font_size(n));
            }
        }
        SettingsAction::SetStepsDefaultExpanded(expanded) => {
            app.store.backend.prefs.steps_default_expanded = expanded;
            app.store.schedule_prefs_save(Instant::now());
        }
        SettingsAction::RefreshModels => {
            if let Some(bridge) = app.bridge.as_ref() {
                bridge.read_models();
            }
        }
        SettingsAction::OpenNewProvider => {
            app.store.cancel_discover_models();
            app.settings.discovered_models = None;
            app.settings.discovered_picked.clear();
            app.settings.protocol_picker_open = false;
            app.settings.provider_editor = Some(crate::ui::settings::ProviderFormState::new_blank());
        }
        SettingsAction::ToggleProvider(id) => {
            app.store.cancel_discover_models();
            app.settings.discovered_models = None;
            app.settings.discovered_picked.clear();
            app.settings.protocol_picker_open = false;
            if app
                .settings
                .provider_editor
                .as_ref()
                .is_some_and(|e| e.original_id.as_deref() == Some(id.as_str()))
            {
                app.settings.provider_editor = None;
            } else if let Some(p) = app
                .model_catalog()
                .and_then(|c| c.providers.iter().find(|p| p.provider_id == id))
                .cloned()
            {
                app.settings.provider_editor =
                    Some(crate::ui::settings::ProviderFormState::from_provider(&p));
            }
        }
        SettingsAction::CloseProviderEditor => {
            app.store.cancel_discover_models();
            app.settings.discovered_models = None;
            app.settings.discovered_picked.clear();
            app.settings.protocol_picker_open = false;
            app.settings.provider_editor = None;
        }
        SettingsAction::SetProviderProtocol(proto) => {
            if let Some(form) = app.settings.provider_editor.as_mut() {
                form.protocol = proto;
                form.invalidate_discovery_if_changed(&mut app.store);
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
                let provider_id = form.provider_id.text.trim().to_owned();
                let protocol = form.protocol;
                let base_url = form.base_url.text.trim().to_owned();
                let key = {
                    let t = form.api_key.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                let seq = app.store.begin_discover_models();
                form.begin_discovery(seq);
                if let Some(bridge) = app.bridge.as_ref() {
                    bridge.discover_models(provider_id, protocol, base_url, key, seq);
                }
            }
        }
        SettingsAction::ToggleDiscoveredModel(id) => app.settings.toggle_discovered(&id),
        SettingsAction::AdoptDiscoveredModels => app.settings.adopt_discovered(),
        SettingsAction::CloseDiscoveredModels => {
            app.settings.discovered_models = None;
            app.settings.discovered_picked.clear();
        }
        SettingsAction::OpenNewModel => {
            app.settings.sub_dialog_enter.restart();
            app.settings.model_editor = Some(crate::ui::settings::ModelFormState::new_blank());
        }
        SettingsAction::EditModel(idx) => {
            if let Some(m) = app.settings.provider_editor.as_ref().and_then(|f| f.models.get(idx)).cloned() {
                app.settings.sub_dialog_enter.restart();
                app.settings.model_editor = Some(crate::ui::settings::ModelFormState::from_model(idx, &m));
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
            if let (Some(m_form), Some(p_form)) =
                (app.settings.model_editor.as_mut(), app.settings.provider_editor.as_mut())
            {
                let id = m_form.model_id.text.trim().to_owned();
                if id.is_empty() {
                    m_form.error = Some("请输入模型 ID。".to_owned());
                    return;
                }
                let dup = p_form
                    .models
                    .iter()
                    .enumerate()
                    .any(|(i, m)| Some(i) != m_form.index && m.model_id == id);
                if dup {
                    m_form.error = Some(format!("模型 ID “{id}” 已存在。"));
                    return;
                }
                let max_ctx = parse_capacity(&m_form.context_text.text);
                let max_out = parse_capacity(&m_form.output_text.text);
                if let Some(err) = capacity_configuration_error(max_ctx, max_out) {
                    m_form.error = Some(err.to_owned());
                    return;
                }
                let cfg = ModelConfigurationInput {
                    model_id: id,
                    max_context_tokens: max_ctx,
                    max_output_tokens: max_out,
                    reasoning_variants: (!m_form.reasoning_variants.is_empty())
                        .then_some(m_form.reasoning_variants.clone()),
                    icon: m_form.icon.clone(),
                };
                let idx = m_form.index;
                if let Some(idx) = idx
                    && idx < p_form.models.len()
                {
                    p_form.models[idx] = cfg;
                } else {
                    p_form.models.push(cfg);
                }
                app.settings.model_editor = None;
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
            let existing_ids: Vec<String> = app
                .model_catalog()
                .map(|c| c.providers.iter().map(|p| p.provider_id.clone()).collect())
                .unwrap_or_default();
            if let (Some(form), Some(bridge)) = (app.settings.provider_editor.as_mut(), app.bridge.as_ref()) {
                let pid = form.provider_id.text.trim().to_owned();
                if pid.is_empty() {
                    form.failure = Some("请输入提供方 ID。".to_owned());
                    return;
                }
                if form.is_new && existing_ids.iter().any(|x| x == &pid) {
                    form.failure = Some(format!("提供方 ID “{pid}” 已存在。"));
                    return;
                }
                if form.base_url.text.trim().is_empty() {
                    form.failure = Some("请输入 API 地址。".to_owned());
                    return;
                }
                form.failure = None;
                let display_name = {
                    let t = form.display_name.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                let provider = ProviderConfigurationInput {
                    provider_id: pid.clone(),
                    display_name,
                    api_protocol: form.protocol,
                    base_url: form.base_url.text.trim().to_owned(),
                    models: form.models.clone(),
                };
                let key = {
                    let t = form.api_key.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                if !app.store.begin_pending(PendingAction::SaveProvider(pid)) {
                    return;
                }
                bridge.save_provider(provider, key);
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
            if !app.store.pending.subagent_settings_busy {
                app.store.ui.subagent_draft = Some(*draft);
                app.store.pending.subagent_settings_error = None;
            }
        }
        SettingsAction::SubagentAnchor(field, rect) => {
            if !rect_close(app.settings.subagent_anchors.get(&field).copied(), rect) {
                app.settings.subagent_anchors.insert(field, rect);
            }
        }
        SettingsAction::PickSubagentModel(action) => {
            use crate::ui::model_picker::ModelPickerAction;
            match action {
                ModelPickerAction::Close => app.settings.expanded_subagent = None,
                ModelPickerAction::OpenSettingsModels => {
                    handle_settings(app, SettingsAction::SelectSection(SettingsSection::Models));
                }
                _ => {
                    if let Some(options) = &app.store.backend.subagent_options {
                        let mut next =
                            app.store.ui.subagent_draft.clone().unwrap_or_else(|| options.settings.clone());
                        if let Some(mut model) = action
                            .selection(app.model_catalog(), super::super::settings::subagent_selection(&next))
                        {
                            next.reasoning_effort = model.reasoning.take();
                            next.model = Some(model);
                            handle_settings(app, SettingsAction::EditSubagents(Box::new(next)));
                        }
                    }
                }
            }
        }
        SettingsAction::ToggleSubagentField(field) => {
            if field == protocol::SubagentField::Model {
                app.settings.subagent_model = Default::default();
                app.settings.subagent_model.snap_open();
            }
            let expanded = &mut app.settings.expanded_subagent;
            *expanded = (*expanded != Some(field)).then_some(field);
        }
        SettingsAction::SaveSubagents => {
            if let Some(bridge) = app.bridge.as_ref()
                && let Some(draft) = app.store.subagent_settings_to_save().cloned()
                && app.store.begin_pending(PendingAction::SaveSubagents)
            {
                app.store.pending.subagent_settings_busy = true;
                bridge.subagent_settings(Some(draft));
            }
        }
        SettingsAction::SaveWebSearch => {
            if let Some(bridge) = app.bridge.as_ref() {
                if !app.store.begin_pending(PendingAction::SaveWebSearch) {
                    return;
                }
                let seq = app.store.begin_save_web_search();
                app.store.pending.web_search_saving =
                    Some((seq, super::image_content_hash(&app.settings.web_search_key.text)));
                let key = if app.settings.web_search_clear_key {
                    Some(String::new())
                } else {
                    let t = app.settings.web_search_key.text.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                };
                bridge.save_web_search(app.settings.web_search_url.text.trim().to_owned(), key, seq);
            }
        }
        SettingsAction::ToggleMcpServer(id) => app.settings.toggle_mcp_expanded(&id),
        SettingsAction::OpenNewMcp => {
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_editor = Some(crate::ui::settings::McpFormState::new_blank());
        }
        SettingsAction::EditMcp(input) => {
            app.settings.sub_dialog_enter.restart();
            app.settings.mcp_editor = Some(crate::ui::settings::McpFormState::from_server(&input));
        }
        SettingsAction::SetMcpTransportKind(kind) => {
            if let Some(f) = app.settings.mcp_editor.as_mut() {
                f.transport_kind = kind;
            }
        }
        SettingsAction::SaveMcp => {
            let ws_key = app.store.active_workspace().map(workspace_key);
            let existing_ids: Vec<String> = app
                .store
                .backend
                .mcp_servers
                .get(&ws_key)
                .map(|list| list.iter().map(|s| s.server.server_id.clone()).collect())
                .unwrap_or_default();
            if let (Some(form), Some(bridge)) = (app.settings.mcp_editor.as_ref(), app.bridge.as_ref()) {
                let sid = form.server_id.text.trim().to_owned();
                if sid.is_empty() {
                    app.settings.mcp_error = Some("请输入 MCP 服务 ID。".to_owned());
                    return;
                }
                if form.is_new && existing_ids.iter().any(|x| x == &sid) {
                    app.settings.mcp_error = Some(format!("MCP 服务 ID “{sid}” 已存在。"));
                    return;
                }
                let startup_timeout_sec: u64 = match form.startup_timeout.text.trim().parse() {
                    Ok(v) if v > 0 => v,
                    _ => {
                        app.settings.mcp_error = Some("启动超时须为正整数秒。".to_owned());
                        return;
                    }
                };
                let tool_timeout_sec: u64 = match form.tool_timeout.text.trim().parse() {
                    Ok(v) if v > 0 => v,
                    _ => {
                        app.settings.mcp_error = Some("工具超时须为正整数秒。".to_owned());
                        return;
                    }
                };
                let transport = match form.transport_kind {
                    McpTransportKind::Stdio => {
                        let args: Vec<String> = match serde_json::from_str(&form.args_json.text) {
                            Ok(v) => v,
                            Err(e) => {
                                app.settings.mcp_error = Some(format!("参数 JSON 无效：{e}"));
                                return;
                            }
                        };
                        let env = match serde_json::from_str(&form.env_json.text) {
                            Ok(v) => v,
                            Err(e) => {
                                app.settings.mcp_error = Some(format!("环境变量 JSON 无效：{e}"));
                                return;
                            }
                        };
                        McpTransportConfig::Stdio {
                            command: form.command.text.trim().to_owned(),
                            args,
                            cwd: {
                                let t = form.cwd.text.trim();
                                (!t.is_empty()).then(|| t.to_owned())
                            },
                            env,
                        }
                    }
                    McpTransportKind::Http => {
                        let headers = match serde_json::from_str(&form.headers_json.text) {
                            Ok(v) => v,
                            Err(e) => {
                                app.settings.mcp_error = Some(format!("请求头 JSON 无效：{e}"));
                                return;
                            }
                        };
                        McpTransportConfig::Http {
                            url: form.url.text.trim().to_owned(),
                            headers,
                        }
                    }
                };
                app.settings.mcp_error = None;
                if !app.store.begin_pending(PendingAction::SaveMcp(sid.clone())) {
                    return;
                }
                let server = McpServerInput {
                    server_id: sid,
                    transport,
                    startup_timeout_sec,
                    tool_timeout_sec,
                };
                bridge.mcp_save(app.store.active_workspace().map(str::to_owned), server);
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
        SettingsAction::RefreshSkills => {
            if let (Some(ws), Some(bridge)) = (settings_workspace(app), app.bridge.as_ref()) {
                app.settings.skill_loading = true;
                app.settings.skill_error = None;
                bridge.list_skills(ws, true);
            }
        }
        SettingsAction::SelectSkill(skill) => {
            app.settings.skill_detail_enter.restart();
            if let (Some(ws), Some(bridge)) = (settings_workspace(app), app.bridge.as_ref()) {
                bridge.read_text_file(ws, normalize_path(&skill.path));
            }
            app.settings.selected_skill = Some(skill);
        }
        SettingsAction::BackToSkills => app.settings.selected_skill = None,
        SettingsAction::ToggleSkillSource => {
            app.settings.skill_show_source = !app.settings.skill_show_source;
        }
        SettingsAction::RetrySkillDetail => {
            if let (Some(skill), Some(ws), Some(bridge)) =
                (app.settings.selected_skill.as_ref(), settings_workspace(app), app.bridge.as_ref())
            {
                let key = workspace_doc_key(&ws, &skill.path);
                app.store.pending.failed_file_tabs.remove(&key);
                bridge.read_text_file(ws, normalize_path(&skill.path));
            }
        }
        SettingsAction::SelectInstructionsTarget(target) => {
            app.store.pending.instructions_save_seq = None;
            app.settings.instructions_error = None;
            app.settings.instructions_target = target.clone();
            app.settings.instructions_enter.restart();
            sync_instruction_draft(app);
            if let Some(bridge) = app.bridge.as_ref() {
                let inst_key = target.as_deref().map(workspace_key);
                if !app.store.backend.instructions.contains_key(&inst_key) {
                    app.settings.instructions_loading = true;
                }
                bridge.read_instructions(target);
            }
        }
        SettingsAction::SaveInstructions => {
            let target = app.settings.instructions_target.clone();
            let key = target.as_deref().map(workspace_key).unwrap_or_else(|| "global".to_owned());
            if let Some(content) = app.settings.instructions_drafts.get(&key).map(|d| d.editor.text.clone())
                && app.bridge.is_some()
                && app
                    .store
                    .begin_pending(PendingAction::SaveInstructions(target.as_deref().map(workspace_key)))
            {
                let seq = app.store.begin_save_instructions(target.as_deref());
                app.store.pending.instructions_save_seq = Some(seq);
                if let Some(bridge) = app.bridge.as_ref() {
                    bridge.save_instructions(target, content, seq);
                }
            }
        }
    }
}

pub(super) fn sync_settings_after_state_change(app: &mut DesktopApp) -> bool {
    if let Some(form) = app.settings.provider_editor.as_mut() {
        form.invalidate_discovery_if_changed(&mut app.store);
    }

    if app.store.ui.settings_modal_open {
        app.settings.sync_from_store(&app.store);
        sync_instruction_draft(app);
        if let Some(ws) = settings_workspace(app) {
            let ws_key = workspace_key(&ws);
            if app.store.backend.skills.get(&ws, Instant::now()).is_some() {
                app.settings.skill_loading = false;
                app.settings.skill_error = None;
            } else if let Some(err) = app.store.pending.skills_errors.get(&ws_key) {
                app.settings.skill_loading = false;
                app.settings.skill_error = Some(err.clone());
            }
        }
        let inst_key = app.settings.instructions_target.as_deref().map(workspace_key);
        if let Some(err) = app.store.pending.instructions_errors.get(&inst_key) {
            app.settings.instructions_loading = false;
            app.settings.instructions_error = Some(err.clone());
        }
    }
    if let Some((seq, result)) = app.store.pending.discovered_models_result.take()
        && app.store.ui.settings_modal_open
        && let Some(p) = app.settings.provider_editor.as_mut()
        && p.discover_seq() == Some(seq)
    {
        p.clear_discovery();
        match result {
            Ok(models) => {
                p.failure = None;
                if models.is_empty() {
                    p.failure = Some("未获取到任何模型。".to_owned());
                } else {
                    app.settings.discovered_models = Some(models);
                    app.settings.discovered_picked.clear();
                    app.settings.sub_dialog_enter.restart();
                }
            }
            Err(err) => {
                p.failure = Some(err);
            }
        }
    }
    let mut needs_context_refresh = false;
    let current_inst_key = app.settings.instructions_target.as_deref().map(workspace_key);
    for comp in std::mem::take(&mut app.store.pending.settings_completions) {
        match comp {
            crate::state::SettingsCompletion::ProviderSaved(saved_pid) => {
                if app.settings.provider_editor.as_ref().is_some_and(|e| e.active_id() == saved_pid) {
                    app.settings.protocol_picker_open = false;
                    app.settings.provider_editor = None;
                }
                needs_context_refresh = true;
            }
            crate::state::SettingsCompletion::ProviderRemoved(removed_pid) => {
                if app
                    .settings
                    .provider_confirm_remove
                    .as_ref()
                    .is_some_and(|p| p.provider_id == removed_pid)
                {
                    app.settings.provider_confirm_remove = None;
                }
                if app.settings.provider_editor.as_ref().is_some_and(|e| e.active_id() == removed_pid) {
                    app.settings.provider_editor = None;
                    app.settings.protocol_picker_open = false;
                }
                needs_context_refresh = true;
            }
            crate::state::SettingsCompletion::WebSearchSaved { key_hash } => {
                if key_hash == super::image_content_hash(&app.settings.web_search_key.text) {
                    app.settings.web_search_key = TextEdit::new("");
                    app.settings.web_search_clear_key = false;
                }
                needs_context_refresh = true;
            }
            crate::state::SettingsCompletion::McpSaved { server_id, error } => {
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
            crate::state::SettingsCompletion::InstructionsSaved { seq, target_key, error } => {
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
