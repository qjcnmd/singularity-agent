use std::path::Path;

use app_core::workspace_key;
use model::{ContentBlock, Message};
use protocol::SessionSearchHit;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::format::{Result, SessionEntry};
use super::store::SessionStore;

impl SessionStore {
    pub fn search(&self, query: &str, workspace_root: Option<&str>) -> Result<Vec<SessionSearchHit>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let root_key = workspace_root.map(|root| workspace_key(Path::new(root)));
        let use_fts = query.chars().count() >= 3;
        let query = fold(query);
        let db = self.lock();
        let (condition, pattern) = if use_fts {
            (
                "d.rowid IN (SELECT rowid FROM entries_fts WHERE entries_fts MATCH ?1)",
                format!("\"{}\"", query.replace('"', "\"\"")),
            )
        } else {
            ("instr(d.content_folded, ?1) > 0", query.clone())
        };
        search(&db, condition, &pattern, root_key.as_deref(), &query)
    }
}

fn search(
    db: &Connection,
    condition: &str,
    pattern: &str,
    root_key: Option<&str>,
    query: &str,
) -> Result<Vec<SessionSearchHit>> {
    let sql = format!(
        "WITH hits AS MATERIALIZED (
            SELECT s.id, w.root, s.title, s.updated_at, max(d.rowid) AS seq
            FROM search_docs d JOIN sessions s ON s.id = d.session_id
            JOIN workspaces w ON w.root_key = s.root_key
            WHERE ({condition}) AND (?2 IS NULL OR w.root_key = ?2)
            GROUP BY s.id ORDER BY s.updated_at DESC, s.id LIMIT 50
         )
         SELECT hits.id, hits.root, hits.title, d.entry_id, d.content,
                instr(d.content_folded, ?3), hits.updated_at
         FROM hits JOIN search_docs d ON d.rowid = hits.seq
         ORDER BY hits.updated_at DESC, hits.id"
    );
    let mut statement = db.prepare(&sql)?;
    Ok(statement
        .query_map(params![pattern, root_key, query], |row| {
            let content = row.get_ref(4)?.as_str()?;
            Ok(SessionSearchHit {
                session_id: row.get(0)?,
                workspace_root: row.get(1)?,
                title: row.get(2)?,
                entry_id: row.get(3)?,
                snippet: snippet(content, row.get::<_, u32>(5)? as usize),
                updated_at: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn fold(text: &str) -> String {
    // Lowercase each character independently so a substring folds like the same text in a document.
    text.chars().flat_map(char::to_lowercase).collect()
}

fn snippet(content: &str, folded_start: usize) -> String {
    let mut remaining = folded_start.saturating_sub(1);
    let start = content
        .chars()
        .take_while(|character| {
            let length = character.to_lowercase().count();
            let before_match = remaining >= length;
            remaining = remaining.saturating_sub(length);
            before_match
        })
        .count();
    content.chars().skip(start.saturating_sub(32)).take(66).collect()
}

pub(super) fn upgrade_search_index(txn: &Transaction<'_>) -> Result<()> {
    txn.execute_batch(
        "ALTER TABLE search_docs ADD COLUMN content_folded TEXT NOT NULL DEFAULT '';
         DROP TRIGGER search_docs_insert;
         DROP TRIGGER search_docs_delete;
         DROP TABLE entries_fts;",
    )?;
    txn.execute_batch(include_str!("schema.sql"))?;
    let mut read =
        txn.prepare("SELECT rowid, content FROM search_docs WHERE rowid > ?1 ORDER BY rowid LIMIT 1")?;
    let mut update = txn.prepare("UPDATE search_docs SET content_folded = ?2 WHERE rowid = ?1")?;
    let mut rowid = 0;
    while let Some((next, content)) = read
        .query_row([rowid], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
        .optional()?
    {
        update.execute(params![next, fold(&content)])?;
        rowid = next;
    }
    txn.execute(
        "INSERT INTO entries_fts(rowid, content_folded) SELECT rowid, content_folded FROM search_docs",
        [],
    )?;
    Ok(())
}

pub(super) fn index_entry(
    txn: &Transaction<'_>,
    seq: i64,
    session_id: &str,
    entry: &SessionEntry,
) -> Result<()> {
    if let SessionEntry::Message { message, display, .. } = entry {
        let role = match message {
            Message::User { .. } => "user",
            Message::Assistant { .. } => "assistant",
            _ => return Ok(()),
        };
        let content = message
            .content()
            .iter()
            .enumerate()
            .filter_map(|(index, block)| {
                if let ContentBlock::Text { text, .. } = block {
                    Some(crate::message::user_text_for_display(display.as_ref(), index, text))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !content.trim().is_empty() {
            txn.execute(
                "INSERT INTO search_docs(rowid, entry_id, session_id, role, content, content_folded)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![seq, entry.id(), session_id, role, content, fold(&content)],
            )?;
        }
    }
    Ok(())
}
