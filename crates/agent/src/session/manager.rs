use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use app_core::now_iso;
use model::{ContentBlock, Message};
use protocol::{BranchInfo, ModelSelection, ThreadSummary, TurnStatus};
use rusqlite::{OptionalExtension, Transaction, params};

use super::SubagentMeta;
use super::format::{
    CompactionEntry, LedgerRecord, MessageDisplay, Result, SessionEntry, SessionError, SessionMetadata,
    entry_id_from_text_item, user_visible_text,
};
use super::store::{SessionStore, branch_info, insert_entry, load_suffix_and_branches, turn_status_str};
use super::{new_entry_id, session_images_directory, session_outputs_directory};

#[derive(Debug, Clone)]
pub struct RewindMessage {
    pub(crate) message: Message,
    pub(crate) display: Option<MessageDisplay>,
    pub(crate) images: Vec<crate::image::InputImage>,
}

#[derive(Debug)]
pub struct SessionManager {
    store: SessionStore,
    data: SessionData,
}

#[derive(Debug)]
pub struct SessionData {
    pub(super) attachments: PathBuf,
    pub(super) cwd: PathBuf,
    pub(super) entries: Vec<SessionEntry>,
    pub(super) summary: ThreadSummary,
    pub(super) summary_version: u64,
    pub(super) model: ModelSelection,
    pub(super) disabled_modules: Vec<String>,
    pub(super) branches: HashMap<String, BranchInfo>,
    /// Per-entry exact token estimates `(with_thinking, without_thinking)` keyed by immutable entry ID.
    pub(super) token_cache: Arc<RwLock<HashMap<String, (u64, u64)>>>,
}

impl SessionData {
    pub fn session_id(&self) -> &str {
        &self.summary.thread_id
    }

    pub fn summary(&self) -> &ThreadSummary {
        &self.summary
    }

    pub fn summary_snapshot(&self) -> (u64, ThreadSummary) {
        (self.summary_version, self.summary.clone())
    }

    pub(crate) fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn cwd_string(&self) -> String {
        self.summary.cwd.clone()
    }

    pub fn entries(&self) -> &[SessionEntry] {
        &self.entries
    }

    pub fn latest_selection(&self) -> &ModelSelection {
        &self.model
    }

    pub fn disabled_modules(&self) -> Vec<String> {
        self.disabled_modules.clone()
    }

    pub fn branch_info(&self, entry_id: &str) -> Option<&BranchInfo> {
        self.branches.get(entry_id)
    }

    pub(crate) fn image_directory(&self) -> PathBuf {
        session_images_directory(&self.attachments, self.session_id())
    }

    pub(crate) fn output_directory(&self) -> PathBuf {
        session_outputs_directory(&self.attachments, self.session_id())
    }

    pub fn image_attachment(&self, image_id: &str) -> Result<crate::image::SavedImage> {
        let attachment = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                SessionEntry::Message { message, .. } => Some(message),
                _ => None,
            })
            .flat_map(Message::images)
            .find(|image| image.id == image_id)
            .ok_or_else(|| SessionError::InvalidSession("图片不在该任务历史中。".into()))?;
        Ok(crate::image::SavedImage {
            directory: self.image_directory(),
            attachment: attachment.clone(),
        })
    }

    fn leaf(&self) -> Option<&str> {
        self.entries.last().map(SessionEntry::id)
    }
}

impl SessionManager {
    pub(super) fn new(store: SessionStore, data: SessionData) -> Self {
        Self { store, data }
    }

    pub fn data(&self) -> &SessionData {
        &self.data
    }

    pub(crate) fn contains_entry_on_any_branch(&self, id: &str) -> Result<bool> {
        let db = self.store.lock_read();
        Ok(db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM entries WHERE session_id = ?1 AND id = ?2)")?
            .query_row(params![self.data.session_id(), id], |row| row.get(0))?)
    }

    pub(crate) fn contains_entry_on_active_branch(&self, id: &str) -> bool {
        self.data.entries.iter().any(|entry| entry.id() == id)
    }

    pub(crate) fn list_subagents(&self) -> Result<Vec<SubagentMeta>> {
        self.store.list_subagents(self.data.session_id())
    }

    pub(crate) fn delete_subagent(&self, agent_id: &str, anchor: &str) -> Result<()> {
        self.store.delete_subagent(self.data.session_id(), agent_id, anchor)
    }

    pub(crate) fn save_subagent(&self, meta: &SubagentMeta) -> Result<()> {
        self.store.save_subagent(self.data.session_id(), meta)
    }

    pub(crate) fn append_compaction_with_id(
        &mut self,
        id: &str,
        compaction: CompactionEntry,
    ) -> Result<&SessionEntry> {
        self.append_entry(SessionEntry::Compaction {
            id: id.to_string(),
            timestamp: now_iso(),
            compaction,
        })
    }

    pub fn append_metadata(&mut self, metadata: SessionMetadata) -> Result<&SessionEntry> {
        self.append_entry(SessionEntry::Metadata {
            id: new_entry_id(),
            timestamp: now_iso(),
            metadata,
        })
    }

    pub fn append_record(&mut self, record: LedgerRecord) -> Result<&SessionEntry> {
        self.append_record_with_id(new_entry_id(), record)
    }

    pub(crate) fn append_record_with_id(
        &mut self,
        id: String,
        record: LedgerRecord,
    ) -> Result<&SessionEntry> {
        self.append_entry(SessionEntry::Record { id, timestamp: now_iso(), record })
    }

    pub fn append_operation_started(&mut self, turn_id: String) -> Result<&SessionEntry> {
        self.append_record_with_id(turn_id, LedgerRecord::OperationStarted)
    }

    pub(crate) fn append_message_with_id(
        &mut self,
        id: &str,
        message: Message,
        observation: Option<super::ledger::RequestObservation>,
        display: Option<MessageDisplay>,
    ) -> Result<&SessionEntry> {
        self.append_message_with_images(id, message, observation, display, &[])
    }

    pub(crate) fn append_message_with_images(
        &mut self,
        id: &str,
        message: Message,
        observation: Option<super::ledger::RequestObservation>,
        display: Option<MessageDisplay>,
        images: &[crate::image::InputImage],
    ) -> Result<&SessionEntry> {
        let staged = crate::image::StagedImages::stage(&self.data.image_directory(), images)?;
        let entry = SessionEntry::Message {
            id: id.to_string(),
            timestamp: now_iso(),
            message,
            observation,
            display,
        };
        self.append_entry(entry)?;
        staged.commit();
        Ok(self.data.entries.last().expect("entry was just pushed"))
    }

    pub(crate) fn append_entries(&mut self, entries: Vec<SessionEntry>) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut summary = self.data.summary.clone();
        let mut selection = self.data.model.clone();
        for entry in &entries {
            observe_summary(&mut summary, entry);
            if let Some(next) = entry_selection(entry) {
                selection = next.clone();
            }
        }
        let previous_leaf = self.data.leaf();
        let mut db = self.store.lock();
        let txn = db.transaction()?;
        let mut leaf = previous_leaf;
        for entry in &entries {
            insert_entry(&txn, self.data.session_id(), leaf, None, entry)?;
            leaf = Some(entry.id());
        }
        update_session(&txn, &summary, &selection, previous_leaf, leaf)?;
        txn.commit()?;
        self.data.model = selection;
        self.data.summary = summary;
        self.data.summary_version += 1;
        self.data.entries.extend(entries);
        Ok(())
    }

    fn append_entry(&mut self, entry: SessionEntry) -> Result<&SessionEntry> {
        self.append_entries(vec![entry])?;
        Ok(self.data.entries.last().expect("entry was just pushed"))
    }

    pub fn rewind_before_message(
        &mut self,
        message_id: &str,
        turn_id: String,
        replacement: RewindMessage,
    ) -> Result<String> {
        let target_id = entry_id_from_text_item(message_id);
        let msg_idx = self.data.entries.iter().position(|entry| {
            matches!(entry, SessionEntry::Message { id, message: Message::User { .. }, .. } if id == target_id)
        }).ok_or_else(|| SessionError::InvalidSession(format!("未找到目标消息：{message_id}")))?;
        let (cut_idx, mut new_entries) = rewind_prefix(&self.data.entries, msg_idx);
        let kept = &self.data.entries[..cut_idx];
        let started_at = now_iso();
        let RewindMessage { message, display, images } = replacement;
        new_entries.push(SessionEntry::Record {
            id: turn_id,
            timestamp: started_at.clone(),
            record: LedgerRecord::OperationStarted,
        });
        let replacement = SessionEntry::Message {
            id: new_entry_id(),
            timestamp: started_at.clone(),
            message,
            observation: None,
            display,
        };
        let (summary, selection) = self.project_branch(kept.iter().chain(&new_entries).chain([&replacement]));
        let staged = crate::image::StagedImages::stage(&self.data.image_directory(), &images)?;
        let branches = {
            let mut db = self.store.lock();
            let txn = db.transaction()?;
            let origin_id: String = txn
                .prepare_cached(
                    "SELECT coalesce(edit_origin_id, id) FROM entries WHERE id = ?1 AND session_id = ?2",
                )?
                .query_row(params![target_id, self.data.session_id()], |row| row.get(0))?;
            let mut leaf = kept.last().map(SessionEntry::id);
            for entry in &new_entries {
                insert_entry(&txn, self.data.session_id(), leaf, None, entry)?;
                leaf = Some(entry.id());
            }
            insert_entry(&txn, self.data.session_id(), leaf, Some(&origin_id), &replacement)?;
            let leaf = Some(replacement.id());
            update_session(&txn, &summary, &selection, self.data.leaf(), leaf)?;
            let branches = branch_info(&txn, self.data.session_id(), leaf)?;
            txn.commit()?;
            branches
        };
        staged.commit();
        self.data.summary = summary;
        self.data.summary_version += 1;
        self.data.model = selection;
        self.data.entries.truncate(cut_idx);
        self.data.entries.extend(new_entries);
        self.data.entries.push(replacement);
        self.data.branches = branches;
        Ok(started_at)
    }

    pub fn switch_branch(&mut self, entry_id: &str) -> Result<bool> {
        self.select_branch(entry_id, true)
    }

    pub(crate) fn select_branch(&mut self, entry_id: &str, descend: bool) -> Result<bool> {
        let existing_ids: HashMap<&str, usize> =
            self.data.entries.iter().enumerate().map(|(idx, e)| (e.id(), idx)).collect();
        let (leaf, shared_prefix, suffix_raw, branches) = {
            let mut db = self.store.lock();
            let txn = db.transaction()?;
            let leaf: String = if descend {
                txn.prepare_cached(
                    "WITH RECURSIVE descendants(id, seq) AS (
                     SELECT id, seq FROM entries WHERE session_id = ?1 AND id = ?2
                     UNION ALL
                     SELECT e.id, e.seq FROM descendants d
                     JOIN entries e ON e.session_id = ?1 AND e.parent_id = d.id
                 )
                 SELECT id FROM descendants ORDER BY seq DESC LIMIT 1",
                )?
                .query_row(params![self.data.session_id(), entry_id], |row| row.get(0))
                .optional()?
                .ok_or_else(|| SessionError::InvalidSession(format!("未找到目标条目：{entry_id}")))?
            } else {
                let exists: bool = txn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM entries WHERE session_id = ?1 AND id = ?2)")?
                    .query_row(params![self.data.session_id(), entry_id], |row| row.get(0))?;
                if !exists {
                    return Err(SessionError::InvalidSession(format!("未找到目标条目：{entry_id}")));
                }
                entry_id.to_owned()
            };
            if Some(leaf.as_str()) == self.data.leaf() {
                return Ok(false);
            }
            let (shared_prefix, suffix_raw, branches) =
                load_suffix_and_branches(&txn, self.data.session_id(), &leaf, &existing_ids)?;
            txn.commit()?;
            (leaf, shared_prefix, suffix_raw, branches)
        };
        let mut suffix_entries = Vec::with_capacity(suffix_raw.len());
        for raw in suffix_raw {
            suffix_entries.push(serde_json::from_str::<SessionEntry>(&raw)?);
        }
        let (mut summary, selection) =
            self.project_branch(self.data.entries[..shared_prefix].iter().chain(&suffix_entries));
        summary.updated_at = now_iso();
        {
            let mut db = self.store.lock();
            let txn = db.transaction()?;
            update_session(&txn, &summary, &selection, self.data.leaf(), Some(&leaf))?;
            txn.commit()?;
        }
        self.data.summary = summary;
        self.data.summary_version += 1;
        self.data.model = selection;
        self.data.entries.truncate(shared_prefix);
        self.data.entries.extend(suffix_entries);
        self.data.branches = branches;
        Ok(true)
    }

    fn project_branch<'a>(
        &self,
        entries: impl IntoIterator<Item = &'a SessionEntry>,
    ) -> (ThreadSummary, ModelSelection) {
        let mut summary = ThreadSummary {
            updated_at: self.data.summary.created_at.clone(),
            title: None,
            status: None,
            ..self.data.summary.clone()
        };
        let mut selection = &self.data.model;
        for entry in entries {
            observe_summary(&mut summary, entry);
            if let Some(next) = entry_selection(entry) {
                selection = next;
            }
        }
        (summary, selection.clone())
    }
}

fn rewind_prefix(entries: &[SessionEntry], msg_idx: usize) -> (usize, Vec<SessionEntry>) {
    let open_turn_start = entries[..msg_idx]
        .iter()
        .rposition(|entry| {
            matches!(
                entry,
                SessionEntry::Record {
                    record: LedgerRecord::OperationStarted | LedgerRecord::OperationFinished { .. },
                    ..
                }
            )
        })
        .filter(|&idx| {
            matches!(
                entries[idx],
                SessionEntry::Record {
                    record: LedgerRecord::OperationStarted,
                    ..
                }
            )
        });

    let mut cut_idx = msg_idx;
    let mut preserved = Vec::new();
    if let Some(start) = open_turn_start {
        if entries[start + 1..msg_idx]
            .iter()
            .any(|entry| matches!(entry, SessionEntry::Message { .. } | SessionEntry::Compaction { .. }))
        {
            preserved.push(SessionEntry::Record {
                id: new_entry_id(),
                timestamp: entries[msg_idx - 1].timestamp().to_owned(),
                record: LedgerRecord::OperationFinished {
                    turn_id: entries[start].id().to_owned(),
                    outcome: TurnStatus::Completed,
                    error: None,
                },
            });
        } else {
            cut_idx = start;
        }
    }
    let (kept, dropped) = entries.split_at(cut_idx);
    if let Some(selection) = dropped.iter().rev().find_map(entry_selection)
        && kept.iter().rev().find_map(entry_selection) != Some(selection)
    {
        preserved.push(SessionEntry::Metadata {
            id: new_entry_id(),
            timestamp: now_iso(),
            metadata: SessionMetadata::ThreadSettings { selection: selection.clone() },
        });
    }
    if let Some(name) = dropped.iter().rev().find_map(entry_title)
        && kept.iter().rev().find_map(entry_title) != Some(name)
    {
        preserved.push(SessionEntry::Metadata {
            id: new_entry_id(),
            timestamp: now_iso(),
            metadata: SessionMetadata::ThreadName { name: name.to_owned() },
        });
    }
    (cut_idx, preserved)
}

fn entry_selection(entry: &SessionEntry) -> Option<&ModelSelection> {
    match entry {
        SessionEntry::Metadata {
            metadata: SessionMetadata::ThreadSettings { selection },
            ..
        } => Some(selection),
        _ => None,
    }
}

fn entry_title(entry: &SessionEntry) -> Option<&str> {
    match entry {
        SessionEntry::Metadata {
            metadata: SessionMetadata::ThreadName { name },
            ..
        } => Some(name),
        _ => None,
    }
}

fn observe_summary(summary: &mut ThreadSummary, entry: &SessionEntry) {
    const MAX_SESSION_TITLE_CHARS: usize = 8;
    match entry {
        SessionEntry::Metadata { metadata, .. } => match metadata {
            SessionMetadata::ThreadName { name } => {
                summary.title = Some(name.clone());
            }
            SessionMetadata::ThreadSettings { .. } => {}
        },
        SessionEntry::Record { timestamp, record, .. } => {
            timestamp.clone_into(&mut summary.updated_at);
            match record {
                LedgerRecord::OperationStarted => {
                    summary.status = Some(TurnStatus::Interrupted);
                }
                LedgerRecord::OperationFinished { outcome, .. } => {
                    summary.status = Some(*outcome);
                }
                LedgerRecord::BackgroundTaskUpdated { .. }
                | LedgerRecord::ModelRequest { .. }
                | LedgerRecord::ToolResultsCleared { .. } => {}
            }
        }
        SessionEntry::Message { timestamp, message, display, .. } => {
            timestamp.clone_into(&mut summary.updated_at);
            match message {
                Message::User { .. } if summary.title.is_none() => {
                    summary.title = derive_user_title(message, display.as_ref(), MAX_SESSION_TITLE_CHARS);
                }
                Message::User { .. }
                | Message::Assistant { .. }
                | Message::ToolResult { .. }
                | Message::Developer { .. }
                | Message::Notification { .. } => {}
            }
        }
        SessionEntry::Compaction { timestamp, .. } => {
            timestamp.clone_into(&mut summary.updated_at);
        }
    }
}

fn derive_user_title(
    message: &Message,
    display: Option<&MessageDisplay>,
    max_chars: usize,
) -> Option<String> {
    let mut title = String::new();
    let mut remaining = max_chars;
    let words = message.content().iter().enumerate().filter_map(|(index, block)| match block {
        ContentBlock::Text { .. } => user_visible_text(display, index, block).map(str::split_whitespace),
        _ => None,
    });
    for word in words.flatten() {
        if remaining == 0 {
            break;
        }
        if !title.is_empty() {
            if remaining == 1 {
                break;
            }
            title.push(' ');
            remaining -= 1;
        }
        for character in word.chars().take(remaining) {
            title.push(character);
            remaining -= 1;
        }
    }
    (!title.is_empty()).then_some(title)
}

fn update_session(
    txn: &Transaction<'_>,
    summary: &ThreadSummary,
    model: &ModelSelection,
    previous_leaf: Option<&str>,
    next_leaf: Option<&str>,
) -> Result<()> {
    let status = summary.status.map(turn_status_str);
    if txn
        .prepare_cached(
            "UPDATE sessions
             SET updated_at = ?2, title = ?3, model_json = ?4, status = ?5,
                 active_leaf_id = ?6
             WHERE id = ?1 AND active_leaf_id IS ?7",
        )?
        .execute(params![
            summary.thread_id,
            summary.updated_at,
            summary.title,
            serde_json::to_string(model)?,
            status,
            next_leaf,
            previous_leaf,
        ])?
        == 0
    {
        return Err(SessionError::InvalidSession("任务历史已变化，请重新打开任务。".into()));
    }
    Ok(())
}
