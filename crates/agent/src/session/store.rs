use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use app_core::{display_path, now_iso, workspace_key};
use protocol::{BranchInfo, ModelSelection, ThreadSummary, TurnStatus, Workspace};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::Value;
use uuid::Uuid;

use super::format::{Result, SessionEntry, SessionError, SessionMetadata};
use super::manager::{SessionData, SessionManager};
use super::{new_entry_id, session_images_directory};

const DATABASE_VERSION: u32 = 1;
const ACTIVE_CHAIN_ENTRIES_SQL: &str = "WITH RECURSIVE chain(id, parent_id, seq, edit_origin_id, payload_json) AS (
     SELECT id, parent_id, seq, edit_origin_id, payload_json FROM entries WHERE session_id = ?1 AND id = ?2
     UNION ALL
     SELECT e.id, e.parent_id, e.seq, e.edit_origin_id, e.payload_json FROM chain JOIN entries e ON e.id = chain.parent_id WHERE e.session_id = ?1
 ) SELECT id, seq, edit_origin_id, payload_json FROM chain";
const ACTIVE_CHAIN_BRANCH_SQL: &str = "WITH RECURSIVE chain(id, parent_id, seq, edit_origin_id) AS (
     SELECT id, parent_id, seq, edit_origin_id FROM entries WHERE session_id = ?1 AND id = ?2
     UNION ALL
     SELECT e.id, e.parent_id, e.seq, e.edit_origin_id FROM chain JOIN entries e ON e.id = chain.parent_id WHERE e.session_id = ?1
 ) SELECT id, seq, edit_origin_id FROM chain";

/// Opens and shares the workbench's SQLite database and session attachment location.
#[derive(Debug, Clone)]
pub struct SessionStore {
    db: Arc<Mutex<Connection>>,
    attachments: PathBuf,
}

impl SessionStore {
    pub fn open(home: &Path) -> Result<Self> {
        std::fs::create_dir_all(home)?;
        let path = home.join("singularity.db");
        let mut db = Connection::open(&path)?;
        db.busy_timeout(Duration::from_millis(5000))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.set_prepared_statement_cache_capacity(32);
        let txn = db.transaction()?;
        let version: u32 = txn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => {
                txn.execute_batch(include_str!("schema.sql"))?;
                txn.pragma_update(None, "user_version", DATABASE_VERSION)?;
            }
            DATABASE_VERSION => {}
            _ => {
                return Err(SessionError::InvalidSession(format!(
                    "unsupported session database version {version}"
                )));
            }
        }
        txn.commit()?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            attachments: home.join("sessions"),
        })
    }

    pub fn create(
        &self,
        cwd: &Path,
        id: Uuid,
        selection: ModelSelection,
        disabled_modules: Vec<String>,
    ) -> Result<SessionManager> {
        let cwd = app_core::canonicalize_workspace(cwd).map_err(SessionError::InvalidSession)?;
        let timestamp = now_iso();
        let summary = ThreadSummary {
            thread_id: id.to_string(),
            cwd: display_path(&cwd),
            created_at: timestamp.clone(),
            updated_at: timestamp.clone(),
            title: None,
            status: None,
        };
        let mut db = self.lock();
        let txn = db.transaction()?;
        txn.prepare_cached(
            "INSERT INTO sessions (
                id, cwd, root_key, created_at, updated_at, model_json, disabled_modules_json
             ) VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)",
        )?
        .execute(params![
            summary.thread_id,
            summary.cwd,
            workspace_key(&cwd),
            timestamp,
            serde_json::to_string(&selection)?,
            serde_json::to_string(&disabled_modules)?,
        ])?;
        let entries = vec![SessionEntry::Metadata {
            id: new_entry_id(),
            timestamp,
            metadata: SessionMetadata::ThreadSettings { selection: selection.clone() },
        }];
        insert_entry(&txn, &summary.thread_id, None, None, &entries[0])?;
        txn.prepare_cached("UPDATE sessions SET active_leaf_id = ?2 WHERE id = ?1")?
            .execute(params![summary.thread_id, entries[0].id()])?;
        txn.commit()?;
        let data = self.data(summary, entries, selection, disabled_modules, HashMap::new());
        Ok(SessionManager::new(self.clone(), data))
    }

    pub fn open_session(&self, id: &str) -> Result<SessionManager> {
        validate_id(id)?;
        let mut db = self.lock();
        let txn = db.transaction()?;
        let (summary, model, disabled, leaf) = txn
            .prepare_cached(
                "SELECT id, cwd, created_at, updated_at, title, status, model_json, disabled_modules_json, active_leaf_id
                 FROM sessions WHERE id = ?1",
            )?
            .query_row([id], |row| {
                Ok((
                    read_summary(row)?,
                    serde_json::from_str::<ModelSelection>(row.get_ref(6)?.as_str()?),
                    serde_json::from_str::<Vec<String>>(row.get_ref(7)?.as_str()?),
                    row.get::<_, Option<String>>(8)?,
                ))
            })
            .optional()?
            .ok_or_else(|| SessionError::NotFound(id.into()))?;
        let (entries, branches) = load_entries_and_branches(&txn, id, leaf.as_deref())?;
        txn.commit()?;
        let data = self.data(summary, entries, model?, disabled?, branches);
        Ok(SessionManager::new(self.clone(), data))
    }

    fn data(
        &self,
        summary: ThreadSummary,
        entries: Vec<SessionEntry>,
        model: ModelSelection,
        disabled_modules: Vec<String>,
        branches: HashMap<String, BranchInfo>,
    ) -> SessionData {
        SessionData {
            attachments: self.attachments.clone(),
            cwd: PathBuf::from(&summary.cwd).components().collect(),
            summary,
            summary_version: 0,
            entries,
            model,
            disabled_modules,
            branches,
        }
    }

    pub fn list_threads(&self) -> Result<Vec<ThreadSummary>> {
        let db = self.lock();
        let mut query = db.prepare_cached(
            "SELECT id, cwd, created_at, updated_at, title, status FROM sessions ORDER BY updated_at DESC, id",
        )?;
        Ok(query.query_map([], read_summary)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let mut db = self.lock();
        let txn = db.transaction()?;
        if txn.execute("DELETE FROM sessions WHERE id = ?1", [id])? == 0 {
            return Err(SessionError::NotFound(id.into()));
        }
        txn.execute("DELETE FROM drafts WHERE session_key = ?1", [id])?;
        let paths: Vec<PathBuf> = super::ATTACHMENT_CATEGORIES
            .iter()
            .map(|category| self.attachments.join(category).join(id))
            .collect();
        let staging_name = staged_delete_name(id, Uuid::new_v4());
        let mut staged = Vec::new();
        let result = (|| -> Result<()> {
            for original in &paths {
                let temporary = original.with_file_name(&staging_name);
                match std::fs::rename(original, &temporary) {
                    Ok(()) => staged.push((original, temporary)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            txn.commit()?;
            Ok(())
        })();
        drop(db);
        for (original, temporary) in staged.into_iter().rev() {
            if result.is_ok() {
                if let Err(error) = std::fs::remove_dir_all(&temporary) {
                    tracing::warn!(?temporary, %error, "failed to remove staged session attachments");
                }
            } else if let Err(error) = std::fs::rename(&temporary, original) {
                tracing::error!(?temporary, ?original, %error, "failed to restore session attachments");
            }
        }
        result
    }

    /// Reconciles staged deletion directories left behind by an interrupted `delete`.
    /// Must only run after the exclusive data-directory lock is acquired and before serving requests.
    pub fn recover_staged_deletions(&self) {
        for category in super::ATTACHMENT_CATEGORIES {
            self.recover_staged_category(&self.attachments.join(category));
        }
    }

    fn recover_staged_category(&self, root: &Path) {
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                tracing::warn!(?root, %error, "failed to scan attachment directory for staged deletions");
                return;
            }
        };

        let mut candidates: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(?root, %error, "failed to read attachment directory entry during recovery");
                    continue;
                }
            };
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !name.starts_with(".delete-") {
                continue;
            }
            let path = entry.path();
            let Some((session_id, _op_id)) = parse_staged_delete_name(name) else {
                tracing::warn!(?path, "preserving unrecognized staged deletion entry");
                continue;
            };
            if !is_real_directory(&path) {
                tracing::warn!(?path, "preserving non-directory or reparse-point staged deletion entry");
                continue;
            }
            candidates.entry(session_id.to_owned()).or_default().push(path);
        }

        for (session_id, staged_dirs) in candidates {
            let exists = {
                let db = self.lock();
                db.prepare_cached("SELECT 1 FROM sessions WHERE id = ?1")
                    .and_then(|mut stmt| stmt.exists([session_id.as_str()]))
            };
            match exists {
                Err(error) => {
                    tracing::warn!(
                        %session_id,
                        ?staged_dirs,
                        %error,
                        "database query failed during staged deletion recovery; preserving directories"
                    );
                }
                Ok(false) => {
                    for staged in staged_dirs {
                        if let Err(error) = std::fs::remove_dir_all(&staged) {
                            tracing::warn!(
                                %session_id,
                                ?staged,
                                %error,
                                "failed to clean up committed staged deletion directory"
                            );
                        }
                    }
                }
                Ok(true) => {
                    let original = root.join(&session_id);
                    match std::fs::symlink_metadata(&original) {
                        Err(error)
                            if error.kind() == std::io::ErrorKind::NotFound && staged_dirs.len() == 1 =>
                        {
                            let staged = &staged_dirs[0];
                            if let Err(error) = std::fs::rename(staged, &original) {
                                tracing::warn!(
                                    %session_id,
                                    ?staged,
                                    ?original,
                                    %error,
                                    "failed to restore staged session directory"
                                );
                            }
                        }
                        Ok(_) => {
                            tracing::warn!(
                                %session_id,
                                ?original,
                                ?staged_dirs,
                                "both original and staged session directories exist; preserving both"
                            );
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            tracing::warn!(
                                %session_id,
                                ?staged_dirs,
                                "multiple staged deletion candidates exist for live session; preserving all"
                            );
                        }
                        Err(error) => {
                            tracing::warn!(
                                %session_id,
                                ?original,
                                ?staged_dirs,
                                %error,
                                "cannot inspect original session directory during recovery; preserving staged directories"
                            );
                        }
                    }
                }
            }
        }
    }

    pub fn image_data(&self, id: &str, image_id: &str) -> Result<String> {
        validate_id(id)?;
        let db = self.lock();
        let attachment = db
            .prepare_cached(
                "SELECT attachment_json FROM entry_images WHERE session_id = ?1 AND image_id = ?2 LIMIT 1",
            )?
            .query_row(params![id, image_id], |row| Ok(serde_json::from_str(row_str(row, 0)?)))
            .optional()?
            .transpose()?;
        let attachment = match attachment {
            Some(attachment) => attachment,
            None if !db.prepare_cached("SELECT 1 FROM sessions WHERE id = ?1")?.exists([id])? => {
                return Err(SessionError::NotFound(id.into()));
            }
            None => return Err(SessionError::InvalidSession("图片不在该任务历史中。".into())),
        };
        drop(db);
        let directory = session_images_directory(&self.attachments, id);
        Ok(crate::image::SavedImage { directory, attachment }.data_url()?)
    }

    pub fn list_drafts(&self) -> Result<BTreeMap<String, Value>> {
        let db = self.lock();
        let mut statement = db.prepare_cached("SELECT session_key, payload_json FROM drafts")?;
        statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, serde_json::from_str::<Value>(row.get_ref(1)?.as_str()?)))
            })?
            .map(|row| {
                let (key, value) = row?;
                Ok((key, value?))
            })
            .collect()
    }

    pub fn save_draft(&self, key: &str, draft: &Value) -> Result<()> {
        self.lock()
            .prepare_cached(
                "INSERT INTO drafts(session_key, payload_json, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_key) DO UPDATE SET payload_json = excluded.payload_json,
                                                       updated_at = excluded.updated_at",
            )?
            .execute(params![key, serde_json::to_string(draft)?, now_iso()])?;
        Ok(())
    }

    pub fn remove_drafts(&self, keys: &[String]) -> Result<()> {
        let mut db = self.lock();
        let txn = db.transaction()?;
        {
            let mut delete = txn.prepare_cached("DELETE FROM drafts WHERE session_key = ?1")?;
            for key in keys {
                delete.execute([key])?;
            }
        }
        txn.commit()?;
        Ok(())
    }

    pub fn read_prefs(&self) -> Result<Option<Value>> {
        let prefs = self
            .lock()
            .query_row("SELECT value_json FROM ui_prefs WHERE key = 'prefs'", [], |row| {
                Ok(serde_json::from_str::<Value>(row.get_ref(0)?.as_str()?))
            })
            .optional()?;
        Ok(prefs.transpose()?)
    }

    pub fn save_prefs(&self, prefs: &Value) -> Result<()> {
        self.lock().execute(
            "INSERT INTO ui_prefs(key, value_json) VALUES ('prefs', ?1)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            [serde_json::to_string(prefs)?],
        )?;
        Ok(())
    }

    pub fn list_workspaces(&self) -> Result<Vec<Workspace>> {
        let db = self.lock();
        let mut query = db.prepare("SELECT root FROM workspaces ORDER BY created_at, rowid")?;
        Ok(query
            .query_map([], |row| Ok(Workspace { root: row.get(0)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn find_workspace(&self, root: &str) -> Result<Option<Workspace>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT root FROM workspaces WHERE root_key = ?1",
                [workspace_key(Path::new(root))],
                |row| Ok(Workspace { root: row.get(0)? }),
            )
            .optional()?)
    }

    pub fn add_workspace(&self, root: &Path) -> Result<Workspace> {
        let canonical = app_core::canonicalize_workspace(root).map_err(SessionError::InvalidSession)?;
        let root = display_path(&canonical);
        let inserted = self.lock().execute(
            "INSERT INTO workspaces(root, root_key, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(root_key) DO NOTHING",
            params![root, workspace_key(&canonical), now_iso()],
        )?;
        if inserted == 0 {
            return Err(SessionError::InvalidSession("此项目已经添加。".into()));
        }
        Ok(Workspace { root })
    }

    pub fn remove_workspace(&self, root: &str) -> Result<()> {
        if self
            .lock()
            .execute("DELETE FROM workspaces WHERE root_key = ?1", [workspace_key(Path::new(root))])?
            == 0
        {
            return Err(SessionError::InvalidSession("项目不存在或已移除。".into()));
        }
        Ok(())
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().expect("session database lock poisoned")
    }
}

fn staged_delete_name(session_id: &str, op_id: Uuid) -> String {
    format!(".delete-{session_id}-{op_id}")
}

fn parse_staged_delete_name(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix(".delete-")?;
    if rest.len() != 73 || rest.as_bytes()[36] != b'-' {
        return None;
    }
    let session_id = &rest[..36];
    let op_id = &rest[37..];
    validate_id(session_id).ok()?;
    validate_id(op_id).ok()?;
    Some((session_id, op_id))
}

fn is_real_directory(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let ft = meta.file_type();
    if !ft.is_dir() || ft.is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return false;
        }
    }
    true
}

fn validate_id(id: &str) -> Result<()> {
    let bytes = id.as_bytes();
    let valid = bytes.len() == 36
        && bytes.iter().enumerate().all(|(idx, &b)| {
            if matches!(idx, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        });
    if valid {
        Ok(())
    } else {
        Err(SessionError::InvalidSession(format!(
            "session id must be a canonical lowercase UUID: {id}"
        )))
    }
}

pub(super) const fn turn_status_str(status: TurnStatus) -> &'static str {
    match status {
        TurnStatus::Running => "running",
        TurnStatus::Completed => "completed",
        TurnStatus::Failed => "failed",
        TurnStatus::Stopped => "stopped",
        TurnStatus::Interrupted => "interrupted",
    }
}

fn read_summary(row: &Row<'_>) -> rusqlite::Result<ThreadSummary> {
    let status = match row.get_ref(5)?.as_str_or_null()? {
        Some("running") => Some(TurnStatus::Running),
        Some("completed") => Some(TurnStatus::Completed),
        Some("failed") => Some(TurnStatus::Failed),
        Some("stopped") => Some(TurnStatus::Stopped),
        Some("interrupted") => Some(TurnStatus::Interrupted),
        Some(raw) => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Text,
                format!("unknown turn status: {raw}").into(),
            ));
        }
        None => None,
    };
    Ok(ThreadSummary {
        thread_id: row.get(0)?,
        cwd: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        title: row.get(4)?,
        status,
    })
}

pub(super) fn insert_entry(
    txn: &Transaction<'_>,
    session_id: &str,
    parent_id: Option<&str>,
    edit_origin_id: Option<&str>,
    entry: &SessionEntry,
) -> Result<()> {
    let kind = match entry {
        SessionEntry::Message { .. } => "message",
        SessionEntry::Record { .. } => "record",
        SessionEntry::Metadata { .. } => "metadata",
        SessionEntry::Compaction { .. } => "compaction",
    };
    let seq = txn
        .prepare_cached(
            "INSERT INTO entries(id, session_id, parent_id, edit_origin_id, timestamp, kind, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING seq",
        )?
        .query_row(
            params![
                entry.id(),
                session_id,
                parent_id,
                edit_origin_id,
                entry.timestamp(),
                kind,
                serde_json::to_string(entry)?
            ],
            |row| row.get::<_, i64>(0),
        )?;
    if let SessionEntry::Message { message, .. } = entry {
        let mut images = message.images().peekable();
        if images.peek().is_some() {
            let mut stmt = txn.prepare_cached(
                "INSERT OR IGNORE INTO entry_images(session_id, image_id, entry_id, attachment_json)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for image in images {
                stmt.execute(params![session_id, image.id, entry.id(), serde_json::to_string(image)?])?;
            }
        }
    }
    super::search::index_entry(txn, seq, session_id, entry)
}

fn query_edits_by_origin(txn: &Transaction<'_>, id: &str) -> Result<HashMap<String, Vec<(i64, String)>>> {
    let mut edits_by_origin = HashMap::<String, Vec<(i64, String)>>::new();
    let mut edit_stmt = txn.prepare_cached(
        "SELECT id, edit_origin_id, seq
         FROM entries WHERE session_id = ?1 AND edit_origin_id IS NOT NULL",
    )?;
    let rows = edit_stmt.query_map([id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
    })?;
    for row in rows {
        let (entry_id, origin_id, seq) = row?;
        edits_by_origin.entry(origin_id).or_default().push((seq, entry_id));
    }
    Ok(edits_by_origin)
}

fn record_branch_row(
    txn: &Transaction<'_>,
    session_id: &str,
    row: &Row<'_>,
    edits_by_origin: &mut HashMap<String, Vec<(i64, String)>>,
    branches: &mut HashMap<String, BranchInfo>,
) -> Result<()> {
    let active_id = row_str(row, 0)?;
    let origin_id = row_opt_str(row, 2)?.unwrap_or(active_id);
    let Some(mut family) = edits_by_origin.remove(origin_id) else {
        return Ok(());
    };
    let origin_seq = if origin_id == active_id {
        Some(row.get::<_, i64>(1)?)
    } else {
        txn.prepare_cached("SELECT seq FROM entries WHERE session_id = ?1 AND id = ?2")?
            .query_row(params![session_id, origin_id], |r| r.get::<_, i64>(0))
            .optional()?
    };
    if let Some(origin_seq) = origin_seq {
        family.push((origin_seq, origin_id.to_owned()));
    }
    family.sort_unstable_by_key(|(seq, _)| *seq);
    let sibling_entry_ids: Vec<String> = family.into_iter().map(|(_, entry_id)| entry_id).collect();
    let total = u32::try_from(sibling_entry_ids.len()).expect("branch count fits in u32");
    let index = (1..=total)
        .zip(&sibling_entry_ids)
        .find_map(|(index, sibling)| (sibling == active_id).then_some(index))
        .expect("the active entry belongs to its edit family");
    branches.insert(active_id.to_owned(), BranchInfo { index, total, sibling_entry_ids });
    Ok(())
}

fn row_str<'a>(row: &'a Row<'_>, index: usize) -> rusqlite::Result<&'a str> {
    row.get_ref(index)?.as_str().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn row_opt_str<'a>(row: &'a Row<'_>, index: usize) -> rusqlite::Result<Option<&'a str>> {
    row.get_ref(index)?.as_str_or_null().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub(super) fn load_entries_and_branches(
    txn: &Transaction<'_>,
    id: &str,
    leaf: Option<&str>,
) -> Result<(Vec<SessionEntry>, HashMap<String, BranchInfo>)> {
    let Some(leaf) = leaf else {
        return Ok((Vec::new(), HashMap::new()));
    };
    let mut edits_by_origin = query_edits_by_origin(txn, id)?;
    let has_edits = !edits_by_origin.is_empty();
    let mut branches = HashMap::new();
    let mut entries = Vec::new();
    if !has_edits {
        // Sequential scan over session_entries when unedited; verify the parent chain matches the CTE.
        let mut linear = txn.prepare_cached(
            "SELECT parent_id, payload_json FROM entries WHERE session_id = ?1 ORDER BY seq",
        )?;
        let mut rows = linear.query([id])?;
        let mut is_linear = true;
        while let Some(row) = rows.next()? {
            if row_opt_str(row, 0)? != entries.last().map(SessionEntry::id) {
                is_linear = false;
                break;
            }
            entries.push(serde_json::from_str(row_str(row, 1)?)?);
        }
        if is_linear && entries.last().map(SessionEntry::id) == Some(leaf) {
            return Ok((entries, branches));
        }
        entries.clear();
    }
    let mut statement = txn.prepare_cached(ACTIVE_CHAIN_ENTRIES_SQL)?;
    let mut rows = statement.query(params![id, leaf])?;
    while let Some(row) = rows.next()? {
        entries.push(serde_json::from_str(row_str(row, 3)?)?);
        if has_edits {
            record_branch_row(txn, id, row, &mut edits_by_origin, &mut branches)?;
        }
    }
    // Walking leaf -> parent_id visits rows in strictly descending seq order.
    entries.reverse();
    Ok((entries, branches))
}

pub(super) fn branch_info(
    txn: &Transaction<'_>,
    id: &str,
    leaf: Option<&str>,
) -> Result<HashMap<String, BranchInfo>> {
    let Some(leaf) = leaf else {
        return Ok(HashMap::new());
    };
    let mut edits_by_origin = query_edits_by_origin(txn, id)?;
    if edits_by_origin.is_empty() {
        return Ok(HashMap::new());
    }
    let mut active_stmt = txn.prepare_cached(ACTIVE_CHAIN_BRANCH_SQL)?;
    let mut branches = HashMap::new();
    let mut rows = active_stmt.query(params![id, leaf])?;
    while let Some(row) = rows.next()? {
        record_branch_row(txn, id, row, &mut edits_by_origin, &mut branches)?;
    }
    Ok(branches)
}
