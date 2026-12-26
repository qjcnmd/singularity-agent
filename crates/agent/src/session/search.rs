use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;

use app_core::workspace_key;
use model::{ContentBlock, Message};
use protocol::SessionSearchHit;
use rusqlite::{Transaction, params};

use super::format::{Result, SessionEntry, user_visible_text};
use super::store::SessionStore;

macro_rules! search_sql {
    ($table:literal, global) => {
        // Collapse multiple hits per session before looking up its metadata.
        search_sql!(concat!(
            "SELECT s.id, w.root, s.title, s.updated_at, matches.seq
             FROM (SELECT d.session_id, max(d.rowid) AS seq
                   FROM ",
            $table,
            " f JOIN search_docs d ON d.rowid = f.rowid
                   JOIN active_branch b ON b.session_id = d.session_id AND b.entry_id = d.entry_id
                   WHERE ",
            $table,
            " MATCH ?1 GROUP BY d.session_id) matches
             JOIN sessions s ON s.id = matches.session_id
             JOIN workspaces w ON w.root_key = s.root_key"
        ))
    };
    ($table:literal, workspace) => {
        search_sql!(concat!(
            "SELECT s.id, w.root, s.title, s.updated_at, max(d.rowid) AS seq
             FROM ",
            $table,
            " f JOIN search_docs d ON d.rowid = f.rowid
             JOIN active_branch b ON b.session_id = d.session_id AND b.entry_id = d.entry_id
             JOIN sessions s ON s.id = d.session_id
             JOIN workspaces w ON w.root_key = s.root_key
             WHERE ",
            $table,
            " MATCH ?1 AND s.root_key = ?2 GROUP BY s.id"
        ))
    };
    ($query:expr) => {
        concat!(
            "WITH RECURSIVE active_branch(session_id, entry_id) AS (
                 SELECT id, active_leaf_id FROM sessions WHERE active_leaf_id IS NOT NULL
                 UNION
                 SELECT e.session_id, e.parent_id
                 FROM entries e
                 JOIN active_branch b ON b.session_id = e.session_id AND e.id = b.entry_id
                 WHERE e.parent_id IS NOT NULL
             ),
             hits AS MATERIALIZED (",
            $query,
            " ORDER BY s.updated_at DESC, s.id LIMIT 50)
             SELECT hits.id, hits.root, hits.title, d.entry_id, d.content,
                    instr(d.content_folded, ?3), hits.updated_at
             FROM hits JOIN search_docs d ON d.rowid = hits.seq
             ORDER BY hits.updated_at DESC, hits.id"
        )
    };
}

const SEARCH_TRIGRAM_ALL_SQL: &str = search_sql!("entries_fts", global);
const SEARCH_TRIGRAM_WS_SQL: &str = search_sql!("entries_fts", workspace);
const SEARCH_CJK_ALL_SQL: &str = search_sql!("entries_cjk_fts", global);
const SEARCH_CJK_WS_SQL: &str = search_sql!("entries_cjk_fts", workspace);
const SEARCH_INSTR_ALL_SQL: &str = "
    WITH RECURSIVE active_branch(session_id, entry_id) AS (
        SELECT id, active_leaf_id FROM sessions WHERE active_leaf_id IS NOT NULL
        UNION
        SELECT e.session_id, e.parent_id
        FROM entries e
        JOIN active_branch b ON b.session_id = e.session_id AND e.id = b.entry_id
        WHERE e.parent_id IS NOT NULL
    )
    SELECT s.id, w.root, s.title, d.entry_id, d.content, instr(d.content_folded, ?3), s.updated_at
    FROM sessions s JOIN workspaces w ON w.root_key = s.root_key
    JOIN search_docs d ON d.rowid = (
        SELECT sd.rowid FROM search_docs sd
        JOIN active_branch b ON b.session_id = sd.session_id AND b.entry_id = sd.entry_id
        WHERE sd.session_id = s.id AND instr(sd.content_folded, ?1) > 0
        ORDER BY sd.rowid DESC LIMIT 1
    )
    ORDER BY s.updated_at DESC, s.id LIMIT 50";
const SEARCH_INSTR_WS_SQL: &str = "
    WITH RECURSIVE active_branch(session_id, entry_id) AS (
        SELECT id, active_leaf_id FROM sessions WHERE active_leaf_id IS NOT NULL
        UNION
        SELECT e.session_id, e.parent_id
        FROM entries e
        JOIN active_branch b ON b.session_id = e.session_id AND e.id = b.entry_id
        WHERE e.parent_id IS NOT NULL
    )
    SELECT s.id, w.root, s.title, d.entry_id, d.content, instr(d.content_folded, ?3), s.updated_at
    FROM sessions s JOIN workspaces w ON w.root_key = s.root_key
    JOIN search_docs d ON d.rowid = (
        SELECT sd.rowid FROM search_docs sd
        JOIN active_branch b ON b.session_id = sd.session_id AND b.entry_id = sd.entry_id
        WHERE sd.session_id = s.id AND instr(sd.content_folded, ?1) > 0
        ORDER BY sd.rowid DESC LIMIT 1
    )
    WHERE s.root_key = ?2
    ORDER BY s.updated_at DESC, s.id LIMIT 50";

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
        let has_ws = root_key.is_some();
        let (sql, pattern) = if third.is_some() && !query.contains('\0') {
            (
                if has_ws {
                    SEARCH_TRIGRAM_WS_SQL
                } else {
                    SEARCH_TRIGRAM_ALL_SQL
                },
                Cow::Owned(format!("\"{}\"", query.replace('"', "\"\""))),
            )
        } else if let (Some(a), Some(b)) = (first, second)
            && third.is_none()
            && !a.is_ascii()
            && !b.is_ascii()
        {
            (
                if has_ws {
                    SEARCH_CJK_WS_SQL
                } else {
                    SEARCH_CJK_ALL_SQL
                },
                Cow::Owned(format!("\"{query}\"")),
            )
        } else {
            (
                if has_ws {
                    SEARCH_INSTR_WS_SQL
                } else {
                    SEARCH_INSTR_ALL_SQL
                },
                Cow::Borrowed(query.as_ref()),
            )
        };
        struct RawSearchRow {
            session_id: String,
            workspace_root: String,
            title: Option<String>,
            entry_id: String,
            content: String,
            folded_pos: usize,
            updated_at: String,
        }
        let raw_rows: Vec<RawSearchRow> = {
            let db = self.lock_read();
            let mut statement = db.prepare_cached(sql)?;
            statement
                .query_map(params![pattern, root_key.as_deref(), query], |row| {
                    Ok(RawSearchRow {
                        session_id: row.get(0)?,
                        workspace_root: row.get(1)?,
                        title: row.get(2)?,
                        entry_id: row.get(3)?,
                        content: row.get(4)?,
                        folded_pos: row.get::<_, u32>(5)? as usize,
                        updated_at: row.get(6)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?
        };
        Ok(raw_rows
            .into_iter()
            .map(|row| SessionSearchHit {
                session_id: row.session_id,
                workspace_root: row.workspace_root,
                title: row.title,
                entry_id: row.entry_id,
                snippet: snippet(&row.content, row.folded_pos),
                updated_at: row.updated_at,
            })
            .collect())
    }
}

fn fold(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return if text.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(text.to_ascii_lowercase())
        } else {
            Cow::Borrowed(text)
        };
    }
    for (byte_idx, ch) in text.char_indices() {
        let mut lower = ch.to_lowercase();
        if lower.next() != Some(ch) || lower.next().is_some() {
            let mut out = String::with_capacity(text.len());
            out.push_str(&text[..byte_idx]);
            out.extend(ch.to_lowercase());
            out.extend(text[byte_idx + ch.len_utf8()..].chars().flat_map(char::to_lowercase));
            return Cow::Owned(out);
        }
    }
    Cow::Borrowed(text)
}

fn extract_non_ascii_bigrams(folded: &str) -> String {
    if folded.is_ascii() {
        return String::new();
    }
    let mut seen: Option<HashSet<(char, char)>> = None;
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for ch in folded.chars() {
        if ch.is_ascii() {
            prev = None;
            continue;
        }
        if let Some(first) = prev
            && seen.get_or_insert_with(HashSet::new).insert((first, ch))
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
    if content.is_ascii() {
        let start = folded_start.saturating_sub(1).min(content.len());
        let from = start.saturating_sub(32);
        let to = from.saturating_add(66).min(content.len());
        return content[from..to].to_owned();
    }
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
    let SessionEntry::Message { message, display, .. } = entry else {
        return Ok(());
    };
    let is_user = match message {
        Message::User { .. } => true,
        Message::Assistant { .. } => false,
        _ => return Ok(()),
    };
    let mut content: Option<Cow<'_, str>> = None;
    for (index, block) in message.content().iter().enumerate() {
        let ContentBlock::Text { text, .. } = block else {
            continue;
        };
        let part = if is_user {
            user_visible_text(display.as_ref(), index, block)
        } else {
            Some(text.as_str())
        };
        let Some(part) = part else {
            continue;
        };
        match &mut content {
            None => content = Some(Cow::Borrowed(part)),
            Some(existing) => {
                let buf = existing.to_mut();
                buf.push('\n');
                buf.push_str(part);
            }
        }
    }
    let Some(content) = content.filter(|text| !text.trim().is_empty()) else {
        return Ok(());
    };
    let folded = fold(&content);
    let bigrams = extract_non_ascii_bigrams(&folded);
    txn.prepare_cached(
        "INSERT INTO search_docs(rowid, entry_id, session_id, content, content_folded, cjk_bigrams)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![seq, entry.id(), session_id, content, folded, bigrams])?;
    Ok(())
}
