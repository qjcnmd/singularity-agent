use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use protocol::{ImageUpload, SkillCatalog, SkillMetadata, SkillReference};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::state::annotations::DraftAnnotation;
use crate::state::workspace::workspace_key;

pub const DRAFT_SAVE_DEBOUNCE: Duration = Duration::from_millis(250);
pub const SKILL_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub text: String,
    pub images: Vec<ImageUpload>,
    pub files: Vec<String>,
    pub annotations: Vec<DraftAnnotation>,
}

impl Draft {
    pub fn has_attachments(&self) -> bool {
        !self.images.is_empty() || !self.files.is_empty() || !self.annotations.is_empty()
    }

    pub fn has_content(&self) -> bool {
        !self.text.trim().is_empty() || self.has_attachments()
    }

    pub fn is_non_empty(&self) -> bool {
        !self.text.is_empty() || self.has_attachments()
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn from_json(value: Value) -> Option<Self> {
        let draft: Self = serde_json::from_value(value).ok()?;
        for img in &draft.images {
            if !is_valid_base64_data_url(&img.data_url) {
                return None;
            }
        }
        draft.is_non_empty().then_some(draft)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftWrite {
    Save {
        session_key: String,
        seq: u64,
        draft_json: Value,
    },
    Remove {
        session_keys: Vec<String>,
    },
}

#[derive(Debug, Default)]
pub struct DraftStore {
    hydrated: bool,
    entries: BTreeMap<String, Draft>,
    persisted_keys: BTreeSet<String>,
    loading_keys: BTreeSet<String>,
    attachment_targets: BTreeSet<Arc<str>>,
    pending_saves: BTreeMap<String, Instant>,
    next_save_seq: u64,
    unconfirmed_saves: BTreeMap<String, u64>,
    empty_fallback: Draft,
}

impl DraftStore {
    pub fn is_hydrated(&self) -> bool {
        self.hydrated
    }

    pub fn hydrate_lazy(&mut self, saved: BTreeMap<String, Value>, persisted_keys: Vec<String>) {
        self.entries.clear();
        self.persisted_keys.clear();
        self.loading_keys.clear();
        self.attachment_targets.clear();
        self.pending_saves.clear();
        self.unconfirmed_saves.clear();
        for key in persisted_keys {
            self.persisted_keys.insert(key);
        }
        for (key, value) in saved {
            self.persisted_keys.remove(&key);
            if let Some(draft) = Draft::from_json(value) {
                self.entries.insert(key, draft);
            }
        }
        self.hydrated = true;
    }

    pub(super) fn is_ready(&self, session_key: &str) -> bool {
        self.hydrated && !self.persisted_keys.contains(session_key)
    }

    pub fn needs_load(&self, session_key: &str) -> bool {
        self.persisted_keys.contains(session_key) && !self.loading_keys.contains(session_key)
    }

    pub fn mark_loading(&mut self, session_key: String) {
        self.loading_keys.insert(session_key);
    }

    pub fn apply_loaded(&mut self, session_key: &str, value: Option<Value>) -> bool {
        if !self.loading_keys.remove(session_key) || !self.persisted_keys.remove(session_key) {
            return false;
        }
        let Some(draft) = value.and_then(Draft::from_json) else {
            return false;
        };
        self.entries.insert(session_key.to_owned(), draft);
        true
    }

    /// A picker and all its file reads share a handle. Removing the draft invalidates
    /// that handle even if a new draft starts under the same session key.
    pub(crate) fn attachment_target(&mut self, key: &str) -> Arc<str> {
        if let Some(target) = self.attachment_targets.get(key) {
            return Arc::clone(target);
        }
        let target = Arc::from(key);
        self.attachment_targets.insert(Arc::clone(&target));
        target
    }

    pub(super) fn accepts_attachment(&self, target: &Arc<str>) -> bool {
        self.attachment_targets.get(target.as_ref()).is_some_and(|key| Arc::ptr_eq(key, target))
    }

    pub fn mark_saved(&mut self, session_key: &str, seq: u64, ok: bool) {
        if ok && self.unconfirmed_saves.get(session_key) == Some(&seq) {
            self.unconfirmed_saves.remove(session_key);
        }
    }

    /// Releases clean, already-persisted inactive drafts from RAM back to `persisted_keys`
    /// so they are reloaded on demand when the user switches back to that session.
    pub fn evict_clean_inactive(&mut self, active_key: Option<&str>) -> usize {
        self.attachment_targets.retain(|key| Arc::strong_count(key) > 1);
        let before = self.entries.len();
        self.entries.retain(|key, _| {
            if active_key == Some(key.as_str())
                || self.attachment_targets.contains(key.as_str())
                || self.pending_saves.contains_key(key)
                || self.unconfirmed_saves.contains_key(key)
            {
                return true;
            }
            self.persisted_keys.insert(key.clone());
            false
        });
        before - self.entries.len()
    }

    pub fn get(&self, session_key: &str) -> &Draft {
        self.entries.get(session_key).unwrap_or(&self.empty_fallback)
    }

    pub fn set(&mut self, session_key: &str, draft: Draft, now: Instant) {
        self.edit(session_key, now, |current| {
            *current = draft;
            true
        });
    }

    pub(super) fn edit(&mut self, session_key: &str, now: Instant, edit: impl FnOnce(&mut Draft) -> bool) {
        let draft = self.entries.entry(session_key.to_owned()).or_default();
        let changed = edit(draft);
        if !draft.is_non_empty() {
            self.entries.remove(session_key);
        }
        if changed {
            self.persisted_keys.remove(session_key);
            self.unconfirmed_saves.remove(session_key);
            self.pending_saves.insert(session_key.to_owned(), now + DRAFT_SAVE_DEBOUNCE);
        }
    }

    pub fn remove(&mut self, session_keys: Vec<String>) -> DraftWrite {
        for key in &session_keys {
            self.pending_saves.remove(key);
            self.entries.remove(key);
            self.persisted_keys.remove(key);
            self.loading_keys.remove(key);
            self.attachment_targets.remove(key.as_str());
            self.unconfirmed_saves.remove(key);
        }
        DraftWrite::Remove { session_keys }
    }

    pub(super) fn next_save(&self) -> Option<Instant> {
        self.pending_saves.values().copied().min()
    }

    pub fn take_due(&mut self, now: Instant) -> Vec<DraftWrite> {
        let due: Vec<_> =
            self.pending_saves.extract_if(.., |_, due| now >= *due).map(|(key, _)| key).collect();
        due.into_iter().map(|key| self.build_write(key)).collect()
    }

    pub fn flush_all(&mut self) -> Vec<DraftWrite> {
        std::mem::take(&mut self.pending_saves)
            .into_keys()
            .map(|key| self.build_write(key))
            .collect()
    }

    fn build_write(&mut self, session_key: String) -> DraftWrite {
        let Some(draft) = self.entries.get(&session_key) else {
            return DraftWrite::Remove { session_keys: vec![session_key] };
        };
        self.next_save_seq += 1;
        self.unconfirmed_saves.insert(session_key.clone(), self.next_save_seq);
        DraftWrite::Save {
            session_key,
            seq: self.next_save_seq,
            draft_json: draft.to_json(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillTextSegment {
    Text {
        text: String,
        start: usize,
        end: usize,
    },
    Skill {
        text: String,
        skill: SkillReference,
        start: usize,
        end: usize,
    },
}

pub fn tokenize_skill_message(text: &str, skills: &[SkillReference]) -> Vec<SkillTextSegment> {
    if text.is_empty() {
        return Vec::new();
    }
    if skills.is_empty() {
        return vec![SkillTextSegment::Text {
            text: text.to_owned(),
            start: 0,
            end: text.len(),
        }];
    }
    let by_name: BTreeMap<&str, &SkillReference> = skills.iter().map(|s| (s.name.as_str(), s)).collect();
    let mut out: Vec<SkillTextSegment> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut line_start = 0usize;

    while line_start < text.len() {
        let rest = text.get(line_start..).unwrap_or("");
        let (line, next_line_start) = match rest.find('\n') {
            Some(rel) => (rest.get(..rel).unwrap_or(""), line_start + rel + 1),
            None => (rest, text.len()),
        };
        let line_end = line_start + line.len();

        if let Some((marker, count)) = fence {
            let trimmed = line.trim_start_matches([' ', '\t']);
            let lead = count_leading_char(trimmed, marker);
            if lead >= count && trimmed.get(lead..).is_some_and(|r| r.trim().is_empty()) {
                fence = None;
            }
            push_text_segment(&mut out, text, line_start, next_line_start);
            line_start = next_line_start;
            continue;
        }

        if let Some(opened) = parse_opening_fence(line) {
            fence = Some(opened);
            push_text_segment(&mut out, text, line_start, next_line_start);
            line_start = next_line_start;
            continue;
        }

        scan_line_with_skills(text, line, line_start, &by_name, &mut out);
        if next_line_start > line_end {
            push_text_segment(&mut out, text, line_end, next_line_start);
        }
        line_start = next_line_start;
    }

    out
}

fn push_text_segment(out: &mut Vec<SkillTextSegment>, full: &str, start: usize, end: usize) {
    if end <= start {
        return;
    }
    if let Some(SkillTextSegment::Text { text, end: prev_end, .. }) = out.last_mut()
        && *prev_end == start
    {
        *prev_end = end;
        text.push_str(full.get(start..end).unwrap_or(""));
        return;
    }
    out.push(SkillTextSegment::Text {
        text: full.get(start..end).unwrap_or("").to_owned(),
        start,
        end,
    });
}

fn is_valid_base64_data_url(url: &str) -> bool {
    let Some((header, b64)) = url.split_once(',') else {
        return false;
    };
    let Some(mime) = header.strip_prefix("data:").and_then(|rest| rest.strip_suffix(";base64")) else {
        return false;
    };
    if mime.trim().is_empty() {
        return false;
    }
    let mut non_ws = 0usize;
    let mut pad = 0usize;
    for b in b64.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            if pad > 2 {
                return false;
            }
            non_ws += 1;
        } else if pad == 0 && (b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_')) {
            non_ws += 1;
        } else {
            return false;
        }
    }
    non_ws > 0 && non_ws.is_multiple_of(4)
}

fn count_leading_char(text: &str, ch: char) -> usize {
    text.chars().take_while(|c| *c == ch).count()
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let marker = trimmed.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let count = count_leading_char(trimmed, marker);
    if count < 3 {
        return None;
    }
    if marker == '`' && trimmed.get(count..).is_some_and(|rest| rest.contains('`')) {
        return None;
    }
    Some((marker, count))
}

fn find_closing_backticks(line: &str, start_byte: usize, ticks: usize) -> Option<usize> {
    let mut pos = start_byte;
    while let Some(slice) = line.get(pos..) {
        let Some(ch) = slice.chars().next() else {
            break;
        };
        if ch != '`' {
            pos += ch.len_utf8();
            continue;
        }
        let run = count_leading_char(slice, '`');
        if run == ticks {
            return Some(pos + run);
        }
        pos += run;
    }
    None
}

fn scan_line_with_skills(
    full: &str,
    line: &str,
    line_start: usize,
    by_name: &BTreeMap<&str, &SkillReference>,
    out: &mut Vec<SkillTextSegment>,
) {
    let mut pos = 0usize;
    let mut seg_start = 0usize;
    while let Some(slice) = line.get(pos..) {
        let Some(ch) = slice.chars().next() else {
            break;
        };
        if ch != '`' {
            pos += ch.len_utf8();
            continue;
        }
        let ticks = count_leading_char(slice, '`');
        if let Some(close_end) = find_closing_backticks(line, pos + ticks, ticks) {
            scan_segment_with_skills(
                full,
                line.get(seg_start..pos).unwrap_or(""),
                line_start + seg_start,
                seg_start > 0,
                true,
                by_name,
                out,
            );
            push_text_segment(out, full, line_start + pos, line_start + close_end);
            pos = close_end;
            seg_start = pos;
        } else {
            pos += ticks;
        }
    }
    scan_segment_with_skills(
        full,
        line.get(seg_start..).unwrap_or(""),
        line_start + seg_start,
        seg_start > 0,
        false,
        by_name,
        out,
    );
}

fn scan_segment_with_skills(
    full: &str,
    segment: &str,
    segment_offset: usize,
    attached_left: bool,
    attached_right: bool,
    by_name: &BTreeMap<&str, &SkillReference>,
    out: &mut Vec<SkillTextSegment>,
) {
    if segment.is_empty() {
        return;
    }
    let mut parts: Vec<(usize, usize, bool)> = Vec::new();
    let mut idx = 0usize;
    while let Some(slice) = segment.get(idx..) {
        let Some(first) = slice.chars().next() else {
            break;
        };
        let is_ws = first.is_whitespace();
        let len = slice
            .char_indices()
            .take_while(|(_, c)| c.is_whitespace() == is_ws)
            .last()
            .map_or(first.len_utf8(), |(offset, c)| offset + c.len_utf8());
        parts.push((idx, idx + len, is_ws));
        idx += len;
    }

    let skip_first = attached_left && parts.first().is_some_and(|p| !p.2);
    let skip_last = attached_right && parts.last().is_some_and(|p| !p.2);
    let last_idx = parts.len().saturating_sub(1);

    for (i, (rel_start, rel_end, is_ws)) in parts.into_iter().enumerate() {
        let start = segment_offset + rel_start;
        let end = segment_offset + rel_end;
        let part = segment.get(rel_start..rel_end).unwrap_or("");
        let attached = (skip_first && i == 0) || (skip_last && i == last_idx);
        if !is_ws
            && !attached
            && let Some(name) = part.strip_prefix('/')
            && !name.contains(['/', '\\'])
            && let Some(skill) = by_name.get(name)
        {
            out.push(SkillTextSegment::Skill {
                text: part.to_owned(),
                skill: (*skill).clone(),
                start,
                end,
            });
            continue;
        }
        push_text_segment(out, full, start, end);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputTriggerKind {
    Skill,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputTrigger {
    pub kind: InputTriggerKind,
    pub start: usize,
    pub end: usize,
    pub query: String,
}

pub fn input_trigger(text: &str, caret_byte: usize) -> Option<InputTrigger> {
    let before = text.get(..caret_byte)?;
    for (byte_idx, ch) in before.char_indices().rev() {
        if ch.is_whitespace() {
            break;
        }
        let kind = match ch {
            '/' => InputTriggerKind::Skill,
            '@' => InputTriggerKind::File,
            _ => continue,
        };
        let prev = before.get(..byte_idx).and_then(|s| s.chars().next_back());
        if prev.is_some_and(|p| !p.is_whitespace()) {
            continue;
        }
        let query = before.get(byte_idx + ch.len_utf8()..).unwrap_or("");
        if kind == InputTriggerKind::Skill && query.contains(['/', '\\']) {
            continue;
        }
        return Some(InputTrigger {
            kind,
            start: byte_idx,
            end: caret_byte,
            query: query.to_owned(),
        });
    }
    None
}

pub fn filter_skill_candidates<'a>(catalog: &'a SkillCatalog, query: &str) -> Vec<&'a SkillMetadata> {
    let q = query.trim().to_ascii_lowercase();
    let mut matches: Vec<(u8, &'a SkillMetadata)> = catalog
        .skills
        .iter()
        .filter(|skill| skill.user_invocable)
        .filter_map(|skill| {
            if q.is_empty() {
                return Some((0, skill));
            }
            let name = skill.name.to_ascii_lowercase();
            let desc = skill.description.to_ascii_lowercase();
            if name.starts_with(&q) {
                Some((0, skill))
            } else if name.contains(&q) {
                Some((1, skill))
            } else if desc.contains(&q) {
                Some((2, skill))
            } else {
                None
            }
        })
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    matches.into_iter().map(|(_, s)| s).collect()
}

pub fn filter_file_candidates<'a>(paths: &'a [String], query: &str) -> Vec<&'a str> {
    let q = query.trim().replace('\\', "/").to_ascii_lowercase();
    let mut matches: Vec<(u8, &'a str)> = paths
        .iter()
        .filter_map(|path| {
            let norm = path.replace('\\', "/").to_ascii_lowercase();
            if q.is_empty() {
                return Some((0, path.as_str()));
            }
            let base = norm.rsplit('/').next().unwrap_or(norm.as_str());
            if base.starts_with(&q) {
                Some((0, path.as_str()))
            } else if base.contains(&q) {
                Some((1, path.as_str()))
            } else if norm.contains(&q) {
                Some((2, path.as_str()))
            } else {
                None
            }
        })
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    matches.into_iter().map(|(_, p)| p).collect()
}

#[derive(Debug, Default)]
pub struct SkillCandidateCache {
    entries: BTreeMap<String, (SkillCatalog, Instant)>,
}

impl SkillCandidateCache {
    pub fn get(&self, workspace_root: &str, now: Instant) -> Option<&SkillCatalog> {
        let key = workspace_key(workspace_root);
        let (catalog, fetched_at) = self.entries.get(&key)?;
        if now.duration_since(*fetched_at) < SKILL_CACHE_TTL {
            Some(catalog)
        } else {
            None
        }
    }

    pub fn insert(&mut self, workspace_root: &str, catalog: SkillCatalog, now: Instant) {
        self.entries.insert(workspace_key(workspace_root), (catalog, now));
    }

    pub fn invalidate(&mut self, workspace_root: Option<&str>) {
        match workspace_root {
            None => self.entries.clear(),
            Some(root) => {
                self.entries.remove(&workspace_key(root));
            }
        }
    }
}

pub fn encode_data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", crate::bridge::encode_base64(bytes))
}

pub fn decode_data_url(data_url: &str) -> Result<(String, Vec<u8>), String> {
    crate::bridge::decode_data_url(data_url).map_err(|_| "草稿图片格式无效。".to_owned())
}
