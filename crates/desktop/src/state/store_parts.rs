use protocol::{
    ContextModule, McpServerState, SessionSearchHit, StreamEnvelope, TextDocument, ThreadSummary,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use super::drafts::{Draft, DraftStore, SkillCandidateCache};
use super::pending::{
    DecodedImageEvent, ModelDiscovery, PendingAction, ReadStatus, RewindCompletion, SettingsCompletion,
};
use super::prefs::{PersistedView, PrefsDebouncer};
use super::sync::SyncState;
use super::timeline::{TimelineRow, TimelineSummary};
use super::workspace::{FileTabState, SkillDetail, WorkspaceChangesCache};
use super::{LoadStatus, QuestionDraft, ToastMessage};

#[derive(Default)]
pub(crate) struct BackendMirror {
    pub(crate) prefs: PersistedView,
    pub(crate) sync: SyncState,
    pub(crate) file_tabs: FileTabState,
    pub(crate) file_panel_hidden: bool,
    pub(crate) workspace_changes: WorkspaceChangesCache,
    pub(crate) context_preview: BTreeMap<String, Vec<ContextModule>>,
    pub(crate) subagent_options: Option<protocol::SubagentOptions>,
    pub(crate) mcp_servers: BTreeMap<Option<String>, Vec<McpServerState>>,
    pub(crate) skills: SkillCandidateCache,
    pub(crate) instructions: BTreeMap<Option<String>, TextDocument>,
    pub(crate) search_results: Option<Vec<SessionSearchHit>>,
    pub(crate) search_query: String,
    pub(crate) open_documents: BTreeMap<(String, String), TextDocument>,
}

impl BackendMirror {
    pub(crate) fn new(system_dark: bool, viewport_width: f32) -> Self {
        Self {
            prefs: PersistedView::load(None, system_dark, viewport_width),
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub(crate) struct UiViewState {
    pub(crate) drafts: DraftStore,
    pub(crate) question_drafts: BTreeMap<String, QuestionDraft>,
    pub(crate) unread_sessions: BTreeSet<String>,
    pub(crate) settings_modal_open: bool,
    pub(crate) selected_skill: Option<SkillDetail>,
    pub(crate) subagent_draft: Option<protocol::SubagentSettings>,
    pub(crate) decoded_image_queue: Vec<DecodedImageEvent>,
    pub(crate) reload_image_queue: Vec<crate::bridge::ImageDecodeKey>,
    pub(crate) toasts: Vec<ToastMessage>,
    pub(crate) next_toast_id: u64,
    pub(crate) cached_timeline: Vec<TimelineRow>,
    pub(crate) timeline_summary: OnceLock<TimelineSummary>,
    pub(crate) timeline_revision: u64,
    pub(crate) timeline_changed_from: usize,
    pub(crate) pending_delta: Option<StreamEnvelope>,
    pub(crate) prefs_debouncer: PrefsDebouncer,
    pub(crate) viewport_width: f32,
    pub(crate) system_dark: bool,
    pub(crate) focus_seq: u64,
}

impl UiViewState {
    pub(super) fn retain_question_draft(&mut self, session_id: &str, item_id: Option<&str>) {
        if let Some(existing) = self.question_drafts.get(session_id)
            && Some(existing.item_id.as_str()) != item_id
        {
            self.question_drafts.remove(session_id);
        }
    }

    pub(crate) fn new(system_dark: bool, viewport_width: f32) -> Self {
        Self {
            next_toast_id: 1,
            viewport_width,
            system_dark,
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub(crate) struct PendingRequests {
    pub(crate) bootstrap_load: LoadStatus,
    pub(crate) session_load: LoadStatus,
    pub(crate) pending_actions: BTreeSet<PendingAction>,
    pub(crate) action_errors: BTreeMap<PendingAction, String>,
    pub(crate) settings_completions: Vec<SettingsCompletion>,
    pub(crate) rewind_completions: Vec<RewindCompletion>,
    pub(crate) subagent_settings_seq: Option<u64>,
    pub(crate) subagent_settings_error: Option<String>,
    pub(crate) discovery: Option<ModelDiscovery>,
    pub(crate) file_reads: BTreeMap<(String, String), ReadStatus>,
    pub(crate) context_previews: BTreeMap<String, ReadStatus>,
    pub(crate) skills_errors: BTreeMap<String, String>,
    pub(crate) instructions_errors: BTreeMap<Option<String>, String>,
    pub(crate) instructions_save_req_seq: BTreeMap<Option<String>, u64>,
    pub(crate) web_search_saving: Option<(u64, u64)>,
    pub(crate) instructions_save_seq: Option<u64>,
    pub(crate) selection_request: u64,
    pub(crate) latest_read_id: Option<u64>,
    pub(super) removed_workspace_sessions: BTreeMap<String, Vec<String>>,
    pub(crate) in_flight_submits: BTreeMap<String, Draft>,
    pub(crate) rpc_seq: u64,
    pub(crate) resyncing: bool,
}

impl PendingRequests {
    // The stream can drop the workspace before the RPC confirms removal.
    pub(super) fn record_workspace_removal(&mut self, key: &str, sessions: &[ThreadSummary]) {
        const MAX_SNAPSHOTS: usize = 16;
        if sessions.is_empty() {
            return;
        }
        let saved = &mut self.removed_workspace_sessions;
        if saved.len() >= MAX_SNAPSHOTS && !saved.contains_key(key) {
            saved.pop_first();
        }
        saved.insert(key.to_owned(), sessions.iter().map(|s| s.thread_id.clone()).collect());
    }

    pub(crate) fn new() -> Self {
        Self {
            bootstrap_load: LoadStatus::Loading,
            ..Self::default()
        }
    }

    pub(crate) fn take_discovery_result(&mut self) -> Option<Result<Vec<String>, String>> {
        self.discovery.take_if(|d| d.result.is_some())?.result
    }

    pub(crate) fn provider_pending(&self) -> bool {
        self.pending_actions
            .iter()
            .any(|action| matches!(action, PendingAction::SaveProvider(_) | PendingAction::RemoveProvider(_)))
    }

    pub(crate) fn mcp_pending(&self) -> bool {
        self.pending_actions
            .iter()
            .any(|action| matches!(action, PendingAction::SaveMcp(_) | PendingAction::RemoveMcp(_)))
    }

    #[must_use]
    pub(crate) fn has_pending_settings_save(&self) -> bool {
        self.provider_pending()
            || self.mcp_pending()
            || self.pending_actions.iter().any(|action| {
                matches!(action, PendingAction::SaveWebSearch | PendingAction::SaveInstructions(_))
            })
            || !self.settings_completions.is_empty()
            || self.web_search_saving.is_some()
            || self.instructions_save_seq.is_some()
    }
}
