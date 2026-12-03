use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use app_core::{display_path, now_iso, workspace_key};
use protocol::{BranchInfo, ModelSelection, ThreadSummary, Workspace};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::Value;
use uuid::Uuid;

use super::format::{Result, SessionEntry, SessionError, SessionMetadata};
use super::manager::{SessionData, SessionManager};
use super::{new_entry_id, session_images_directory, session_outputs_directory};

const DATABASE_VERSION: u32 = 2;
const SUMMARY_COLUMNS: &str = "id, cwd, created_at, updated_at, title, status, manually_stopped";
const ACTIVE_CHAIN: &str = "
    WITH RECURSIVE chain(id, parent_id) AS (
        SELECT id, parent_id FROM entries WHERE session_id = ?1 AND id = ?2
        UNION ALL
        SELECT e.id, e.parent_id FROM chain JOIN entries e ON e.id = chain.parent_id
        WHERE e.session_id = ?1
    )";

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
        let txn = db.transaction()?;
        let version: u32 = txn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => {
                txn.execute_batch(include_str!("schema.sql"))?;
                txn.pragma_update(None, "user_version", DATABASE_VERSION)?;
            }
            1 => {
                super::search::upgrade_search_index(&txn)?;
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
            manually_stopped: false,
        };
        let mut db = self.lock();
        let txn = db.transaction()?;
        txn.execute(
            "INSERT INTO sessions (
                id, cwd, root_key, created_at, updated_at, model_json, disabled_modules_json
             ) VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)",
            params![
                summary.thread_id,
                summary.cwd,
                workspace_key(&cwd),
                timestamp,
                serde_json::to_string(&selection)?,
                serde_json::to_string(&disabled_modules)?,
            ],
        )?;
        let mut entries = vec![SessionEntry::Metadata {
            id: new_entry_id(),
            timestamp: timestamp.clone(),
            metadata: SessionMetadata::ThreadSettings { selection: selection.clone() },
        }];
        if !disabled_modules.is_empty() {
            entries.push(SessionEntry::Metadata {
                id: new_entry_id(),
                timestamp,
                metadata: SessionMetadata::DisabledModules { ids: disabled_modules.clone() },
            });
        }
        let mut leaf = None;
        for entry in &entries {
            insert_entry(&txn, &summary.thread_id, leaf, None, entry)?;
            leaf = Some(entry.id());
        }
        txn.execute(
            "UPDATE sessions SET active_leaf_id = ?2 WHERE id = ?1",
            params![summary.thread_id, leaf],
        )?;
        txn.commit()?;
        let data = self.data(summary, entries, selection, disabled_modules, HashMap::new());
        Ok(SessionManager::new(self.clone(), data))
    }

    pub fn open_session(&self, id: &str) -> Result<SessionManager> {
        validate_id(id)?;
        let mut db = self.lock();
        let txn = db.transaction()?;
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS}, model_json, disabled_modules_json, active_leaf_id
             FROM sessions WHERE id = ?1"
        );
        let (summary, model, disabled, leaf): (_, String, String, Option<String>) = txn
            .query_row(&sql, [id], |row| Ok((read_summary(row)?, row.get(7)?, row.get(8)?, row.get(9)?)))
            .optional()?
            .ok_or_else(|| SessionError::NotFound(id.into()))?;
        let entries = load_entries(&txn, id, leaf.as_deref())?;
        let branches = branch_info(&txn, id, leaf.as_deref())?;
        txn.commit()?;
        let data = self.data(
            summary,
            entries,
            serde_json::from_str(&model)?,
            serde_json::from_str(&disabled)?,
            branches,
        );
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
            entries,
            model,
            disabled_modules,
            branches,
        }
    }

    pub fn list_threads(&self) -> Result<Vec<ThreadSummary>> {
        let db = self.lock();
        let mut query =
            db.prepare(&format!("SELECT {SUMMARY_COLUMNS} FROM sessions ORDER BY updated_at DESC, id"))?;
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
        let paths = [
            session_images_directory(&self.attachments, id),
            session_outputs_directory(&self.attachments, id),
        ];
        let staging_name = format!(".delete-{}", Uuid::new_v4());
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

    pub fn image_data(&self, id: &str, image_id: &str) -> Result<String> {
        validate_id(id)?;
        let db = self.lock();
        let attachment: Option<String> = db
            .query_row(
                "SELECT json_remove(image.value, '$.type')
             FROM entries e JOIN json_each(e.payload_json, '$.message.content') image
             WHERE e.session_id = ?1 AND e.kind = 'message'
                AND image.value ->> '$.type' = 'image' AND image.value ->> '$.id' = ?2
             LIMIT 1",
                params![id, image_id],
                |row| row.get(0),
            )
            .optional()?;
        let attachment = match attachment {
            Some(attachment) => serde_json::from_str(&attachment)?,
            None if !db.prepare("SELECT 1 FROM sessions WHERE id = ?1")?.exists([id])? => {
                return Err(SessionError::NotFound(id.into()));
            }
            None => return Err(SessionError::InvalidSession("图片不在该任务历史中。".into())),
        };
        drop(db);
        let image = crate::image::SavedImage {
            directory: session_images_directory(&self.attachments, id),
            attachment,
        };
        Ok(image.data_url()?)
    }

    pub fn list_drafts(&self) -> Result<BTreeMap<String, Value>> {
        let db = self.lock();
        let mut statement = db.prepare("SELECT session_key, payload_json FROM drafts")?;
        statement
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .map(|row| {
                let (key, json) = row?;
                Ok((key, serde_json::from_str(&json)?))
            })
            .collect()
    }

    pub fn save_draft(&self, key: &str, draft: &Value) -> Result<()> {
        self.lock().execute(
            "INSERT INTO drafts(session_key, payload_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_key) DO UPDATE SET payload_json = excluded.payload_json,
                                                   updated_at = excluded.updated_at",
            params![key, serde_json::to_string(draft)?, now_iso()],
        )?;
        Ok(())
    }

    pub fn remove_drafts(&self, keys: &[String]) -> Result<()> {
        let mut db = self.lock();
        let txn = db.transaction()?;
        {
            let mut delete = txn.prepare("DELETE FROM drafts WHERE session_key = ?1")?;
            for key in keys {
                delete.execute([key])?;
            }
        }
        txn.commit()?;
        Ok(())
    }

    pub fn read_prefs(&self) -> Result<Option<Value>> {
        let json: Option<String> = self
            .lock()
            .query_row("SELECT value_json FROM ui_prefs WHERE key = 'prefs'", [], |row| row.get(0))
            .optional()?;
        Ok(json.as_deref().map(serde_json::from_str).transpose()?)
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

fn validate_id(id: &str) -> Result<()> {
    if Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id) {
        Ok(())
    } else {
        Err(SessionError::InvalidSession(format!(
            "session id must be a canonical lowercase UUID: {id}"
        )))
    }
}

fn read_summary(row: &Row<'_>) -> rusqlite::Result<ThreadSummary> {
    let status: Option<String> = row.get(5)?;
    let status =
        status
            .map(|status| serde_json::from_value(Value::String(status)))
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error))
            })?;
    Ok(ThreadSummary {
        thread_id: row.get(0)?,
        cwd: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        title: row.get(4)?,
        status,
        manually_stopped: row.get(6)?,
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
    let seq = txn.query_row(
        "INSERT INTO entries(id, session_id, parent_id, edit_origin_id, timestamp, kind, payload_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING seq",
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
    super::search::index_entry(txn, seq, session_id, entry)
}

pub(super) fn load_entries(txn: &Transaction<'_>, id: &str, leaf: Option<&str>) -> Result<Vec<SessionEntry>> {
    let mut statement = txn.prepare(&format!(
        "{ACTIVE_CHAIN}
         SELECT e.payload_json FROM chain JOIN entries e ON e.id = chain.id ORDER BY e.seq"
    ))?;
    statement
        .query_map(params![id, leaf], |row| row.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str(&row?)?))
        .collect()
}

pub(super) fn branch_info(
    txn: &Transaction<'_>,
    id: &str,
    leaf: Option<&str>,
) -> Result<HashMap<String, BranchInfo>> {
    let mut statement = txn.prepare(&format!(
        "{ACTIVE_CHAIN},
         active(id, origin) AS (
             SELECT e.id, coalesce(e.edit_origin_id, e.id)
             FROM chain JOIN entries e ON e.id = chain.id
         ),
         edits(active_id, origin, sibling_id, seq) AS (
             SELECT active.id, active.origin, e.id, e.seq
             FROM active JOIN entries e ON e.session_id = ?1 AND e.edit_origin_id = active.origin
         )
         SELECT active_id, sibling_id, seq FROM edits
         UNION ALL
         SELECT family.active_id, e.id, e.seq FROM entries e
         JOIN (SELECT DISTINCT active_id, origin FROM edits) family ON e.id = family.origin
         ORDER BY active_id, seq"
    ))?;
    let rows = statement
        .query_map(params![id, leaf], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut families = HashMap::<String, Vec<String>>::new();
    for row in rows {
        let (active, sibling) = row?;
        families.entry(active).or_default().push(sibling);
    }
    Ok(families
        .into_iter()
        .map(|(active, sibling_entry_ids)| {
            let total = u32::try_from(sibling_entry_ids.len()).expect("branch count fits in u32");
            let index = (1..=total)
                .zip(&sibling_entry_ids)
                .find_map(|(index, sibling)| (sibling == &active).then_some(index))
                .expect("the active entry belongs to its edit family");
            (active, BranchInfo { index, total, sibling_entry_ids })
        })
        .collect())
}
