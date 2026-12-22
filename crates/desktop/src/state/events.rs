use std::collections::BTreeSet;
use std::time::Instant;

use protocol::{HistoryItem, SessionReadResult, StreamEvent};

use crate::bridge::{Bridge, BridgeEvent};
use crate::state::copy::READ_MODELS_ERROR_MESSAGE;
use crate::state::drafts::DraftWrite;
use crate::state::execution::SessionContext;
use crate::state::prefs::ViewportAnchor;
use crate::state::sync::{accept_model_catalog, accept_session_read, accept_session_start};
use crate::state::workspace::{self, workspace_key};
use crate::state::{
    AppStore, InstructionsSaveCompletion, LoadStatus, McpSaveCompletion, ORIGIN_ATTACHMENTS, PendingAction,
    RewindCompletion, ToastKind, origin_control, origin_delete_session, origin_remove_provider,
    origin_remove_workspace, origin_rename_session, origin_rewind, origin_save_provider, origin_session,
};

pub(super) fn dispatch_draft_write(bridge: &Bridge, write: DraftWrite) {
    match write {
        DraftWrite::Save { session_key, draft_json } => bridge.save_draft(session_key, draft_json),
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
                    && (self.sync.bootstrap.is_none() || frame.revision > self.sync.revision)
                    && let Some(b) = bridge
                    && !self.bootstrap_load.is_error()
                {
                    self.resync(b);
                    return true;
                }
                self.apply_stream_frame(frame)
            }
            BridgeEvent::Bootstrap { result } => {
                self.resyncing = false;
                match result {
                    Ok(bootstrap) => {
                        self.apply_bootstrap_result(bootstrap);
                        if let Some(session_id) = self.prefs.selected_session_id.clone() {
                            if let Some(b) = bridge {
                                self.request_session_read(session_id, b, true);
                            }
                        } else {
                            self.latest_read_id = None;
                            self.sync.session = None;
                            self.clear_timeline_cache();
                            self.session_load = LoadStatus::Idle;
                            if let Some(b) = bridge {
                                b.set_focused_session(None, Some(self.next_focus_seq()));
                            }
                        }
                        self.bootstrap_load = LoadStatus::Idle;
                        self.flush_queued_frames();
                    }
                    Err(err) => self.bootstrap_load = LoadStatus::Error(err.message),
                }
                true
            }
            BridgeEvent::SessionStarted { selection_request, result } => {
                let pending = PendingAction::SubmitSession(None);
                let origin = pending.origin();
                self.finish_pending(&pending);
                match result {
                    Ok(started) => {
                        let new_id = started.summary.thread_id.clone();
                        accept_session_start(&mut self.sync, started);
                        self.in_flight_submits.remove(&origin);
                        if selection_request == self.selection_request
                            && let Some(b) = bridge
                        {
                            self.select_session(&new_id, b);
                        }
                    }
                    Err(err) => {
                        self.restore_failed_submit(&origin, now);
                        self.report_error(err.message, origin);
                    }
                }
                true
            }
            BridgeEvent::SessionRead { request_id, session_id, result } => {
                if self.latest_read_id != Some(request_id) {
                    return false;
                }
                if self.prefs.selected_session_id.as_deref() != Some(session_id.as_str()) {
                    if self.prefs.selected_session_id.is_none() {
                        self.latest_read_id = None;
                        self.flush_queued_frames();
                    }
                    return false;
                }
                self.latest_read_id = None;
                self.pending_delta = None;
                match result {
                    Ok(read) => {
                        self.apply_session_read_ok(read);
                        self.session_load = LoadStatus::Idle;
                    }
                    Err(err) => {
                        self.sync.session = None;
                        self.clear_timeline_cache();
                        self.session_load = LoadStatus::Error(err.message);
                    }
                }
                self.flush_queued_frames();
                true
            }
            BridgeEvent::SessionContextInspected { request_id, result } => {
                // Successful inspections deliver modules separately via ContextLoaded.
                if let Err(err) = result
                    && let Some(session) = self.sync.session.as_mut()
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
                        self.in_flight_submits.remove(&origin);
                    }
                    Err(err) => {
                        self.restore_failed_submit(&origin, now);
                        self.report_error(err.message, origin);
                    }
                }
                true
            }
            BridgeEvent::SessionRenamed { session_id, result } => {
                let origin = origin_rename_session(&session_id);
                self.finish_pending(&PendingAction::RenameSession(session_id));
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::SessionDeleted { session_id, result } => {
                let origin = origin_delete_session(&session_id);
                self.finish_pending(&PendingAction::DeleteSession(session_id.clone()));
                match result {
                    Ok(()) => {
                        self.prefs.viewport_anchors.remove(&session_id);
                        self.question_drafts.remove(&session_id);
                        self.prune_session_caches(&session_id);
                        let write = self.drafts.remove(vec![session_id]);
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
                let origin = origin_control(Some(&session_id), &item_id);
                self.finish_pending(&PendingAction::AnswerQuestion {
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
                let origin = origin_session(Some(&session_id));
                self.finish_pending(&PendingAction::AbortSession(session_id));
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::SessionCompacted { session_id, result } => {
                let origin = origin_session(Some(&session_id));
                self.finish_pending(&PendingAction::CompactSession(session_id));
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::SessionSettingsUpdated { session_id, selection, result } => {
                let origin = origin_session(Some(&session_id));
                self.finish_pending(&PendingAction::UpdateSessionSettings(session_id));
                match result {
                    Ok(()) => {
                        self.prefs.last_model_selection = Some(selection);
                        if let Some(b) = bridge {
                            self.save_prefs_now(b);
                        }
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::WorkspaceAdded { result, .. } => {
                let origin = PendingAction::AddWorkspace.origin();
                self.finish_pending(&PendingAction::AddWorkspace);
                match result {
                    Ok(ws) => self.new_task(Some(workspace_key(&ws.root)), bridge),
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::WorkspaceRemoved { root, result } => {
                let origin = origin_remove_workspace(&root);
                self.finish_pending(&PendingAction::RemoveWorkspace(root.clone()));
                let key = workspace_key(&root);
                match result {
                    Ok(()) => {
                        let mut removed_ids: Vec<String> = self
                            .sync
                            .bootstrap
                            .as_ref()
                            .and_then(|b| b.sessions_by_workspace.get(&key))
                            .map(|list| list.iter().map(|s| s.thread_id.clone()).collect())
                            .unwrap_or_default();
                        if let Some(snap) = self.recently_removed_ws_sessions.remove(&key) {
                            for id in snap {
                                if !removed_ids.contains(&id) {
                                    removed_ids.push(id);
                                }
                            }
                        }
                        self.workspace_changes.clear(Some(&root));
                        self.skills.invalidate(Some(&root));
                        self.file_tabs.close_workspace_changes(&root);
                        let doc_prefix = format!("{key}\0");
                        self.open_documents.retain(|k, _| !k.starts_with(&doc_prefix));
                        self.failed_file_tabs.retain(|k, _| !k.starts_with(&doc_prefix));
                        self.context_preview.remove(&key);
                        self.context_preview_errors.remove(&key);
                        self.context_preview_req_seq.remove(&key);
                        self.changes_version_by_ws.remove(&key);
                        for id in &removed_ids {
                            self.prefs.viewport_anchors.remove(id);
                            self.question_drafts.remove(id);
                            self.prune_session_caches(id);
                        }
                        self.prefs.sidebar_view.collapsed.retain(|id| id != &key && workspace_key(id) != key);
                        let write = self.drafts.remove(removed_ids);
                        if let Some(b) = bridge {
                            dispatch_draft_write(b, write);
                            self.save_prefs_now(b);
                        }
                    }
                    Err(err) => {
                        self.recently_removed_ws_sessions.remove(&key);
                        self.report_error(err.message, origin);
                    }
                }
                true
            }
            BridgeEvent::ChangedFilesLoaded { workspace_root, seq, result } => {
                if let Ok(files) = result {
                    self.workspace_changes.store_changed_files(&workspace_root, seq, files);
                }
                true
            }
            BridgeEvent::FileDiffLoaded { workspace_root, path, seq, result } => {
                match result {
                    Ok(diff) => {
                        self.workspace_changes.store_diff(&workspace_root, &path, seq, diff);
                    }
                    Err(err) => {
                        self.failed_diffs.push((workspace_root, path, err.message.clone()));
                        self.push_toast(ToastKind::Error, err.message);
                    }
                }
                true
            }
            BridgeEvent::SessionsSearched { query, result } => {
                if query != self.search_query {
                    return false;
                }
                match result {
                    Ok(hits) => self.search_results = hits,
                    Err(err) => self.push_toast(ToastKind::Error, err.message),
                }
                true
            }
            BridgeEvent::BranchSwitched { session_id, result } => {
                let origin = origin_session(Some(&session_id));
                self.finish_pending(&PendingAction::SwitchBranch(session_id.clone()));
                self.finish_buffering_session(&session_id);
                match result {
                    Ok(read) => self.apply_rewound_session(read, now, bridge),
                    Err(err) => self.report_error(err.message, origin),
                }
                self.flush_queued_frames();
                true
            }
            BridgeEvent::SessionRewound { session_id, message_id, edit_seq, result } => {
                let origin = origin_rewind(&session_id);
                self.finish_pending(&PendingAction::RewindSession(session_id.clone()));
                self.finish_buffering_session(&session_id);
                match result {
                    Ok(read) => {
                        self.apply_rewound_session(read, now, bridge);
                        self.rewind_completions.push(RewindCompletion {
                            session_id,
                            message_id,
                            edit_seq,
                            error: None,
                        });
                    }
                    Err(err) => {
                        self.report_error(err.message.clone(), origin);
                        self.rewind_completions.push(RewindCompletion {
                            session_id,
                            message_id,
                            edit_seq,
                            error: Some(err.message),
                        });
                    }
                }
                self.flush_queued_frames();
                true
            }
            BridgeEvent::BackgroundTaskStopped { session_id, task_id, result } => {
                let origin = origin_control(Some(&session_id), &task_id);
                self.finish_pending(&PendingAction::StopBackgroundTask { session_id, task_id });
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::ContextPreviewLoaded { workspace_root, seq, result } => {
                let key = workspace_key(&workspace_root);
                if self.context_preview_req_seq.get(&key).is_some_and(|&expected| seq < expected) {
                    return false;
                }
                match result {
                    Ok(modules) => {
                        self.context_preview_errors.remove(&key);
                        self.context_preview.insert(key, modules);
                    }
                    Err(err) => {
                        self.context_preview_errors.insert(key, err.message);
                    }
                }
                true
            }
            BridgeEvent::ModelsRead { result } => {
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.sync, catalog);
                    }
                    Err(err) => self.push_toast(
                        ToastKind::Error,
                        if err.message.is_empty() {
                            READ_MODELS_ERROR_MESSAGE.to_owned()
                        } else {
                            err.message
                        },
                    ),
                }
                true
            }
            BridgeEvent::ProviderSaved { provider_id, result } => {
                let origin = origin_save_provider(&provider_id);
                self.finish_pending(&PendingAction::SaveProvider(provider_id.clone()));
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.sync, catalog);
                        self.provider_saved_ids.push(provider_id);
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::ProviderRemoved { provider_id, result } => {
                let origin = origin_remove_provider(&provider_id);
                self.finish_pending(&PendingAction::RemoveProvider(provider_id.clone()));
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.sync, catalog);
                        self.provider_removed_ids.push(provider_id);
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::WebSearchSaved { seq, result } => {
                let origin = PendingAction::SaveWebSearch.origin();
                self.finish_pending(&PendingAction::SaveWebSearch);
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.sync, catalog);
                        self.web_search_saved_seq = seq;
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::McpListed { workspace_root, result } => {
                match result {
                    Ok(servers) => {
                        self.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                    }
                    Err(err) => self.push_toast(ToastKind::Error, err.message),
                }
                true
            }
            BridgeEvent::McpRemoved { workspace_root, result } => {
                match result {
                    Ok(servers) => {
                        self.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                        self.refresh_context_preview(bridge);
                    }
                    Err(err) => self.push_toast(ToastKind::Error, err.message),
                }
                true
            }
            BridgeEvent::McpSaved { workspace_root, server_id, result } => {
                self.finish_pending(&PendingAction::SaveMcp(server_id.clone()));
                match result {
                    Ok(servers) => {
                        self.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                        self.mcp_save_completions.push(McpSaveCompletion { server_id, error: None });
                    }
                    Err(err) => {
                        self.push_toast(ToastKind::Error, err.message.clone());
                        self.mcp_save_completions
                            .push(McpSaveCompletion { server_id, error: Some(err.message) });
                    }
                }
                true
            }
            BridgeEvent::McpReconnected { workspace_root, server_id, result } => {
                match result {
                    Ok(updated) => {
                        let key = workspace_root.map(|r| workspace_key(&r));
                        let list = self.mcp_servers.entry(key).or_default();
                        if let Some(existing) = list.iter_mut().find(|s| s.server.server_id == server_id) {
                            *existing = updated;
                        } else {
                            list.push(updated);
                        }
                        self.refresh_context_preview(bridge);
                    }
                    Err(err) => self.push_toast(ToastKind::Error, err.message),
                }
                true
            }
            BridgeEvent::SkillsListed { workspace_root, result } => {
                let key = workspace_key(&workspace_root);
                match result {
                    Ok(catalog) => {
                        self.skills_errors.remove(&key);
                        self.skills.insert(&workspace_root, catalog, now);
                        self.refresh_context_preview(bridge);
                    }
                    Err(err) => {
                        self.skills_errors.insert(key, err.message.clone());
                        self.push_toast(ToastKind::Error, err.message);
                    }
                }
                true
            }
            BridgeEvent::InstructionsRead { workspace_root, result } => {
                let key = workspace_root.map(|r| workspace_key(&r));
                match result {
                    Ok(doc) => {
                        self.instructions_errors.remove(&key);
                        self.instructions.insert(key, doc);
                    }
                    Err(err) => {
                        self.instructions_errors.insert(key, err.message.clone());
                        self.push_toast(ToastKind::Error, err.message);
                    }
                }
                true
            }
            BridgeEvent::InstructionsSaved { workspace_root, seq, result } => {
                if seq < self.instructions_save_req_seq {
                    return false;
                }
                let key = workspace_root.map(|r| workspace_key(&r));
                match result {
                    Ok(doc) => {
                        self.instructions_errors.remove(&key);
                        self.instructions.insert(key.clone(), doc);
                        self.instructions_save_completions.push(InstructionsSaveCompletion {
                            seq,
                            target_key: key,
                            error: None,
                        });
                    }
                    Err(err) => {
                        self.instructions_errors.insert(key.clone(), err.message.clone());
                        self.push_toast(ToastKind::Error, err.message.clone());
                        self.instructions_save_completions.push(InstructionsSaveCompletion {
                            seq,
                            target_key: key,
                            error: Some(err.message),
                        });
                    }
                }
                true
            }
            BridgeEvent::TextFileRead { cwd, path, result } => {
                let key = format!("{}\0{}", workspace_key(&cwd), workspace::normalize_path(&path));
                match result {
                    Ok(doc) => {
                        self.failed_file_tabs.remove(&key);
                        self.open_documents.insert(key, doc);
                    }
                    Err(err) => {
                        self.failed_file_tabs.insert(key, err.message.clone());
                        self.push_toast(ToastKind::Error, err.message);
                    }
                }
                true
            }
            BridgeEvent::SessionImageRead { session_id, image_id, result } => {
                let key = (session_id.clone(), image_id.clone());
                self.pending_session_image_reads.remove(&key);
                match result {
                    Ok(data_url) => {
                        self.failed_session_images.remove(&key);
                        self.insert_session_image(session_id, image_id, data_url);
                        true
                    }
                    Err(_) => {
                        self.failed_session_images.insert(key);
                        true
                    }
                }
            }
            BridgeEvent::ImageDecoded { key, result } => match result {
                Ok((w, h, rgba)) => {
                    self.decoded_image_queue.push((key, w, h, rgba));
                    true
                }
                Err(_) => false,
            },
            BridgeEvent::DirectoryPicked(Some(path)) => {
                if let Some(b) = bridge
                    && self.begin_pending(PendingAction::AddWorkspace)
                {
                    b.add_workspace(path);
                }
                true
            }
            BridgeEvent::DirectoryPicked(None) => false,
            BridgeEvent::FilesPicked { draft_key, paths } => {
                if let Some(b) = bridge {
                    for path in paths {
                        b.read_attachment_image_async(draft_key.clone(), path);
                    }
                }
                false
            }
            BridgeEvent::AttachmentRead { draft_key, path, result } => match result {
                Ok(Some(image)) => {
                    let mut draft = self.drafts.get(&draft_key).clone();
                    draft.images.push(image);
                    self.drafts.set(&draft_key, draft, now);
                    true
                }
                Ok(None) => {
                    let norm = workspace::normalize_path(&path.to_string_lossy());
                    if !norm.is_empty() {
                        let mut draft = self.drafts.get(&draft_key).clone();
                        if !draft.files.contains(&norm) {
                            draft.files.push(norm);
                            self.drafts.set(&draft_key, draft, now);
                        }
                        true
                    } else {
                        false
                    }
                }
                Err(msg) => {
                    self.report_error(msg, ORIGIN_ATTACHMENTS.to_owned());
                    true
                }
            },
            BridgeEvent::LocalPathOpened { result, .. } | BridgeEvent::LocalPathRevealed { result, .. } => {
                if let Err(err) = result {
                    self.push_toast(ToastKind::Error, err);
                    true
                } else {
                    false
                }
            }
            BridgeEvent::ModelsDiscovered { provider_id: _, seq, result } => {
                if seq < self.discover_models_req_seq {
                    return false;
                }
                self.discovered_models_result = Some((seq, result.map_err(|err| err.message)));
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
        if self.prefs.selected_session_id.as_deref() != Some(id.as_str()) {
            self.prefs.viewport_anchors.remove(&id);
            return;
        }
        if accept_session_read(&mut self.sync, result) {
            self.refresh_timeline_cache();
            if let Some(session) = self.sync.session.as_ref() {
                let valid_ids: BTreeSet<String> = session
                    .facts
                    .iter()
                    .flat_map(|t| t.items.iter())
                    .filter_map(|item| match item {
                        HistoryItem::Message { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .collect();
                let mut draft = self.drafts.get(&id).clone();
                let before = draft.annotations.len();
                draft.annotations.retain(|a| valid_ids.contains(&a.message_id));
                if draft.annotations.len() != before {
                    self.drafts.set(&id, draft, now);
                }
            }
            self.set_viewport_anchor(ViewportAnchor::Following, now);
        } else if let Some(b) = bridge {
            self.request_session_read(id, b, false);
        }
    }

    pub(super) fn restore_failed_submit(&mut self, origin: &str, now: Instant) {
        if let Some((key, draft)) = self.in_flight_submits.remove(origin)
            && !self.drafts.get(&key).has_content()
        {
            self.drafts.set(&key, draft, now);
            self.restore_draft_seq += 1;
        }
    }

    pub(super) fn retain_question_draft(&mut self, session_id: &str, item_id: Option<&str>) {
        if let Some(existing) = self.question_drafts.get(session_id)
            && Some(existing.item_id.as_str()) != item_id
        {
            self.question_drafts.remove(session_id);
        }
    }
}
