use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use app_core::{display_path, now_iso, workspace_key};
use protocol::{BranchInfo, ModelSelection, ThreadSummary, TurnStatus, Workspace};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, Transaction, params};
use serde_json::Value;
use uuid::Uuid;

use super::format::{Result, SessionEntry, SessionError, SessionMetadata};
use super::manager::{SessionData, SessionManager};
use super::{new_entry_id, session_images_directory};

const DATABASE_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct SessionStore {
    db: Arc<Mutex<Connection>>,
    read_db: Arc<Mutex<Connection>>,
    attachments: PathBuf,
}

fn configure_connection(db: &Connection) -> rusqlite::Result<()> {
    db.busy_timeout(Duration::from_millis(5000))?;
    db.pragma_update(None, "cache_size", -8192i64)?;
    db.pragma_update(None, "temp_store", "MEMORY")?;
    db.pragma_update(None, "mmap_size", 16_777_216i64)?;
    db.set_prepared_statement_cache_capacity(64);
    Ok(())
}

impl SessionStore {
    pub fn open(home: &Path) -> Result<Self> {
        std::fs::create_dir_all(home)?;
        let path = home.join("singularity.db");
        let mut db = Connection::open(&path)?;
        configure_connection(&db)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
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
        txn.execute_batch(
            "CREATE INDEX IF NOT EXISTS sessions_root_updated ON sessions(root_key, updated_at DESC, id);",
        )?;
        txn.commit()?;
        let read_db = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure_connection(&read_db)?;
        read_db.pragma_update(None, "query_only", true)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            read_db: Arc::new(Mutex::new(read_db)),
            attachments: home.join("sessions"),
        })
    }

    pub fn shrink_memory(&self) {
        let _ = self.lock().execute_batch("PRAGMA shrink_memory;");
        let _ = self.lock_read().execute_batch("PRAGMA shrink_memory;");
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
        let (summary, model_json, disabled_json, raw_entries, branches) = {
            let mut db = self.lock_read();
            let txn = db.transaction()?;
            let (summary, model_json, disabled_json, leaf) = txn
                .prepare_cached(
                    "SELECT id, cwd, created_at, updated_at, title, status, model_json, disabled_modules_json, active_leaf_id
                     FROM sessions WHERE id = ?1",
                )?
                .query_row([id], |row| {
                    Ok((
                        read_summary(row)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, Option<String>>(8)?,
                    ))
                })
                .optional()?
                .ok_or_else(|| SessionError::NotFound(id.into()))?;
            let (raw_entries, branches) = load_raw_entries_and_branches(&txn, id, leaf.as_deref())?;
            txn.commit()?;
            (summary, model_json, disabled_json, raw_entries, branches)
        };
        let model: ModelSelection = serde_json::from_str(&model_json)?;
        let disabled: Vec<String> = serde_json::from_str(&disabled_json)?;
        let mut entries = Vec::with_capacity(raw_entries.len());
        for raw in raw_entries {
            entries.push(serde_json::from_str(&raw)?);
        }
        let data = self.data(summary, entries, model, disabled, branches);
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
            token_cache: Arc::new(std::sync::RwLock::new(HashMap::new())),
        }
    }

    pub fn list_threads(&self) -> Result<Vec<ThreadSummary>> {
        let db = self.lock_read();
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
                let db = self.lock_read();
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

    fn saved_image(&self, id: &str, image_id: &str) -> Result<crate::image::SavedImage> {
        validate_id(id)?;
        let db = self.lock_read();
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
        Ok(crate::image::SavedImage { directory, attachment })
    }

    pub fn image_data(&self, id: &str, image_id: &str) -> Result<String> {
        Ok(self.saved_image(id, image_id)?.data_url()?)
    }

    pub fn image_bytes(&self, id: &str, image_id: &str) -> Result<Vec<u8>> {
        Ok(self.saved_image(id, image_id)?.read_bytes()?)
    }

    pub fn list_drafts(&self) -> Result<BTreeMap<String, Value>> {
        let db = self.lock_read();
        let mut statement = db.prepare_cached("SELECT session_key, payload_json FROM drafts")?;
        let mut rows = statement.query([])?;
        let mut drafts = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let raw: String = row.get(1)?;
            match serde_json::from_str::<Value>(&raw) {
                Ok(value) => {
                    drafts.insert(key, value);
                }
                Err(error) => tracing::warn!(%error, key, "ignoring malformed persisted draft"),
            }
        }
        Ok(drafts)
    }

    pub fn list_draft_keys(&self) -> Result<Vec<String>> {
        let db = self.lock_read();
        let mut statement = db.prepare_cached("SELECT session_key FROM drafts")?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn read_draft(&self, key: &str) -> Result<Option<Value>> {
        let db = self.lock_read();
        let raw = db
            .prepare_cached("SELECT payload_json FROM drafts WHERE session_key = ?1")?
            .query_row([key], |row| row.get::<_, String>(0))
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        match serde_json::from_str::<Value>(&raw) {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                tracing::warn!(%error, key, "ignoring malformed persisted draft");
                Ok(None)
            }
        }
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
            .lock_read()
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
        let db = self.lock_read();
        let mut query = db.prepare("SELECT root FROM workspaces ORDER BY created_at, rowid")?;
        Ok(query
            .query_map([], |row| Ok(Workspace { root: row.get(0)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn find_workspace(&self, root: &str) -> Result<Option<Workspace>> {
        Ok(self
            .lock_read()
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

    pub(super) fn lock_read(&self) -> MutexGuard<'_, Connection> {
        self.read_db.lock().expect("session read database lock poisoned")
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

fn row_str<'a>(row: &'a Row<'_>, index: usize) -> rusqlite::Result<&'a str> {
    row.get_ref(index)?.as_str().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

type ActiveChainMeta = (Vec<(i64, String)>, HashMap<String, BranchInfo>);

fn resolve_active_chain(txn: &Transaction<'_>, id: &str, leaf: &str) -> Result<ActiveChainMeta> {
    let mut meta_stmt = txn.prepare_cached(
        "SELECT seq, id, parent_id, edit_origin_id FROM entries WHERE session_id = ?1 ORDER BY seq",
    )?;
    let meta_rows: Vec<(i64, String, Option<String>, Option<String>)> = meta_stmt
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;

    if meta_rows.last().is_some_and(|row| row.1 == leaf)
        && meta_rows.iter().enumerate().all(|(i, (_, _, parent, origin))| {
            origin.is_none() && parent.as_deref() == i.checked_sub(1).map(|prev| meta_rows[prev].1.as_str())
        })
    {
        let chain = meta_rows.into_iter().map(|(seq, id, _, _)| (seq, id)).collect();
        return Ok((chain, HashMap::new()));
    }

    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(meta_rows.len());
    let mut edits_by_origin: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
    for (idx, (seq, entry_id, _, edit_origin)) in meta_rows.iter().enumerate() {
        by_id.insert(entry_id.as_str(), idx);
        if let Some(origin) = edit_origin.as_deref() {
            edits_by_origin.entry(origin).or_default().push((*seq, entry_id.as_str()));
        }
    }

    let mut active_indices = Vec::new();
    let mut cur = Some(leaf);
    while let Some(cur_id) = cur {
        let Some(&idx) = by_id.get(cur_id) else {
            break;
        };
        active_indices.push(idx);
        cur = meta_rows[idx].2.as_deref();
    }
    active_indices.reverse();

    let mut branches = HashMap::new();
    if !edits_by_origin.is_empty() {
        for &idx in &active_indices {
            let (active_seq, ref active_id, _, ref edit_origin) = meta_rows[idx];
            let origin_id = edit_origin.as_deref().unwrap_or(active_id.as_str());
            let Some(mut family) = edits_by_origin.remove(origin_id) else {
                continue;
            };
            let origin_seq = if origin_id == active_id {
                Some(active_seq)
            } else {
                by_id.get(origin_id).map(|&oi| meta_rows[oi].0)
            };
            if let Some(origin_seq) = origin_seq {
                family.push((origin_seq, origin_id));
            }
            family.sort_unstable_by_key(|(seq, _)| *seq);
            let sibling_entry_ids: Vec<String> =
                family.into_iter().map(|(_, entry_id)| entry_id.to_owned()).collect();
            let total = u32::try_from(sibling_entry_ids.len()).expect("branch count fits in u32");
            let index = (1..=total)
                .zip(&sibling_entry_ids)
                .find_map(|(index, sibling)| (sibling == active_id).then_some(index))
                .expect("the active entry belongs to its edit family");
            branches.insert(active_id.clone(), BranchInfo { index, total, sibling_entry_ids });
        }
    }
    let active_chain = active_indices
        .into_iter()
        .map(|idx| (meta_rows[idx].0, meta_rows[idx].1.clone()))
        .collect();
    Ok((active_chain, branches))
}

fn load_payloads_for_seqs(txn: &Transaction<'_>, id: &str, seqs: &[i64]) -> Result<Vec<String>> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(seqs.len());
    if seqs.len() <= 32 {
        let mut by_seq = txn.prepare_cached("SELECT payload_json FROM entries WHERE seq = ?1")?;
        for &seq in seqs {
            out.push(by_seq.query_row([seq], |r| r.get::<_, String>(0))?);
        }
        return Ok(out);
    }
    let seq_set: std::collections::HashSet<i64> = seqs.iter().copied().collect();
    let mut pay_stmt =
        txn.prepare_cached("SELECT seq, payload_json FROM entries WHERE session_id = ?1 ORDER BY seq")?;
    let mut rows = pay_stmt.query([id])?;
    while let Some(row) = rows.next()? {
        if seq_set.contains(&row.get::<_, i64>(0)?) {
            out.push(row.get::<_, String>(1)?);
        }
    }
    Ok(out)
}

fn load_raw_entries_and_branches(
    txn: &Transaction<'_>,
    id: &str,
    leaf: Option<&str>,
) -> Result<(Vec<String>, HashMap<String, BranchInfo>)> {
    let Some(leaf) = leaf else {
        return Ok((Vec::new(), HashMap::new()));
    };
    let (active_chain, branches) = resolve_active_chain(txn, id, leaf)?;
    let seqs: Vec<i64> = active_chain.iter().map(|(seq, _)| *seq).collect();
    let raw_entries = load_payloads_for_seqs(txn, id, &seqs)?;
    Ok((raw_entries, branches))
}

pub(super) fn load_suffix_and_branches(
    txn: &Transaction<'_>,
    id: &str,
    leaf: &str,
    existing_ids: &HashMap<&str, usize>,
) -> Result<(usize, Vec<String>, HashMap<String, BranchInfo>)> {
    let (active_chain, branches) = resolve_active_chain(txn, id, leaf)?;
    let mut shared_prefix = 0usize;
    for (pos, (_, entry_id)) in active_chain.iter().enumerate() {
        if existing_ids.get(entry_id.as_str()).copied() == Some(pos) {
            shared_prefix = pos + 1;
        } else {
            break;
        }
    }
    let suffix_seqs: Vec<i64> = active_chain[shared_prefix..].iter().map(|(seq, _)| *seq).collect();
    let suffix_raw = load_payloads_for_seqs(txn, id, &suffix_seqs)?;
    Ok((shared_prefix, suffix_raw, branches))
}

pub(super) fn branch_info(
    txn: &Transaction<'_>,
    id: &str,
    leaf: Option<&str>,
) -> Result<HashMap<String, BranchInfo>> {
    let Some(leaf) = leaf else {
        return Ok(HashMap::new());
    };
    let (_, branches) = resolve_active_chain(txn, id, leaf)?;
    Ok(branches)
}
