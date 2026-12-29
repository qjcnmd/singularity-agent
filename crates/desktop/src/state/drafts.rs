use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use protocol::{ImageUpload, SkillCatalog, SkillMetadata, SkillReference};

use crate::state::annotations::DraftAnnotation;
use crate::state::workspace::workspace_key;

pub const SKILL_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftImage {
    upload: Arc<ImageUpload>,
    hash: u64,
}

impl From<ImageUpload> for DraftImage {
    fn from(image: ImageUpload) -> Self {
        Self {
            hash: super::content_hash(&image.data_url),
            upload: Arc::new(image),
        }
    }
}

impl DraftImage {
    pub fn hash(&self) -> u64 {
        self.hash
    }

    pub fn upload(&self) -> &Arc<ImageUpload> {
        &self.upload
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub images: Vec<DraftImage>,
    pub files: Vec<String>,
    pub annotations: Vec<DraftAnnotation>,
}

impl Draft {
    pub(crate) fn image_hashes(&self) -> BTreeSet<u64> {
        self.images.iter().map(DraftImage::hash).collect()
    }

    pub fn has_attachments(&self) -> bool {
        !self.images.is_empty() || !self.files.is_empty() || !self.annotations.is_empty()
    }

    pub fn has_content(&self) -> bool {
        !self.text.trim().is_empty() || self.has_attachments()
    }
}

#[derive(Debug, Default)]
pub struct DraftStore {
    entries: BTreeMap<Arc<str>, Draft>,
    empty_fallback: Draft,
}

impl DraftStore {
    // A picker and its file reads keep this exact key alive. Sending or deleting the
    // draft invalidates them even when a new draft reuses the same session ID.
    pub(crate) fn attachment_target(&mut self, key: &str) -> Arc<str> {
        if let Some((target, _)) = self.entries.get_key_value(key) {
            return Arc::clone(target);
        }
        let target = Arc::from(key);
        self.entries.insert(Arc::clone(&target), Draft::default());
        target
    }

    pub(super) fn accepts_attachment(&self, target: &Arc<str>) -> bool {
        self.entries
            .get_key_value(target.as_ref())
            .is_some_and(|(key, _)| Arc::ptr_eq(key, target))
    }

    pub fn get(&self, session_key: &str) -> &Draft {
        self.entries.get(session_key).unwrap_or(&self.empty_fallback)
    }

    pub(super) fn edit(&mut self, session_key: &str, edit: impl FnOnce(&mut Draft)) {
        edit(self.entries.entry(Arc::from(session_key)).or_default());
    }

    pub fn remove(&mut self, session_key: &str) -> Option<Draft> {
        self.entries.remove(session_key)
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
    let plain = |start, end| SkillTextSegment::Text {
        text: text[start..end].to_owned(),
        start,
        end,
    };
    if skills.is_empty() {
        return vec![plain(0, text.len())];
    }
    let by_name: BTreeMap<_, _> = skills.iter().map(|s| (s.name.as_str(), s)).collect();
    let mut out = Vec::new();
    let mut cursor = 0;
    for token in app_core::skills::slash_tokens(text) {
        let Some(&skill) = by_name.get(&token[1..]) else {
            continue;
        };
        let range = text.substr_range(token).expect("slash tokens borrow the message");
        if cursor < range.start {
            out.push(plain(cursor, range.start));
        }
        out.push(SkillTextSegment::Skill {
            text: token.to_owned(),
            skill: skill.clone(),
            start: range.start,
            end: range.end,
        });
        cursor = range.end;
    }
    if cursor < text.len() {
        out.push(plain(cursor, text.len()));
    }
    out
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
            if name.starts_with(&q) {
                Some((0, skill))
            } else if name.contains(&q) {
                Some((1, skill))
            } else if skill.description.to_ascii_lowercase().contains(&q) {
                Some((2, skill))
            } else {
                None
            }
        })
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    matches.into_iter().map(|(_, s)| s).collect()
}

pub(crate) fn filter_file_candidates<'a>(paths: impl Iterator<Item = &'a str>, query: &str) -> Vec<usize> {
    let mut query = query.trim().replace('\\', "/");
    query.make_ascii_lowercase();
    let mut matches: Vec<_> = paths
        .enumerate()
        .filter_map(|(index, path)| {
            if query.is_empty() {
                return Some((0, path, index));
            }
            let mut normalized = path.replace('\\', "/");
            normalized.make_ascii_lowercase();
            if !normalized.contains(&query) {
                return None;
            }
            let base = normalized.rsplit('/').next().unwrap_or(&normalized);
            let rank = if base.starts_with(&query) {
                0
            } else if base.contains(&query) {
                1
            } else {
                2
            };
            Some((rank, path, index))
        })
        .collect();
    matches.sort_unstable();
    matches.into_iter().map(|(_, _, index)| index).collect()
}

#[derive(Debug, Default)]
pub struct SkillCandidateCache {
    entries: BTreeMap<String, (SkillCatalog, Instant)>,
}

impl SkillCandidateCache {
    // Views keep displaying the previous catalog while an expired entry is refreshed.
    pub(crate) fn latest(&self, workspace_root: &str) -> Option<&SkillCatalog> {
        self.entries.get(&workspace_key(workspace_root)).map(|(catalog, _)| catalog)
    }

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
