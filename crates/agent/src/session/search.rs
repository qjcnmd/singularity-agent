use std::collections::HashSet;
use std::path::Path;

use app_core::workspace_key;
use model::{ContentBlock, Message};
use protocol::SessionSearchHit;
use rusqlite::{Connection, Transaction, params};

use super::format::{Result, SessionEntry, user_visible_text};
use super::store::SessionStore;

impl SessionStore {
    pub fn search(&self, query: &str, workspace_root: Option<&str>) -> Result<Vec<SessionSearchHit>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let root_key = workspace_root.map(|root| workspace_key(Path::new(root)));
        let query = fold(query);
        let mut chars = query.chars();
        let (first, second, third) = (chars.next(), chars.next(), chars.next());
        let db = self.lock();
        let (condition, pattern) = if third.is_some() && !query.contains('\0') {
            (
                "d.rowid IN (SELECT rowid FROM entries_fts WHERE entries_fts MATCH ?1)",
                format!("\"{}\"", query.replace('"', "\"\"")),
            )
        } else if let (Some(a), Some(b)) = (first, second)
            && third.is_none()
            && !a.is_ascii()
            && !b.is_ascii()
        {
            (
                "d.rowid IN (SELECT rowid FROM entries_cjk_fts WHERE entries_cjk_fts MATCH ?1)",
                format!("\"{query}\""),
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

fn extract_non_ascii_bigrams(folded: &str) -> String {
    let mut seen = HashSet::new();
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for ch in folded.chars() {
        if ch.is_ascii() {
            prev = None;
            continue;
        }
        if let Some(first) = prev
            && seen.insert((first, ch))
        {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push(first);
            out.push(ch);
        }
        prev = Some(ch);
    }
    out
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
                    if matches!(message, Message::User { .. }) {
                        user_visible_text(display.as_ref(), index, text)
                    } else {
                        Some(text.as_str())
                    }
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !content.trim().is_empty() {
            let folded = fold(&content);
            let bigrams = extract_non_ascii_bigrams(&folded);
            txn.execute(
                "INSERT INTO search_docs(rowid, entry_id, session_id, role, content, content_folded, cjk_bigrams)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![seq, entry.id(), session_id, role, content, folded, bigrams],
            )?;
        }
    }
    Ok(())
}
