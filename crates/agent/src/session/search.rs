use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;

use app_core::workspace_key;
use model::{ContentBlock, Message};
use protocol::SessionSearchHit;
use rusqlite::{Transaction, params};

use super::format::{Result, SessionEntry, user_visible_text};
use super::store::SessionStore;

// Each parent predates its child, so the first match walking back from a leaf is the newest.
macro_rules! search_sql {
    ($source:literal, $predicate:literal, $scope:literal) => {
        concat!(
            "WITH RECURSIVE candidates AS MATERIALIZED (
                 SELECT d.session_id, d.entry_id, d.rowid AS seq
                 FROM search_docs d ",
            $source,
            "
                 WHERE ",
            $predicate,
            $scope,
            "
             ),
             active_branch(session_id, entry_id, seq) AS (
                 SELECT s.id, s.active_leaf_id, c.seq
                 FROM (SELECT DISTINCT session_id FROM candidates) matched
                 JOIN sessions s ON s.id = matched.session_id
                 LEFT JOIN candidates c ON c.entry_id = s.active_leaf_id
                 WHERE s.active_leaf_id IS NOT NULL
                 UNION
                 SELECT e.session_id, e.parent_id, c.seq
                 FROM active_branch b
                 JOIN entries e ON e.id = b.entry_id AND e.session_id = b.session_id
                 LEFT JOIN candidates c ON c.entry_id = e.parent_id
                 WHERE b.seq IS NULL AND e.parent_id IS NOT NULL
             ),
             hits AS MATERIALIZED (
                 SELECT s.id, w.root, s.title, s.updated_at, b.seq
                 FROM active_branch b
                 JOIN sessions s ON s.id = b.session_id
                 JOIN workspaces w ON w.root_key = s.root_key
                 WHERE b.seq IS NOT NULL
                 ORDER BY s.updated_at DESC, s.id LIMIT 50
             )
             SELECT hits.id, hits.root, hits.title, d.entry_id, d.content,
                    instr(d.content_folded, ?3), hits.updated_at
             FROM hits JOIN search_docs d ON d.rowid = hits.seq
             ORDER BY hits.updated_at DESC, hits.id"
        )
    };
    ($all:ident, $ws:ident, $source:literal, $predicate:literal) => {
        const $all: &str = search_sql!($source, $predicate, "");
        const $ws: &str = search_sql!(
            $source,
            $predicate,
            " AND d.session_id IN (SELECT id FROM sessions WHERE root_key = ?2)"
        );
    };
}

search_sql!(
    SEARCH_TRIGRAM_ALL_SQL,
    SEARCH_TRIGRAM_WS_SQL,
    "JOIN entries_fts ON entries_fts.rowid = d.rowid",
    "entries_fts MATCH ?1"
);
search_sql!(
    SEARCH_CJK_ALL_SQL,
    SEARCH_CJK_WS_SQL,
    "JOIN entries_cjk_fts ON entries_cjk_fts.rowid = d.rowid",
    "entries_cjk_fts MATCH ?1"
);
search_sql!(SEARCH_INSTR_ALL_SQL, SEARCH_INSTR_WS_SQL, "", "instr(d.content_folded, ?1) > 0");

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
