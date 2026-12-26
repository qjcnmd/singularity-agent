use protocol::{ContextModule, McpServerState, SessionSearchHit, TextDocument};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use super::drafts::{Draft, DraftStore, SkillCandidateCache};
use super::pending::{DecodedImageEvent, PendingAction, RewindCompletion, SettingsCompletion};
use super::prefs::{PersistedView, PrefsDebouncer};
use super::sync::{PendingTextDelta, SyncState};
use super::timeline::{TimelineRow, TimelineSummary};
use super::workspace::{FileTabState, WorkspaceChangesCache};
use super::{LoadStatus, QuestionDraft, ToastMessage};

#[derive(Default)]
pub(crate) struct BackendMirror {
    pub(crate) prefs: PersistedView,
    pub(crate) sync: SyncState,
    pub(crate) drafts: DraftStore,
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
    pub(crate) changes_version_by_ws: BTreeMap<String, String>,
}

impl BackendMirror {
    pub(crate) fn new(system_dark: bool, viewport_width: f32) -> Self {
        Self {
            prefs: PersistedView::load(None, system_dark, viewport_width),
            ..Self::default()
        }
    }
}

pub(crate) struct UiViewState {
    pub(crate) question_drafts: BTreeMap<String, QuestionDraft>,
    pub(crate) unread_sessions: BTreeSet<String>,
    pub(crate) settings_modal_open: bool,
    pub(crate) subagent_draft: Option<protocol::SubagentSettings>,
    pub(crate) decoded_image_queue: Vec<DecodedImageEvent>,
    pub(crate) reload_image_queue: Vec<crate::bridge::ImageDecodeKey>,
    pub(crate) toasts: Vec<ToastMessage>,
    pub(crate) next_toast_id: u64,
    pub(crate) cached_timeline: Vec<TimelineRow>,
    pub(crate) timeline_summary: OnceLock<TimelineSummary>,
    pub(crate) timeline_revision: u64,
    pub(crate) timeline_changed_from: usize,
    pub(crate) queued_frames: Vec<protocol::StreamEnvelope>,
    pub(crate) pending_delta: Option<PendingTextDelta>,
    pub(crate) prefs_debouncer: PrefsDebouncer,
    pub(crate) viewport_width: f32,
    pub(crate) system_dark: bool,
    pub(crate) focus_seq: u64,
    pub(crate) restore_draft_seq: u64,
    pub(crate) recently_removed_ws_sessions: BTreeMap<String, Vec<String>>,
}

impl UiViewState {
    pub(crate) fn new(system_dark: bool, viewport_width: f32) -> Self {
        Self {
            question_drafts: BTreeMap::new(),
            unread_sessions: BTreeSet::new(),
            settings_modal_open: false,
            subagent_draft: None,
            decoded_image_queue: Vec::new(),
            reload_image_queue: Vec::new(),
            toasts: Vec::new(),
            next_toast_id: 1,
            cached_timeline: Vec::new(),
            timeline_summary: OnceLock::new(),
            timeline_revision: 0,
            timeline_changed_from: 0,
            queued_frames: Vec::new(),
            pending_delta: None,
            prefs_debouncer: PrefsDebouncer::default(),
            viewport_width,
            system_dark,
            focus_seq: 0,
            restore_draft_seq: 0,
            recently_removed_ws_sessions: BTreeMap::new(),
        }
    }
}

pub(crate) struct PendingRequests {
    pub(crate) bootstrap_load: LoadStatus,
    pub(crate) session_load: LoadStatus,
    pub(crate) pending_actions: BTreeSet<PendingAction>,
    pub(crate) action_errors: BTreeMap<String, String>,
    pub(crate) settings_completions: Vec<SettingsCompletion>,
    pub(crate) rewind_completions: Vec<RewindCompletion>,
    pub(crate) subagent_settings_busy: bool,
    pub(crate) subagent_settings_error: Option<String>,
    pub(crate) discovered_models_result: Option<(u64, Result<Vec<String>, String>)>,
    pub(crate) failed_file_tabs: BTreeMap<(String, String), String>,
    pub(crate) context_preview_errors: BTreeMap<String, String>,
    pub(crate) skills_errors: BTreeMap<String, String>,
    pub(crate) instructions_errors: BTreeMap<Option<String>, String>,
    pub(crate) context_preview_req_seq: BTreeMap<String, u64>,
    pub(crate) discover_models_req_seq: u64,
    pub(crate) instructions_save_req_seq: BTreeMap<Option<String>, u64>,
    pub(crate) web_search_saving: Option<(u64, u64)>,
    pub(crate) instructions_save_seq: Option<u64>,
    pub(crate) selection_request: u64,
    pub(crate) latest_read_id: Option<u64>,
    pub(crate) in_flight_submits: BTreeMap<String, (String, Draft)>,
    pub(crate) rpc_seq: u64,
    pub(crate) resyncing: bool,
}

impl PendingRequests {
    pub(crate) fn new() -> Self {
        Self {
            bootstrap_load: LoadStatus::Loading,
            session_load: LoadStatus::Idle,
            pending_actions: BTreeSet::new(),
            action_errors: BTreeMap::new(),
            settings_completions: Vec::new(),
            rewind_completions: Vec::new(),
            subagent_settings_busy: false,
            subagent_settings_error: None,
            discovered_models_result: None,
            failed_file_tabs: BTreeMap::new(),
            context_preview_errors: BTreeMap::new(),
            skills_errors: BTreeMap::new(),
            instructions_errors: BTreeMap::new(),
            context_preview_req_seq: BTreeMap::new(),
            discover_models_req_seq: 0,
            instructions_save_req_seq: BTreeMap::new(),
            web_search_saving: None,
            instructions_save_seq: None,
            selection_request: 0,
            latest_read_id: None,
            in_flight_submits: BTreeMap::new(),
            rpc_seq: 0,
            resyncing: false,
        }
    }

    #[must_use]
    pub(crate) fn begin_action(&mut self, action: PendingAction) -> bool {
        if self.pending_actions.contains(&action) {
            return false;
        }
        let origin = action.origin();
        self.pending_actions.insert(action);
        self.action_errors.remove(&origin);
        true
    }

    pub(crate) fn finish_action(&mut self, action: &PendingAction) {
        self.pending_actions.remove(action);
    }

    pub(crate) fn finish_action_origin(&mut self, action: &PendingAction) -> String {
        let origin = action.origin();
        self.finish_action(action);
        origin
    }

    #[must_use]
    pub(crate) fn is_pending(&self, action: &PendingAction) -> bool {
        self.pending_actions.contains(action)
    }

    /// True while any Settings save, discovery result, or completion is still outstanding.
    #[must_use]
    pub(crate) fn has_pending_settings_save(&self) -> bool {
        let action_pending = self.pending_actions.iter().any(|action| {
            matches!(
                action,
                PendingAction::SaveProvider(_)
                    | PendingAction::RemoveProvider(_)
                    | PendingAction::SaveWebSearch
                    | PendingAction::SaveMcp(_)
                    | PendingAction::SaveInstructions(_)
                    | PendingAction::SaveSubagents
            )
        });
        action_pending
            || !self.settings_completions.is_empty()
            || self.subagent_settings_busy
            || self.web_search_saving.is_some()
            || self.instructions_save_seq.is_some()
    }
}
