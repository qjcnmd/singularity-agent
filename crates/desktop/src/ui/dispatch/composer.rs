//! Action dispatchers mapping every UI module's `*Action` enum onto `AppStore` and `Bridge`.

use std::time::Instant;

use protocol::{ContextGroup, HistoryItem, ImageUpload, MessageInput, ModelSelection, SessionRewindParams};
use rune::TextEdit;

use crate::state::ORIGIN_ATTACHMENTS;
use crate::state::annotations::AnnotationJumpTarget;
use crate::state::drafts::{InputTriggerKind, input_trigger};
use crate::state::models::selected_model;
use crate::state::workspace::workspace_key;
use crate::ui::composer::CapsulePopover;

use super::{DesktopApp, image_content_hash};

use super::{
    AnnotationsAction, ComposerAction, ConversationAction, DiagramViewerAction, ModelPickerAction,
    QuestionCardEvent, SettingsSection, SidebarAction, active_composer_trigger, apply_annotations_action,
    apply_conversation_action, apply_diagram_action, ensure_data_loaded, handle_sidebar,
    insert_trigger_candidate, open_settings_section, refresh_composer_candidates,
    sync_active_draft_thumbnails, sync_after_state_change,
};

const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

#[expect(
    clippy::cognitive_complexity,
    reason = "flat sequential event/action router kept together for readability"
)]
pub fn handle_composer(app: &mut DesktopApp, action: ComposerAction) {
    let now = Instant::now();
    match action {
        ComposerAction::DraftChanged => {
            let text = app.composer.input.text.clone();
            app.store.set_draft_text(text, now);
            app.composer.suggestions_open = active_composer_trigger(&app.composer).is_some();
            app.composer.suggestion_index = 0;
            refresh_composer_candidates(app);
            sync_picker_effort(app, true);
            if let Some(trig) = active_composer_trigger(&app.composer)
                && trig.kind == InputTriggerKind::Skill
                && let (Some(ws), Some(bridge)) =
                    (app.store.active_workspace().map(str::to_owned), app.bridge.as_ref())
                && app.store.skills.get(&ws, now).is_none()
            {
                bridge.list_skills(ws, false);
            }
        }
        ComposerAction::Submit => {
            let text = app.composer.input.text.clone();
            app.store.set_draft_text(text, now);
            if let Some(bridge) = app.bridge.as_ref()
                && app.store.submit_draft(bridge, now)
            {
                app.composer.input = TextEdit::new("");
                app.composer.suggestions_open = false;
                app.composer.suggestion_index = 0;
                sync_active_draft_thumbnails(app);
            }
        }
        ComposerAction::Abort => {
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                app.store.abort_session(sid, bridge);
            }
        }
        ComposerAction::Attach => {
            if let (Some(key), Some(bridge)) = (app.store.draft_key().map(str::to_owned), app.bridge.as_ref())
            {
                bridge.pick_files(key);
            }
        }
        ComposerAction::DropFiles(paths) => {
            if let (Some(key), Some(bridge)) = (app.store.draft_key().map(str::to_owned), app.bridge.as_ref())
            {
                for p in paths {
                    bridge.read_attachment_image_async(key.clone(), p);
                }
            }
        }
        ComposerAction::PasteImagePng { png, width: _, height: _ } => {
            let Some(key) = app.store.draft_key().map(str::to_owned) else {
                return;
            };
            if png.len() > MAX_IMAGE_BYTES {
                app.store.report_error("图片大小不能超过 20 MB。", ORIGIN_ATTACHMENTS.to_owned());
                return;
            }
            let data_url = format!("data:image/png;base64,{}", crate::bridge::encode_base64(&png));
            let upload = ImageUpload {
                name: format!("pasted-{}.png", uuid::Uuid::now_v7()),
                data_url: data_url.clone(),
            };
            let mut draft = app.store.drafts.get(&key).clone();
            draft.images.push(upload);
            app.store.drafts.set(&key, draft, now);
            if let Some(bridge) = app.bridge.as_ref() {
                let hash = image_content_hash(&data_url);
                let dk = crate::bridge::ImageDecodeKey::DraftThumb(hash);
                app.failed_decode_keys.remove(&dk);
                if app.pending_decode_keys.insert(dk.clone()) {
                    bridge.decode_data_url_image_async(dk, data_url, 256);
                }
            }
        }
        ComposerAction::SetDropHover(hover) => app.composer.drop_hovered = hover,
        ComposerAction::OpenImage { name, data_url } => {
            let hash = image_content_hash(&data_url);
            let full_key = crate::bridge::ImageDecodeKey::DraftLightbox(hash);
            app.failed_decode_keys.remove(&full_key);
            let full_pixels = app.lightbox_pixels.get(&full_key).cloned();
            if full_pixels.is_none()
                && let Some(bridge) = app.bridge.as_ref()
                && app.pending_decode_keys.insert(full_key.clone())
            {
                bridge.decode_data_url_image_async(full_key.clone(), data_url.clone(), 1600);
            }
            let pixels = full_pixels.or_else(|| app.composer.decoded_images.get(&data_url).cloned());
            app.dialog_enter.restart();
            app.image_lightbox = Some(super::ImageLightboxState {
                key: full_key,
                name,
                dimensions: None,
                pixels,
            });
        }
        ComposerAction::RetrySkills => {
            if let (Some(ws), Some(bridge)) =
                (app.store.active_workspace().map(str::to_owned), app.bridge.as_ref())
            {
                app.store.skills_errors.remove(&workspace_key(&ws));
                bridge.list_skills(ws, true);
            }
        }
        ComposerAction::RetryContextPreview => {
            if let Some(ws) = app.store.active_workspace().map(str::to_owned) {
                app.store.context_preview_errors.remove(&workspace_key(&ws));
                let seq = app.store.begin_context_preview(&ws);
                if let Some(bridge) = app.bridge.as_ref() {
                    bridge.context_preview(ws, seq);
                }
            }
        }
        ComposerAction::RemoveImage(idx) => {
            if let Some(key) = app.store.draft_key().map(str::to_owned) {
                let mut draft = app.store.drafts.get(&key).clone();
                if idx < draft.images.len() {
                    draft.images.remove(idx);
                    app.store.drafts.set(&key, draft, now);
                    sync_active_draft_thumbnails(app);
                }
            }
        }
        ComposerAction::RemoveFile(idx) => {
            if let Some(key) = app.store.draft_key().map(str::to_owned) {
                let mut draft = app.store.drafts.get(&key).clone();
                if idx < draft.files.len() {
                    draft.files.remove(idx);
                    app.store.drafts.set(&key, draft, now);
                }
            }
        }
        ComposerAction::ToggleAnnotationsTray => {
            app.composer.annotations_expanded = !app.composer.annotations_expanded;
        }
        ComposerAction::ClearAnnotations => {
            if let Some(key) = app.store.draft_key().map(str::to_owned) {
                let mut draft = app.store.drafts.get(&key).clone();
                draft.annotations.clear();
                app.store.drafts.set(&key, draft, now);
            }
        }
        ComposerAction::JumpToAnnotation(id) => {
            handle_annotations(
                app,
                AnnotationsAction::JumpTo(AnnotationJumpTarget::Draft { annotation_id: id }),
            );
        }
        ComposerAction::RemoveAnnotation(id) => {
            app.store.remove_annotation(&id, now);
        }
        ComposerAction::SelectSkillCandidate { name, start, end } => {
            insert_trigger_candidate(&mut app.composer.input, start, end, &format!("/{name} "));
            app.store.set_draft_text(app.composer.input.text.clone(), now);
            app.composer.suggestions_open = false;
        }
        ComposerAction::SelectFileCandidate { path, start, end } => {
            insert_trigger_candidate(&mut app.composer.input, start, end, &format!("@{path} "));
            app.store.set_draft_text(app.composer.input.text.clone(), now);
            app.composer.suggestions_open = false;
        }
        ComposerAction::MoveSuggestion(delta) => {
            let count = app.composer.skill_candidates.len().max(app.composer.file_candidates.len());
            if count > 0 {
                let next = (app.composer.suggestion_index as isize + delta).rem_euclid(count as isize);
                app.composer.suggestion_index = next as usize;
            }
        }
        ComposerAction::AcceptActiveSuggestion => {
            if let Some(trig) = input_trigger(&app.composer.input.text, app.composer.input.focus) {
                match trig.kind {
                    InputTriggerKind::Skill => {
                        if let Some(skill) = app.composer.skill_candidates.get(app.composer.suggestion_index)
                        {
                            let name = skill.name.clone();
                            handle_composer(
                                app,
                                ComposerAction::SelectSkillCandidate {
                                    name,
                                    start: trig.start,
                                    end: trig.end,
                                },
                            );
                        }
                    }
                    InputTriggerKind::File => {
                        if let Some(path) = app.composer.file_candidates.get(app.composer.suggestion_index) {
                            let path = path.clone();
                            handle_composer(
                                app,
                                ComposerAction::SelectFileCandidate {
                                    path,
                                    start: trig.start,
                                    end: trig.end,
                                },
                            );
                        }
                    }
                }
            }
        }
        ComposerAction::DismissSuggestions => app.composer.suggestions_open = false,
        ComposerAction::ToggleModelPicker => {
            let rm = app.reduced_motion.get();
            let next = !app.model_picker.open;
            app.model_picker.set_open(next, rm);
            if next {
                app.composer.set_capsule_open(None, rm);
                sync_picker_effort(app, true);
            }
        }
        ComposerAction::ManageMcp => {
            app.composer.set_capsule_open(None, true);
            open_settings_section(app, SettingsSection::Mcp);
        }
        ComposerAction::ToggleCapsulePopover(CapsulePopover::Group(ContextGroup::Mcp))
            if !app.store.active_context_modules().iter().any(|m| m.group == ContextGroup::Mcp) =>
        {
            handle_composer(app, ComposerAction::ManageMcp);
        }
        ComposerAction::ToggleCapsulePopover(CapsulePopover::Group(ContextGroup::Skills)) => {
            app.composer.set_capsule_open(None, app.reduced_motion.get());
            if let Some(module) = app
                .store
                .active_context_modules()
                .iter()
                .find(|m| m.group == ContextGroup::Skills && !m.locked)
            {
                let module_id = module.id.clone();
                let enabled = app.store.prefs.disabled_modules.contains(&module_id);
                handle_composer(app, ComposerAction::ToggleContextModule { module_id, enabled });
            }
        }
        ComposerAction::ToggleCapsulePopover(p) => {
            let rm = app.reduced_motion.get();
            let next = if app.composer.open_capsule == Some(p) {
                None
            } else {
                Some(p)
            };
            app.composer.set_capsule_open(next, rm);
            if next.is_none() {
                app.composer.pending_focus_input = true;
            }
            if next.is_some() {
                app.model_picker.set_open(false, rm);
            }
        }
        ComposerAction::CloseCapsulePopover => {
            app.composer.set_capsule_open(None, app.reduced_motion.get());
            app.composer.pending_focus_input = true;
        }
        ComposerAction::SelectWorkspace(root) => {
            app.composer.set_capsule_open(None, app.reduced_motion.get());
            app.store.new_task(Some(root), app.bridge.as_ref());
            sync_after_state_change(app);
            ensure_data_loaded(app);
        }
        ComposerAction::AddWorkspace => {
            app.composer.set_capsule_open(None, app.reduced_motion.get());
            handle_sidebar(app, SidebarAction::AddWorkspace);
        }
        ComposerAction::ToggleContextModule { module_id, enabled } => {
            let disabled = &mut app.store.prefs.disabled_modules;
            if enabled {
                disabled.retain(|id| id != &module_id);
            } else if !disabled.contains(&module_id) {
                disabled.push(module_id.clone());
            }
            app.store.schedule_prefs_save(now);
        }
        ComposerAction::ModelTriggerLayout(rect) => {
            if !rect_close(app.composer.model_trigger_rect, rect) {
                app.composer.model_trigger_rect = Some(rect);
            }
        }
        ComposerAction::HoverModule(id, over) => {
            if over || app.composer.hovered_module.as_ref() == Some(&id) {
                app.composer.hovered_module = over.then_some(id);
            }
        }
        ComposerAction::HoverCapsule(kind, over) => {
            if over || app.composer.hovered_capsule == Some(kind) {
                app.composer.hovered_capsule = over.then_some(kind);
            }
        }
        ComposerAction::CapsuleLayout { capsule, rect } => {
            let prev = app.composer.capsule_rect(capsule);
            if !rect_close(prev, rect) {
                if let Some((_, slot)) = app.composer.capsule_rects.iter_mut().find(|(k, _)| *k == capsule) {
                    *slot = rect;
                } else {
                    app.composer.capsule_rects.push((capsule, rect));
                }
            }
        }
    }
}

pub fn handle_conversation(app: &mut DesktopApp, action: ConversationAction) {
    let now = Instant::now();
    match action {
        ConversationAction::OpenDiagram { source } => {
            apply_diagram_action(&mut app.diagram_viewer, DiagramViewerAction::Open { source });
        }
        ConversationAction::OpenImage { session_id, image } => {
            let img_key = (session_id.clone(), image.id.clone());
            let full_key = crate::bridge::ImageDecodeKey::SessionLightbox {
                session_id: session_id.clone(),
                image_id: image.id.clone(),
            };
            let inline_key = crate::bridge::ImageDecodeKey::SessionInline {
                session_id: session_id.clone(),
                image_id: image.id.clone(),
            };
            // Explicit user open retries previously failed read/decode once.
            app.store.failed_session_images.remove(&img_key);
            app.failed_decode_keys.remove(&full_key);
            app.failed_decode_keys.remove(&inline_key);
            let full_pixels = app.lightbox_pixels.get(&full_key).cloned();
            if full_pixels.is_none() {
                if let Some(data_url) = app.store.session_images.get(&img_key).cloned() {
                    if app.pending_decode_keys.insert(full_key.clone())
                        && let Some(bridge) = app.bridge.as_ref()
                    {
                        bridge.decode_data_url_image_async(full_key.clone(), data_url, 1600);
                    }
                } else if app.store.pending_session_image_reads.insert(img_key.clone())
                    && let Some(bridge) = app.bridge.as_ref()
                {
                    bridge.session_image_read(session_id, image.id.clone());
                }
            }
            let pixels = full_pixels.or_else(|| app.session_images_pixels.get(&img_key).cloned());
            app.dialog_enter.restart();
            app.image_lightbox = Some(super::ImageLightboxState {
                key: full_key,
                name: image.name,
                dimensions: Some((image.width, image.height)),
                pixels,
            });
        }
        ConversationAction::ImageVisibilityChanged { session_id, slot_key, image_id, visible } => {
            if app.store.active_session_id() == Some(session_id.as_str()) {
                app.session_image_intersection_seen = true;
                let entry = (session_id, slot_key, image_id);
                if visible {
                    if app.visible_image_slots.insert(entry) {
                        ensure_data_loaded(app);
                    }
                } else {
                    app.visible_image_slots.remove(&entry);
                }
            }
        }
        ConversationAction::OpenExternalUrl { url } => {
            app.pending_open_urls.push(url);
        }
        ConversationAction::SwitchBranch { session_id, entry_id } => {
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.switch_branch(session_id, entry_id, bridge);
            }
        }
        ConversationAction::SubmitEditMessage { message_id, text } => {
            if app.conversation.inline_edit_submitting {
                return;
            }
            if let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                // Preserve original attachments and annotations on rewind (`appStore.ts:210-217`).
                let (orig_files, orig_anns, keep_ids) = app
                    .store
                    .sync
                    .session
                    .as_ref()
                    .and_then(|s| {
                        s.facts.iter().flat_map(|t| t.items.iter()).find_map(|item| match item {
                            HistoryItem::Message { id, files, annotations, images, .. }
                                if id == &message_id =>
                            {
                                Some((
                                    files.clone(),
                                    annotations.clone(),
                                    images.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                                ))
                            }
                            _ => None,
                        })
                    })
                    .unwrap_or_default();
                if let Some(edit_seq) = app.store.rewind_session(
                    SessionRewindParams {
                        session_id: sid,
                        message_id,
                        message: MessageInput {
                            text,
                            images: Vec::new(),
                            files: orig_files,
                            annotations: orig_anns,
                        },
                        keep_image_ids: keep_ids,
                    },
                    bridge,
                ) {
                    app.conversation.inline_edit_submitting = true;
                    app.conversation.inline_edit_request_seq = Some(edit_seq);
                    app.conversation.inline_edit_error = None;
                }
            }
        }
        ConversationAction::RetrySession => {
            if let Some(sid) = app.store.active_session_id().map(str::to_owned) {
                app.failed_decode_keys.retain(|k| {
                    !matches!(
                        k,
                        crate::bridge::ImageDecodeKey::SessionInline { session_id, .. }
                        | crate::bridge::ImageDecodeKey::SessionLightbox { session_id, .. }
                        if session_id == &sid
                    )
                });
            }
            if let Some(bridge) = app.bridge.as_ref() {
                app.store.retry_session(bridge);
            }
        }
        ConversationAction::Question(ev) => {
            if let Some(answers) = crate::ui::conversation::apply_question_event(
                &mut app.store,
                &mut app.conversation,
                ev.clone(),
            ) && let (Some(sid), Some(bridge)) =
                (app.store.active_session_id().map(str::to_owned), app.bridge.as_ref())
            {
                let (QuestionCardEvent::Skip { item_id, .. } | QuestionCardEvent::Submit { item_id }) = ev
                else {
                    return;
                };
                if app.store.answer_question(sid, item_id, answers, bridge) {
                    app.conversation.question_custom_edit = rune::TextEdit::default();
                }
            }
        }
        ConversationAction::Annotation(ann) => {
            handle_annotations(app, ann);
        }
        other => {
            apply_conversation_action(
                &mut app.store,
                &mut app.conversation,
                &mut app.annotations,
                other,
                now,
            );
            ensure_data_loaded(app);
        }
    }
}

pub fn handle_annotations(app: &mut DesktopApp, action: AnnotationsAction) {
    let now = Instant::now();
    match &action {
        AnnotationsAction::OpenCreate | AnnotationsAction::OpenEdit { .. } => {
            if let Some(rect) = app.last_selection_rect.get() {
                app.annotations.anchor_rect = Some(rect);
            }
        }
        AnnotationsAction::CopySelection => {
            if let Some(sel) = app.annotations.selected_text.clone() {
                app.pending_copy = Some(sel);
            }
        }
        _ => {}
    }
    apply_annotations_action(&mut app.store, &mut app.annotations, action, now);
}

pub fn handle_diagram(app: &mut DesktopApp, action: DiagramViewerAction) {
    apply_diagram_action(&mut app.diagram_viewer, action);
}

pub fn handle_model_picker(app: &mut DesktopApp, action: ModelPickerAction) {
    match action {
        ModelPickerAction::SelectModel { provider_id, model_id } => {
            let effort = app
                .model_catalog()
                .and_then(|c| c.providers.iter().find(|p| p.provider_id == provider_id))
                .and_then(|p| p.models.iter().find(|m| m.model_id == model_id))
                .and_then(|m| m.reasoning_variants.as_ref())
                .and_then(|vs| {
                    let prev = app.current_selection().and_then(|s| s.reasoning);
                    prev.filter(|p| vs.contains(p))
                        .or_else(|| vs.iter().find(|v| v.as_str() == "high").cloned())
                        .or_else(|| vs.iter().find(|v| v.as_str() == "medium").cloned())
                        .or_else(|| vs.first().cloned())
                });
            let next = ModelSelection {
                provider: provider_id,
                model: model_id,
                reasoning: effort,
            };
            apply_model_selection(app, next);
        }
        ModelPickerAction::SetEffort(effort) => {
            if let Some(mut sel) = app.current_selection() {
                sel.reasoning = Some(effort);
                apply_model_selection(app, sel);
            }
        }
        ModelPickerAction::ToggleEffort => {
            if let Some(mut sel) = app.current_selection() {
                sel.reasoning = Some(match sel.reasoning.as_deref() {
                    Some("off") => "on".to_owned(),
                    _ => "off".to_owned(),
                });
                apply_model_selection(app, sel);
            }
        }
        ModelPickerAction::Close => {
            app.model_picker.set_open(false, app.reduced_motion.get());
        }
        ModelPickerAction::OpenSettingsModels => {
            app.model_picker.set_open(false, app.reduced_motion.get());
            open_settings_section(app, SettingsSection::Models);
        }
    }
}

pub(crate) fn rect_close(prev: Option<[f32; 4]>, next: [f32; 4]) -> bool {
    prev.is_some_and(|p| (0..4).all(|i| (p[i] - next[i]).abs() <= 0.5))
}

pub(crate) fn sync_picker_effort(app: &mut DesktopApp, instant: bool) {
    let sel = app.current_selection();
    let update = selected_model(app.model_catalog(), sel.as_ref()).map(|cur| {
        let variants = crate::state::models::sort_reasoning_variants(cur.model.reasoning_variants.as_deref());
        let idx = cur.effort.and_then(|e| variants.iter().position(|v| v == e)).unwrap_or(0);
        (variants.len(), idx, cur.effort.map(str::to_owned))
    });
    if let Some((len, idx, label)) = update {
        let rm = app.reduced_motion.get();
        app.model_picker.effort.sync_target(len, idx, instant || rm);
        app.model_picker.effort.sync_label(label.as_deref(), rm);
    }
}

fn apply_model_selection(app: &mut DesktopApp, selection: ModelSelection) {
    if let Some(sid) = app.store.active_session_id().map(str::to_owned) {
        if let Some(bridge) = app.bridge.as_ref() {
            app.store.update_session_settings(sid, selection, bridge);
        }
    } else {
        app.store.prefs.last_model_selection = Some(selection);
        if let Some(bridge) = app.bridge.as_ref() {
            app.store.save_prefs_now(bridge);
        }
    }
    sync_picker_effort(app, false);
}
