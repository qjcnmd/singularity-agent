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
    ($from:expr, $cond:expr) => {
        concat!(
            "WITH hits AS MATERIALIZED (
                SELECT s.id, w.root, s.title, s.updated_at, max(d.rowid) AS seq
                FROM ",
            $from,
            " JOIN sessions s ON s.id = d.session_id
                JOIN workspaces w ON w.root_key = s.root_key
                WHERE ",
            $cond,
            " AND (?2 IS NULL OR w.root_key = ?2)
                GROUP BY s.id ORDER BY s.updated_at DESC, s.id LIMIT 50
             )
             SELECT hits.id, hits.root, hits.title, d.entry_id, d.content,
                    instr(d.content_folded, ?3), hits.updated_at
             FROM hits JOIN search_docs d ON d.rowid = hits.seq
             ORDER BY hits.updated_at DESC, hits.id"
        )
    };
}

const SEARCH_TRIGRAM_SQL: &str =
    search_sql!("entries_fts f JOIN search_docs d ON d.rowid = f.rowid", "entries_fts MATCH ?1");
const SEARCH_CJK_SQL: &str =
    search_sql!("entries_cjk_fts f JOIN search_docs d ON d.rowid = f.rowid", "entries_cjk_fts MATCH ?1");
// Walk sessions in display order. The (session_id, rowid) index lets each
// short query stop at the newest match and the whole search stop at 50.
const SEARCH_INSTR_SQL: &str = "
    SELECT s.id, w.root, s.title, d.entry_id, d.content, instr(d.content_folded, ?3), s.updated_at
    FROM sessions s JOIN workspaces w ON w.root_key = s.root_key
    JOIN search_docs d ON d.rowid = (
        SELECT rowid FROM search_docs
        WHERE session_id = s.id AND instr(content_folded, ?1) > 0
        ORDER BY rowid DESC LIMIT 1
    )
    WHERE ?2 IS NULL OR w.root_key = ?2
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
        let db = self.lock();
        let (sql, pattern) = if third.is_some() && !query.contains('\0') {
            (SEARCH_TRIGRAM_SQL, Cow::Owned(format!("\"{}\"", query.replace('"', "\"\""))))
        } else if let (Some(a), Some(b)) = (first, second)
            && third.is_none()
            && !a.is_ascii()
            && !b.is_ascii()
        {
            (SEARCH_CJK_SQL, Cow::Owned(format!("\"{query}\"")))
        } else {
            (SEARCH_INSTR_SQL, Cow::Borrowed(query.as_ref()))
        };
        let mut statement = db.prepare_cached(sql)?;
        Ok(statement
            .query_map(params![pattern, root_key.as_deref(), query], |row| {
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
}

fn fold(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return if text.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(text.to_ascii_lowercase())
        } else {
            Cow::Borrowed(text)
        };
    }
    if text.chars().all(|ch| {
        let mut lower = ch.to_lowercase();
        lower.next() == Some(ch) && lower.next().is_none()
    }) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.chars().flat_map(char::to_lowercase).collect())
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
        let Some(part) = (if is_user {
            user_visible_text(display.as_ref(), index, text)
        } else {
            Some(text.as_str())
        }) else {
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
