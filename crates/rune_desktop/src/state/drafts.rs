use std::collections::BTreeMap;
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

    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let text = obj.get("text")?.as_str()?.to_owned();
        let images_raw = obj.get("images")?.as_array()?;
        let files_raw = obj.get("files")?.as_array()?;
        let annotations_raw = obj.get("annotations")?.as_array()?;

        let mut images = Vec::with_capacity(images_raw.len());
        for img in images_raw {
            let parsed: ImageUpload = serde_json::from_value(img.clone()).ok()?;
            decode_data_url(&parsed.data_url).ok()?;
            images.push(parsed);
        }
        let mut files = Vec::with_capacity(files_raw.len());
        for f in files_raw {
            files.push(f.as_str()?.to_owned());
        }
        let mut annotations = Vec::with_capacity(annotations_raw.len());
        for ann in annotations_raw {
            annotations.push(serde_json::from_value(ann.clone()).ok()?);
        }
        Some(Self { text, images, files, annotations })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftWrite {
    Save { session_key: String, draft_json: Value },
    Remove { session_keys: Vec<String> },
}

#[derive(Debug, Default)]
pub struct DraftStore {
    hydrated: bool,
    entries: BTreeMap<String, Draft>,
    pending_saves: BTreeMap<String, Instant>,
    empty_fallback: Draft,
}

impl DraftStore {
    pub fn is_hydrated(&self) -> bool {
        self.hydrated
    }

    pub fn hydrate(&mut self, saved: &BTreeMap<String, Value>) {
        self.entries.clear();
        self.pending_saves.clear();
        for (key, value) in saved {
            if let Some(draft) = Draft::from_json(value)
                && draft.is_non_empty()
            {
                self.entries.insert(key.clone(), draft);
            }
        }
        self.hydrated = true;
    }

    pub fn get(&self, session_key: &str) -> &Draft {
        self.entries.get(session_key).unwrap_or(&self.empty_fallback)
    }

    pub fn set(&mut self, session_key: &str, draft: Draft, now: Instant) {
        if draft.is_non_empty() {
            self.entries.insert(session_key.to_owned(), draft);
        } else {
            self.entries.remove(session_key);
        }
        self.pending_saves.insert(session_key.to_owned(), now + DRAFT_SAVE_DEBOUNCE);
    }

    pub fn remove(&mut self, session_keys: Vec<String>) -> DraftWrite {
        for key in &session_keys {
            self.pending_saves.remove(key);
            self.entries.remove(key);
        }
        DraftWrite::Remove { session_keys }
    }

    /// Clears `session_key` if unchanged, or removes only unchanged submitted annotations.
    pub fn clear_if_unchanged(
        &mut self,
        session_key: &str,
        submitted: &Draft,
        now: Instant,
    ) -> Option<DraftWrite> {
        let current = self.entries.get(session_key).cloned();
        if let Some(cur) = current
            && cur != *submitted
        {
            if submitted.annotations.is_empty() {
                return None;
            }
            let submitted_comments: BTreeMap<&str, &str> =
                submitted.annotations.iter().map(|a| (a.id.as_str(), a.comment.as_str())).collect();
            let prev_len = cur.annotations.len();
            let remaining: Vec<DraftAnnotation> = cur
                .annotations
                .into_iter()
                .filter(|a| submitted_comments.get(a.id.as_str()).copied() != Some(a.comment.as_str()))
                .collect();
            if remaining.len() == prev_len {
                return None;
            }
            let next = Draft { annotations: remaining, ..cur };
            if next.is_non_empty() {
                self.set(session_key, next, now);
                return self.flush(session_key);
            }
        }
        Some(self.remove(vec![session_key.to_owned()]))
    }

    pub fn flush(&mut self, session_key: &str) -> Option<DraftWrite> {
        self.pending_saves.remove(session_key)?;
        Some(self.build_write(session_key))
    }

    pub fn take_due(&mut self, now: Instant) -> Vec<DraftWrite> {
        let due_keys: Vec<String> = self
            .pending_saves
            .iter()
            .filter(|(_, due)| now >= **due)
            .map(|(key, _)| key.clone())
            .collect();
        let mut writes = Vec::with_capacity(due_keys.len());
        for key in due_keys {
            self.pending_saves.remove(&key);
            writes.push(self.build_write(&key));
        }
        writes
    }

    pub fn flush_all(&mut self) -> Vec<DraftWrite> {
        let keys: Vec<String> = self.pending_saves.keys().cloned().collect();
        self.pending_saves.clear();
        keys.into_iter().map(|key| self.build_write(&key)).collect()
    }

    pub fn has_pending_save(&self, session_key: &str) -> bool {
        self.pending_saves.contains_key(session_key)
    }

    pub fn next_due(&self) -> Option<Instant> {
        self.pending_saves.values().copied().min()
    }

    fn build_write(&self, session_key: &str) -> DraftWrite {
        match self.entries.get(session_key) {
            Some(draft) => DraftWrite::Save {
                session_key: session_key.to_owned(),
                draft_json: draft.to_json(),
            },
            None => DraftWrite::Remove {
                session_keys: vec![session_key.to_owned()],
            },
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
    if let Some(SkillTextSegment::Text { text, start: prev_start, end: prev_end }) = out.last_mut()
        && *prev_end == start
    {
        *prev_end = end;
        *text = full.get(*prev_start..end).unwrap_or("").to_owned();
        return;
    }
    out.push(SkillTextSegment::Text {
        text: full.get(start..end).unwrap_or("").to_owned(),
        start,
        end,
    });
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
    /// Byte start offset of the trigger marker (`/` or `@`).
    pub start: usize,
    /// Byte end offset (the caret position).
    pub end: usize,
    pub query: String,
}

/// Finds an active `/skill` or `@file` trigger immediately before `caret_byte`.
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

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64_encode(bytes))
}

pub fn decode_data_url(data_url: &str) -> Result<(String, Vec<u8>), String> {
    let rest = data_url.strip_prefix("data:").ok_or_else(|| "草稿图片格式无效。".to_owned())?;
    let (mime, payload) = rest.split_once(";base64,").ok_or_else(|| "草稿图片格式无效。".to_owned())?;
    if mime.is_empty() {
        return Err("草稿图片格式无效。".to_owned());
    }
    let bytes = base64_decode(payload)?;
    Ok((mime.to_owned(), bytes))
}

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(*chunk.first().unwrap_or(&0));
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let raw: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if !raw.len().is_multiple_of(4) {
        return Err("草稿图片格式无效。".to_owned());
    }
    let mut out = Vec::with_capacity((raw.len() / 4) * 3);
    for chunk in raw.as_chunks::<4>().0 {
        let a = base64_value(chunk[0]).ok_or_else(|| "草稿图片格式无效。".to_owned())?;
        let b = base64_value(chunk[1]).ok_or_else(|| "草稿图片格式无效。".to_owned())?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        let c = if c_pad {
            0
        } else {
            base64_value(chunk[2]).ok_or_else(|| "草稿图片格式无效。".to_owned())?
        };
        let d = if d_pad {
            0
        } else {
            base64_value(chunk[3]).ok_or_else(|| "草稿图片格式无效。".to_owned())?
        };
        out.push((a << 2) | (b >> 4));
        if !c_pad {
            out.push((b << 4) | (c >> 2));
        }
        if !d_pad {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}
