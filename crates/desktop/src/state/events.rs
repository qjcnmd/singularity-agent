use std::collections::BTreeSet;
use std::time::Instant;

use protocol::{HistoryItem, SessionReadResult, StreamEvent};

use crate::bridge::{Bridge, BridgeEvent};
use crate::state::copy::READ_MODELS_ERROR_MESSAGE;
use crate::state::drafts::DraftWrite;
use crate::state::execution::SessionContext;
use crate::state::prefs::ViewportAnchor;
use crate::state::sync::{accept_model_catalog, accept_session_start};
use crate::state::workspace::{self, workspace_key};
use crate::state::{AppStore, LoadStatus, PendingAction, RewindCompletion, SettingsCompletion};

pub(super) fn dispatch_draft_write(bridge: &Bridge, write: DraftWrite) {
    match write {
        DraftWrite::Save { session_key, seq, draft_json } => bridge.save_draft(session_key, seq, draft_json),
        DraftWrite::Remove { session_keys } => bridge.remove_drafts(session_keys),
    }
}

impl AppStore {
    #[expect(
        clippy::cognitive_complexity,
        reason = "flat sequential bridge event router kept together for readability"
    )]
    pub fn apply_bridge_event(&mut self, event: BridgeEvent, bridge: Option<&Bridge>, now: Instant) -> bool {
        match event {
            BridgeEvent::Stream(frame) => {
                if matches!(frame.event, StreamEvent::Ready)
                    && (self.backend.sync.bootstrap.is_none() || frame.revision > self.backend.sync.revision)
                    && let Some(b) = bridge
                    && !self.pending.bootstrap_load.is_error()
                {
                    self.resync(b);
                    return true;
                }
                self.apply_stream_frame(frame)
            }
            BridgeEvent::Bootstrap { result, draft_keys } => {
                self.pending.resyncing = false;
                match result {
                    Ok(bootstrap) => {
                        self.apply_bootstrap_result_with_draft_keys(bootstrap, draft_keys);
                        if let Some(session_id) = self.backend.prefs.selected_session_id.clone() {
                            if let Some(b) = bridge {
                                self.request_session_read(session_id, b, true);
                            }
                        } else {
                            self.pending.latest_read_id = None;
                            self.backend.sync.session = None;
                            self.clear_timeline_cache();
                            self.pending.session_load = LoadStatus::Idle;
                            if let Some(b) = bridge {
                                b.set_focused_session(None, Some(self.next_focus_seq()));
                            }
                        }
                        self.pending.bootstrap_load = LoadStatus::Idle;
                    }
                    Err(err) => self.pending.bootstrap_load = LoadStatus::Error(err.message),
                }
                true
            }
            BridgeEvent::DraftRead { session_key, result } => {
                let active = self.draft_key() == Some(session_key.as_str());
                if self.backend.drafts.apply_loaded(&session_key, result.unwrap_or_default()) && active {
                    self.ui.restore_draft_seq += 1;
                    self.retain_branch_annotations(now);
                }
                // Even a missing or unreadable draft unlocks the composer.
                active
            }
            BridgeEvent::DraftSaved { session_key, seq, ok } => {
                self.backend.drafts.mark_saved(&session_key, seq, ok);
                false
            }
            BridgeEvent::SessionStarted { selection_request, result } => {
                let pending = PendingAction::SubmitSession(None);
                let origin = pending.origin();
                self.finish_pending(&pending);
                match result {
                    Ok(started) => {
                        let new_id = started.summary.thread_id.clone();
                        accept_session_start(&mut self.backend.sync, started);
                        self.pending.in_flight_submits.remove(&origin);
                        if selection_request == self.pending.selection_request
                            && let Some(b) = bridge
                        {
                            self.select_session(&new_id, b);
                        }
                    }
                    Err(err) => {
                        self.restore_failed_submit(&origin, now);
                        self.push_toast(err.message);
                    }
                }
                true
            }
            BridgeEvent::SessionRead { request_id, session_id, result } => {
                if self.pending.latest_read_id != Some(request_id) {
                    return false;
                }
                if self.backend.prefs.selected_session_id.as_deref() != Some(session_id.as_str()) {
                    if self.backend.prefs.selected_session_id.is_none() {
                        self.pending.latest_read_id = None;
                    }
                    return false;
                }
                self.pending.latest_read_id = None;
                self.ui.pending_delta = None;
                match result {
                    Ok(read) => {
                        if self.apply_session_read_ok(read) {
                            self.retain_branch_annotations(now);
                        }
                        self.pending.session_load = LoadStatus::Idle;
                    }
                    Err(err) => {
                        self.backend.sync.session = None;
                        self.clear_timeline_cache();
                        self.pending.session_load = LoadStatus::Error(err.message);
                    }
                }
                true
            }
            BridgeEvent::SessionContextInspected { request_id, result } => {
                if let Err(err) = result
                    && let Some(session) = self.backend.sync.session.as_mut()
                    && session.context == SessionContext::Loading(request_id)
                {
                    session.context = SessionContext::Failed(err.message);
                    return true;
                }
                false
            }
            BridgeEvent::SessionSubmitted { session_id, result } => {
                let pending = PendingAction::SubmitSession(session_id);
                let origin = pending.origin();
                self.finish_pending(&pending);
                match result {
                    Ok(()) => {
                        self.pending.in_flight_submits.remove(&origin);
                    }
                    Err(err) => {
                        self.restore_failed_submit(&origin, now);
                        self.push_toast(err.message);
                    }
                }
                true
            }
            BridgeEvent::SessionRenamed { session_id, result } => {
                let origin = self.finish_pending_origin(&PendingAction::RenameSession(session_id));
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::SessionDeleted { session_id, result } => {
                let origin = self.finish_pending_origin(&PendingAction::DeleteSession(session_id.clone()));
                match result {
                    Ok(()) => {
                        self.backend.prefs.viewport_anchors.remove(&session_id);
                        self.ui.question_drafts.remove(&session_id);
                        self.pending.in_flight_submits.remove(&super::origin_session(Some(&session_id)));
                        let write = self.backend.drafts.remove(vec![session_id]);
                        if let Some(b) = bridge {
                            dispatch_draft_write(b, write);
                            self.save_prefs_now(b);
                        }
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::QuestionAnswered { session_id, item_id, result } => {
                let origin = self.finish_pending_origin(&PendingAction::AnswerQuestion {
                    session_id: session_id.clone(),
                    item_id,
                });
                match result {
                    Ok(()) => self.retain_question_draft(&session_id, None),
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::SessionAborted { session_id, result } => {
                self.finish_pending(&PendingAction::AbortSession(session_id));
                if let Err(err) = result {
                    self.push_toast(err.message);
                }
                true
            }
            BridgeEvent::SessionCompacted { session_id, result } => {
                self.finish_pending(&PendingAction::CompactSession(session_id));
                if let Err(err) = result {
                    self.push_toast(err.message);
                }
                true
            }
            BridgeEvent::SessionSettingsUpdated { session_id, selection, result } => {
                self.finish_pending(&PendingAction::UpdateSessionSettings(session_id));
                match result {
                    Ok(()) => {
                        self.backend.prefs.last_model_selection = Some(selection);
                        if let Some(b) = bridge {
                            self.save_prefs_now(b);
                        }
                    }
                    Err(err) => self.push_toast(err.message),
                }
                true
            }
            BridgeEvent::WorkspaceAdded { result, .. } => {
                self.finish_pending(&PendingAction::AddWorkspace);
                match result {
                    Ok(ws) => self.new_task(Some(workspace_key(&ws.root)), bridge),
                    Err(err) => self.push_toast(err.message),
                }
                true
            }
            BridgeEvent::WorkspaceRemoved { root, result } => {
                let origin = self.finish_pending_origin(&PendingAction::RemoveWorkspace(root.clone()));
                let key = workspace_key(&root);
                match result {
                    Ok(()) => {
                        let mut removed_ids: Vec<String> = self
                            .backend
                            .sync
                            .bootstrap
                            .as_ref()
                            .and_then(|b| b.sessions_by_workspace.get(&key))
                            .map(|list| list.iter().map(|s| s.thread_id.clone()).collect())
                            .unwrap_or_default();
                        if let Some(snap) = self.ui.recently_removed_ws_sessions.remove(&key) {
                            for id in snap {
                                if !removed_ids.contains(&id) {
                                    removed_ids.push(id);
                                }
                            }
                        }
                        self.backend.workspace_changes.remove_workspace(&root);
                        self.backend.skills.invalidate(Some(&root));
                        self.backend.file_tabs.close_workspace_changes(&root);
                        self.backend.open_documents.retain(|(ws, _), _| ws != &key);
                        self.pending.failed_file_tabs.retain(|(ws, _), _| ws != &key);
                        self.backend.context_preview.remove(&key);
                        self.pending.context_preview_errors.remove(&key);
                        self.pending.context_preview_req_seq.remove(&key);
                        self.backend.changes_version_by_ws.remove(&key);
                        for id in &removed_ids {
                            self.backend.prefs.viewport_anchors.remove(id);
                            self.ui.question_drafts.remove(id);
                            self.pending.in_flight_submits.remove(&super::origin_session(Some(id)));
                        }
                        self.backend
                            .prefs
                            .sidebar_view
                            .collapsed
                            .retain(|id| id != &key && workspace_key(id) != key);
                        let write = self.backend.drafts.remove(removed_ids);
                        if let Some(b) = bridge {
                            dispatch_draft_write(b, write);
                            self.save_prefs_now(b);
                        }
                    }
                    Err(err) => {
                        self.ui.recently_removed_ws_sessions.remove(&key);
                        self.report_error(err.message, origin);
                    }
                }
                true
            }
            BridgeEvent::ChangedFilesLoaded { workspace_root, seq, result } => {
                self.backend.workspace_changes.finish_files(&workspace_root, seq, result.ok())
            }
            BridgeEvent::FileDiffLoaded { workspace_root, path, seq, result } => self
                .backend
                .workspace_changes
                .finish_diff(&workspace_root, &path, seq, result.map_err(|err| err.message)),
            BridgeEvent::SessionsSearched { query, result } => {
                if query != self.backend.search_query {
                    return false;
                }
                match result {
                    Ok(hits) => self.backend.search_results = Some(hits),
                    Err(err) => self.push_toast(err.message),
                }
                true
            }
            BridgeEvent::BranchSwitched { session_id, result } => {
                self.finish_pending(&PendingAction::SwitchBranch(session_id));
                match result {
                    Ok(read) => self.apply_rewound_session(read, now, bridge),
                    Err(err) => self.push_toast(err.message),
                }
                true
            }
            BridgeEvent::SessionRewound { session_id, message_id, edit_seq, result } => {
                self.finish_pending(&PendingAction::RewindSession(session_id.clone()));
                match result {
                    Ok(read) => {
                        self.apply_rewound_session(read, now, bridge);
                        self.pending.rewind_completions.push(RewindCompletion {
                            session_id,
                            message_id,
                            edit_seq,
                            error: None,
                        });
                    }
                    Err(err) => {
                        self.pending.rewind_completions.push(RewindCompletion {
                            session_id,
                            message_id,
                            edit_seq,
                            error: Some(err.message),
                        });
                    }
                }
                true
            }
            BridgeEvent::SubagentRead { seq, result } => {
                if let Some(detail) =
                    self.backend.sync.session.as_mut().and_then(|s| s.subagent_detail.as_mut())
                    && detail.seq == Some(seq)
                {
                    detail.history = Some(result);
                    return true;
                }
                false
            }
            BridgeEvent::SubagentStopped { session_id, agent_id, result } => {
                let origin =
                    self.finish_pending_origin(&PendingAction::StopSubagent { session_id, agent_id });
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::BackgroundTaskStopped { session_id, task_id, result } => {
                let origin =
                    self.finish_pending_origin(&PendingAction::StopBackgroundTask { session_id, task_id });
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::ContextPreviewLoaded { workspace_root, seq, result } => {
                let key = workspace_key(&workspace_root);
                if self.pending.context_preview_req_seq.get(&key) != Some(&seq) {
                    return false;
                }
                self.pending.context_preview_req_seq.remove(&key);
                match result {
                    Ok(modules) => {
                        self.pending.context_preview_errors.remove(&key);
                        self.backend.context_preview.insert(key, modules);
                    }
                    Err(err) => {
                        self.pending.context_preview_errors.insert(key, err.message);
                    }
                }
                true
            }
            BridgeEvent::ModelsRead { result } => {
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.backend.sync, catalog);
                    }
                    Err(err) => self.push_toast(if err.message.is_empty() {
                        READ_MODELS_ERROR_MESSAGE.to_owned()
                    } else {
                        err.message
                    }),
                }
                true
            }
            BridgeEvent::ProviderSaved { provider_id, result } => {
                let origin = self.finish_pending_origin(&PendingAction::SaveProvider(provider_id.clone()));
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.backend.sync, catalog);
                        self.pending
                            .settings_completions
                            .push(SettingsCompletion::ProviderSaved(provider_id));
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::ProviderRemoved { provider_id, result } => {
                let origin = self.finish_pending_origin(&PendingAction::RemoveProvider(provider_id.clone()));
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.backend.sync, catalog);
                        self.pending
                            .settings_completions
                            .push(SettingsCompletion::ProviderRemoved(provider_id));
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::WebSearchSaved { seq, result } => {
                let Some((_, key_hash)) =
                    self.pending.web_search_saving.take_if(|(pending_seq, _)| *pending_seq == seq)
                else {
                    return false;
                };
                let origin = self.finish_pending_origin(&PendingAction::SaveWebSearch);
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.backend.sync, catalog);
                        self.pending
                            .settings_completions
                            .push(SettingsCompletion::WebSearchSaved { key_hash });
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::SubagentSettings { result } => {
                self.finish_pending(&PendingAction::SaveSubagents);
                self.pending.subagent_settings_busy = false;
                match result {
                    Ok(options) => {
                        self.backend.subagent_options = Some(options);
                        self.ui.subagent_draft = None;
                        self.pending.subagent_settings_error = None;
                    }
                    Err(error) => self.pending.subagent_settings_error = Some(error.message),
                }
                true
            }
            BridgeEvent::McpListed { workspace_root, result } => {
                match result {
                    Ok(servers) => {
                        self.backend.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                    }
                    Err(err) => self.push_toast(err.message),
                }
                true
            }
            BridgeEvent::McpRemoved { workspace_root, server_id, result } => {
                self.finish_pending(&PendingAction::RemoveMcp(server_id));
                match result {
                    Ok(servers) => {
                        self.backend.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                        self.refresh_context_preview(bridge);
                    }
                    Err(err) => self.push_toast(err.message),
                }
                true
            }
            BridgeEvent::McpSaved { workspace_root, server_id, result } => {
                self.finish_pending(&PendingAction::SaveMcp(server_id.clone()));
                match result {
                    Ok(servers) => {
                        self.backend.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                        self.pending
                            .settings_completions
                            .push(SettingsCompletion::McpSaved { server_id, error: None });
                    }
                    Err(err) => {
                        self.pending
                            .settings_completions
                            .push(SettingsCompletion::McpSaved { server_id, error: Some(err.message) });
                    }
                }
                true
            }
            BridgeEvent::McpReconnected { workspace_root, server_id, result } => {
                match result {
                    Ok(updated) => {
                        let key = workspace_root.map(|r| workspace_key(&r));
                        let list = self.backend.mcp_servers.entry(key).or_default();
                        if let Some(existing) = list.iter_mut().find(|s| s.server.server_id == server_id) {
                            *existing = updated;
                        } else {
                            list.push(updated);
                        }
                        self.refresh_context_preview(bridge);
                    }
                    Err(err) => self.push_toast(err.message),
                }
                true
            }
            BridgeEvent::SkillsListed { workspace_root, result } => {
                let key = workspace_key(&workspace_root);
                match result {
                    Ok(catalog) => {
                        self.pending.skills_errors.remove(&key);
                        self.backend.skills.insert(&workspace_root, catalog, now);
                        self.refresh_context_preview(bridge);
                    }
                    Err(err) => {
                        self.pending.skills_errors.insert(key, err.message);
                    }
                }
                true
            }
            BridgeEvent::InstructionsRead { workspace_root, result } => {
                let key = workspace_root.map(|r| workspace_key(&r));
                match result {
                    Ok(doc) => {
                        self.pending.instructions_errors.remove(&key);
                        self.backend.instructions.insert(key, doc);
                    }
                    Err(err) => {
                        self.pending.instructions_errors.insert(key, err.message);
                    }
                }
                true
            }
            BridgeEvent::InstructionsSaved { workspace_root, seq, result } => {
                let key = workspace_root.map(|r| workspace_key(&r));
                if self.pending.instructions_save_req_seq.get(&key).is_some_and(|&latest| seq < latest) {
                    return false;
                }
                self.finish_pending(&PendingAction::SaveInstructions(key.clone()));
                match result {
                    Ok(doc) => {
                        self.pending.instructions_errors.remove(&key);
                        self.backend.instructions.insert(key.clone(), doc);
                        self.pending.settings_completions.push(SettingsCompletion::InstructionsSaved {
                            seq,
                            target_key: key,
                            error: None,
                        });
                    }
                    Err(err) => {
                        self.pending.instructions_errors.insert(key.clone(), err.message.clone());
                        self.pending.settings_completions.push(SettingsCompletion::InstructionsSaved {
                            seq,
                            target_key: key,
                            error: Some(err.message),
                        });
                    }
                }
                true
            }
            BridgeEvent::TextFileRead { cwd, path, result } => {
                let key = workspace::workspace_doc_key(&cwd, &path);
                match result {
                    Ok(doc) => {
                        self.pending.failed_file_tabs.remove(&key);
                        self.backend.open_documents.insert(key, doc);
                    }
                    Err(err) => {
                        self.pending.failed_file_tabs.insert(key, err.message);
                    }
                }
                true
            }
            BridgeEvent::ImageDecoded { key, result } => {
                self.ui.decoded_image_queue.push((key, result));
                true
            }
            BridgeEvent::ImageReloadRequested(key) => {
                self.ui.reload_image_queue.push(key);
                true
            }
            BridgeEvent::DirectoryPicked(Some(path)) => {
                if let Some(b) = bridge
                    && self.begin_pending(PendingAction::AddWorkspace)
                {
                    b.add_workspace(path);
                }
                true
            }
            BridgeEvent::DirectoryPicked(None) => false,
            BridgeEvent::FilesPicked { draft_key, .. } | BridgeEvent::AttachmentRead { draft_key, .. }
                if !self.backend.drafts.accepts_attachment(&draft_key) =>
            {
                false
            }
            BridgeEvent::FilesPicked { draft_key, paths } => {
                if let Some(b) = bridge {
                    for path in paths {
                        b.read_attachment_image_async(&draft_key, path);
                    }
                }
                false
            }
            BridgeEvent::AttachmentRead { draft_key, path, result } => match result {
                Ok(Some(image)) => {
                    self.backend.drafts.edit(&draft_key, now, |draft| {
                        draft.images.push(image);
                        true
                    });
                    true
                }
                Ok(None) => {
                    let norm = workspace::normalize_path(&path.to_string_lossy());
                    if !norm.is_empty() {
                        self.backend.drafts.edit(&draft_key, now, |draft| {
                            if draft.files.contains(&norm) {
                                return false;
                            }
                            draft.files.push(norm);
                            true
                        });
                        true
                    } else {
                        false
                    }
                }
                Err(msg) => {
                    self.push_toast(msg);
                    true
                }
            },
            BridgeEvent::LocalPathOpened { result, .. } | BridgeEvent::LocalPathRevealed { result, .. } => {
                if let Err(err) = result {
                    self.push_toast(err);
                    true
                } else {
                    false
                }
            }
            BridgeEvent::ModelsDiscovered { provider_id: _, seq, result } => {
                if seq < self.pending.discover_models_req_seq {
                    return false;
                }
                self.pending.discovered_models_result = Some((seq, result.map_err(|err| err.message)));
                true
            }
        }
    }

    pub(super) fn apply_rewound_session(
        &mut self,
        result: SessionReadResult,
        now: Instant,
        bridge: Option<&Bridge>,
    ) {
        let id = result.history.summary.thread_id.clone();
        self.clear_pending_delta_for(&id);
        if self.backend.prefs.selected_session_id.as_deref() != Some(id.as_str()) {
            self.backend.prefs.viewport_anchors.remove(&id);
            return;
        }
        if self.apply_session_read_ok(result) {
            self.retain_branch_annotations(now);
            self.set_viewport_anchor(ViewportAnchor::Following, now);
        } else if let Some(b) = bridge {
            self.request_session_read(id, b, false);
        }
    }

    // History and draft reads can finish in either order after a branch switch off screen.
    fn retain_branch_annotations(&mut self, now: Instant) {
        let Some(session) = self.backend.sync.session.as_ref() else {
            return;
        };
        let id = &session.summary.thread_id;
        if self.active_session_id() != Some(id.as_str()) || self.backend.drafts.get(id).annotations.is_empty()
        {
            return;
        }
        let valid_ids: BTreeSet<&str> = session
            .facts
            .iter()
            .flat_map(|turn| &turn.items)
            .filter_map(|item| match item {
                HistoryItem::Message { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        self.backend.drafts.edit(id, now, |draft| {
            let before = draft.annotations.len();
            draft.annotations.retain(|a| valid_ids.contains(a.message_id.as_str()));
            draft.annotations.len() != before
        });
    }

    pub(super) fn restore_failed_submit(&mut self, origin: &str, now: Instant) {
        if let Some((key, draft)) = self.pending.in_flight_submits.remove(origin)
            && self.backend.drafts.is_ready(&key)
            && !self.backend.drafts.get(&key).has_content()
        {
            self.backend.drafts.set(&key, draft, now);
            self.ui.restore_draft_seq += 1;
        }
    }

    pub(super) fn retain_question_draft(&mut self, session_id: &str, item_id: Option<&str>) {
        if let Some(existing) = self.ui.question_drafts.get(session_id)
            && Some(existing.item_id.as_str()) != item_id
        {
            self.ui.question_drafts.remove(session_id);
        }
    }
}
