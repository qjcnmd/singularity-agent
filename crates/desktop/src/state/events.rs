use std::time::Instant;

use protocol::StreamEvent;

use crate::bridge::{Bridge, BridgeEvent};
use crate::state::copy::READ_MODELS_ERROR_MESSAGE;
use crate::state::drafts::DraftWrite;
use crate::state::sync::{accept_model_catalog, accept_session_start};
use crate::state::workspace::{self, workspace_key};
use crate::state::{
    AppStore, LoadStatus, ORIGIN_ATTACHMENTS, ORIGIN_DIRECTORY_PICKER, ORIGIN_WEB_SEARCH, ToastKind,
    origin_control, origin_delete_session, origin_remove_provider, origin_remove_workspace,
    origin_rename_session, origin_rewind, origin_save_provider, origin_session,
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
            BridgeEvent::Bootstrap(result) => {
                self.resyncing = false;
                match result {
                    Ok(bootstrap) => {
                        self.apply_bootstrap_result(bootstrap);
                        if let Some(session_id) = self.prefs.selected_session_id.clone() {
                            if let Some(b) = bridge {
                                let req = b.read_session(session_id, Some(self.next_focus_seq()));
                                self.latest_read_id = Some(req);
                                self.session_load = LoadStatus::Loading;
                            }
                        } else {
                            self.sync.session = None;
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
                self.finish_pending("session.submit", &origin_session(None));
                match result {
                    Ok(started) => {
                        let new_id = started.summary.thread_id.clone();
                        accept_session_start(&mut self.sync, started);
                        self.in_flight_submit = None;
                        if selection_request == self.selection_request
                            && let Some(b) = bridge
                        {
                            self.select_session(&new_id, b);
                        }
                    }
                    Err(err) => {
                        self.restore_failed_submit(now);
                        self.report_error(err.message, origin_session(None));
                    }
                }
                true
            }
            BridgeEvent::SessionRead { request_id, session_id, result } => {
                if self.latest_read_id != Some(request_id)
                    || self.prefs.selected_session_id.as_deref() != Some(session_id.as_str())
                {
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
                        self.session_load = LoadStatus::Error(err.message);
                    }
                }
                self.flush_queued_frames();
                true
            }
            BridgeEvent::SessionSubmitted { session_id, result } => {
                let origin = origin_session(session_id.as_deref());
                self.finish_pending("session.submit", &origin);
                match result {
                    Ok(()) => self.in_flight_submit = None,
                    Err(err) => {
                        self.restore_failed_submit(now);
                        self.report_error(err.message, origin);
                    }
                }
                true
            }
            BridgeEvent::SessionRenamed { session_id, result } => {
                let origin = origin_rename_session(&session_id);
                self.finish_pending("session.rename", &origin);
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::SessionDeleted { session_id, result } => {
                let origin = origin_delete_session(&session_id);
                self.finish_pending("session.delete", &origin);
                match result {
                    Ok(()) => {
                        self.prefs.viewport_anchors.remove(&session_id);
                        self.question_drafts.remove(&session_id);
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
                self.finish_pending("session.answerQuestion", &origin);
                match result {
                    Ok(()) => self.retain_question_draft(&session_id, None),
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::SessionAborted { session_id, result } => {
                let origin = origin_session(Some(&session_id));
                self.finish_pending("session.abort", &origin);
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::SessionCompacted { session_id, result } => {
                let origin = origin_session(Some(&session_id));
                self.finish_pending("session.compact", &origin);
                match result {
                    Ok(()) => self.compaction_done_seq += 1,
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::SessionSettingsUpdated { session_id, selection, result } => {
                let origin = origin_session(Some(&session_id));
                self.finish_pending("session.updateSettings", &origin);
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
                self.finish_pending("workspace.add", ORIGIN_DIRECTORY_PICKER);
                match result {
                    Ok(ws) => self.new_task(Some(workspace_key(&ws.root)), bridge),
                    Err(err) => self.report_error(err.message, ORIGIN_DIRECTORY_PICKER.to_owned()),
                }
                true
            }
            BridgeEvent::WorkspaceRemoved { root, result } => {
                let origin = origin_remove_workspace(&root);
                self.finish_pending("workspace.remove", &origin);
                match result {
                    Ok(()) => {
                        let key = workspace_key(&root);
                        let removed_ids: Vec<String> = self
                            .sync
                            .bootstrap
                            .as_ref()
                            .and_then(|b| b.sessions_by_workspace.get(&key))
                            .map(|list| list.iter().map(|s| s.thread_id.clone()).collect())
                            .unwrap_or_default();
                        self.workspace_changes.clear(Some(&root));
                        self.skills.invalidate(Some(&root));
                        self.file_tabs.close_workspace_changes(&root);
                        for id in &removed_ids {
                            self.prefs.viewport_anchors.remove(id);
                            self.question_drafts.remove(id);
                        }
                        self.prefs.sidebar_view.collapsed.retain(|id| id != &root);
                        let write = self.drafts.remove(removed_ids);
                        if let Some(b) = bridge {
                            dispatch_draft_write(b, write);
                            self.save_prefs_now(b);
                        }
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::ChangedFilesLoaded { workspace_root, version, seq, result } => {
                if let Ok(files) = result {
                    self.workspace_changes.store_changed_files(&workspace_root, &version, seq, files);
                }
                true
            }
            BridgeEvent::FileDiffLoaded {
                workspace_root,
                path,
                version,
                seq,
                result,
            } => {
                match result {
                    Ok(diff) => {
                        self.workspace_changes.store_diff(&workspace_root, &path, &version, seq, diff);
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
                self.finish_pending("session.switchBranch", &origin);
                self.buffering_session_frames = self.buffering_session_frames.saturating_sub(1);
                match result {
                    Ok(read) => self.apply_rewound_session(read, now, bridge),
                    Err(err) => self.report_error(err.message, origin),
                }
                self.flush_queued_frames();
                true
            }
            BridgeEvent::SessionRewound { session_id, result } => {
                let origin = origin_rewind(&session_id);
                self.finish_pending("session.rewind", &origin);
                self.buffering_session_frames = self.buffering_session_frames.saturating_sub(1);
                match result {
                    Ok(read) => {
                        self.last_rewind_ok_seq += 1;
                        self.last_rewind_error = None;
                        self.apply_rewound_session(read, now, bridge);
                    }
                    Err(err) => {
                        self.last_rewind_error = Some((session_id, err.message.clone()));
                        self.report_error(err.message, origin);
                    }
                }
                self.flush_queued_frames();
                true
            }
            BridgeEvent::BackgroundTaskStopped { session_id, task_id, result } => {
                let origin = origin_control(Some(&session_id), &task_id);
                self.finish_pending("session.stopBackgroundTask", &origin);
                if let Err(err) = result {
                    self.report_error(err.message, origin);
                }
                true
            }
            BridgeEvent::ContextPreviewLoaded { workspace_root, result } => {
                let key = workspace_key(&workspace_root);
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
                self.finish_pending("model.saveProvider", &origin);
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.sync, catalog);
                        self.provider_saved_seq += 1;
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::ProviderRemoved { provider_id, result } => {
                let origin = origin_remove_provider(&provider_id);
                self.finish_pending("model.removeProvider", &origin);
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.sync, catalog);
                        self.provider_removed_seq += 1;
                    }
                    Err(err) => self.report_error(err.message, origin),
                }
                true
            }
            BridgeEvent::WebSearchSaved { result } => {
                self.finish_pending("model.saveWebSearch", ORIGIN_WEB_SEARCH);
                match result {
                    Ok(catalog) => {
                        accept_model_catalog(&mut self.sync, catalog);
                        self.web_search_saved_seq += 1;
                    }
                    Err(err) => self.report_error(err.message, ORIGIN_WEB_SEARCH.to_owned()),
                }
                true
            }
            BridgeEvent::McpListed { workspace_root, result }
            | BridgeEvent::McpRemoved { workspace_root, result } => {
                match result {
                    Ok(servers) => {
                        self.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                    }
                    Err(err) => self.push_toast(ToastKind::Error, err.message),
                }
                true
            }
            BridgeEvent::McpSaved { workspace_root, result } => {
                match result {
                    Ok(servers) => {
                        self.mcp_servers.insert(workspace_root.map(|r| workspace_key(&r)), servers);
                        self.mcp_saved_seq += 1;
                    }
                    Err(err) => self.push_toast(ToastKind::Error, err.message),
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
            BridgeEvent::InstructionsSaved { workspace_root, result } => {
                let key = workspace_root.map(|r| workspace_key(&r));
                match result {
                    Ok(doc) => {
                        self.instructions_errors.remove(&key);
                        self.instructions.insert(key, doc);
                        self.instructions_saved_seq += 1;
                    }
                    Err(err) => {
                        self.instructions_errors.insert(key, err.message.clone());
                        self.push_toast(ToastKind::Error, err.message);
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
            BridgeEvent::SessionImageRead { session_id, image_id, result } => match result {
                Ok(data_url) => {
                    self.failed_session_images.remove(&(session_id.clone(), image_id.clone()));
                    self.session_images.insert((session_id, image_id), data_url);
                    true
                }
                Err(_) => {
                    self.failed_session_images.insert((session_id, image_id));
                    true
                }
            },
            BridgeEvent::ImageDecoded { key, result } => match result {
                Ok((w, h, rgba)) => {
                    self.decoded_image_queue.push((key, w, h, rgba));
                    true
                }
                Err(_) => false,
            },
            BridgeEvent::DirectoryPicked(Some(path)) => {
                if let Some(b) = bridge {
                    self.begin_pending("workspace.add", ORIGIN_DIRECTORY_PICKER);
                    b.add_workspace(path);
                }
                true
            }
            BridgeEvent::DirectoryPicked(None) => false,
            BridgeEvent::FilesPicked(paths) => {
                if let Some(b) = bridge {
                    for path in paths {
                        b.read_attachment_image_async(path);
                    }
                }
                false
            }
            BridgeEvent::AttachmentRead { path, result } => match result {
                Ok(Some(image)) => {
                    if let Some(key) = self.draft_key().map(str::to_owned) {
                        let mut draft = self.drafts.get(&key).clone();
                        draft.images.push(image);
                        self.drafts.set(&key, draft, now);
                    }
                    true
                }
                Ok(None) => {
                    let norm = workspace::normalize_path(&path.to_string_lossy());
                    if !norm.is_empty()
                        && let Some(key) = self.draft_key().map(str::to_owned)
                    {
                        let mut draft = self.drafts.get(&key).clone();
                        if !draft.files.contains(&norm) {
                            draft.files.push(norm);
                            self.drafts.set(&key, draft, now);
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
            BridgeEvent::ModelsDiscovered { result, .. } => {
                match result {
                    Ok(models) => {
                        self.discovered_models_error = None;
                        self.discovered_models = Some(models);
                    }
                    Err(err) => {
                        self.discovered_models_error = Some(err.message.clone());
                        self.push_toast(ToastKind::Error, err.message);
                    }
                }
                true
            }
            // Draft/prefs storage errors degrade silently per docs/decisions.md.
            BridgeEvent::DraftSaved { .. }
            | BridgeEvent::DraftsRemoved { .. }
            | BridgeEvent::PrefsSaved { .. }
            | BridgeEvent::SessionContextInspected { .. } => false,
        }
    }
}
