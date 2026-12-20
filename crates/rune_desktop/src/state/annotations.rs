use protocol::MessageAnnotation;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const ANNOTATION_CONTEXT_RADIUS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftAnnotation {
    pub id: String,
    pub message_id: String,
    pub quote: String,
    pub comment: String,
    pub start_offset: usize,
    pub end_offset: usize,
    pub prefix: String,
    pub suffix: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved: bool,
}

impl DraftAnnotation {
    pub fn new(
        message_id: impl Into<String>,
        quote: impl Into<String>,
        comment: impl Into<String>,
        start_offset: usize,
        end_offset: usize,
        prefix: impl Into<String>,
        suffix: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::now_v7().to_string(),
            message_id: message_id.into(),
            quote: quote.into(),
            comment: comment.into(),
            start_offset,
            end_offset,
            prefix: prefix.into(),
            suffix: suffix.into(),
            resolved: false,
        }
    }

    pub fn to_message_annotation(&self) -> MessageAnnotation {
        MessageAnnotation {
            message_id: self.message_id.clone(),
            quote: self.quote.clone(),
            comment: self.comment.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnnotationJumpTarget {
    Draft { annotation_id: String },
    Sent { message_id: String, quote: String },
}

/// Captures a trimmed character-offset annotation anchor from plain message text.
///
/// Offsets are Unicode scalar (`char`) indices, matching UTF-8 safety for Chinese & emoji text.
pub fn capture_text_annotation(
    message_id: &str,
    full_text: &str,
    raw_start_char: usize,
    raw_end_char: usize,
) -> Option<DraftAnnotation> {
    let total_chars = full_text.chars().count();
    if raw_end_char <= raw_start_char || raw_start_char >= total_chars {
        return None;
    }
    let clamped_end = raw_end_char.min(total_chars);
    let slice = slice_chars(full_text, raw_start_char, clamped_end);
    let leading_ws = slice.chars().take_while(|c| c.is_whitespace()).count();
    let trailing_ws = slice.chars().rev().take_while(|c| c.is_whitespace()).count();
    if leading_ws + trailing_ws >= slice.chars().count() {
        return None;
    }
    let start_offset = raw_start_char + leading_ws;
    let end_offset = clamped_end - trailing_ws;
    let quote = slice_chars(full_text, start_offset, end_offset).to_owned();
    let prefix = slice_chars(full_text, start_offset.saturating_sub(ANNOTATION_CONTEXT_RADIUS), start_offset)
        .to_owned();
    let suffix = slice_chars(
        full_text,
        end_offset,
        end_offset.saturating_add(ANNOTATION_CONTEXT_RADIUS).min(total_chars),
    )
    .to_owned();
    Some(DraftAnnotation::new(message_id, quote, "", start_offset, end_offset, prefix, suffix))
}

/// Resolves an annotation anchor back to `(start_char, end_char)` in `full_text`.
pub fn resolve_annotation_char_range(
    full_text: &str,
    quote: &str,
    start_offset: Option<usize>,
    end_offset: Option<usize>,
    prefix: &str,
    suffix: &str,
) -> Option<(usize, usize)> {
    if quote.is_empty() {
        return None;
    }
    let quote_len = quote.chars().count();
    if let (Some(start), Some(end)) = (start_offset, end_offset)
        && end > start
        && slice_chars(full_text, start, end) == quote
    {
        return Some((start, end));
    }
    if !prefix.is_empty() || !suffix.is_empty() {
        let needle = format!("{prefix}{quote}{suffix}");
        if let Some(byte_pos) = full_text.find(&needle) {
            let prefix_chars = prefix.chars().count();
            let start = byte_to_char_index(full_text, byte_pos) + prefix_chars;
            return Some((start, start + quote_len));
        }
    }
    let target = start_offset.unwrap_or(0);
    let mut best: Option<(usize, usize)> = None;
    let mut best_dist = usize::MAX;
    let mut search_from = 0;
    while let Some(rel) = full_text.get(search_from..).and_then(|s| s.find(quote)) {
        let byte_pos = search_from + rel;
        let char_pos = byte_to_char_index(full_text, byte_pos);
        let dist = char_pos.abs_diff(target);
        if dist < best_dist {
            best_dist = dist;
            best = Some((char_pos, char_pos + quote_len));
        }
        let step = full_text.get(byte_pos..).and_then(|s| s.chars().next()).map_or(1, char::len_utf8);
        search_from = byte_pos + step;
    }
    best
}

pub fn format_annotations(annotations: &[DraftAnnotation]) -> String {
    let mut lines = Vec::new();
    for (idx, item) in annotations.iter().enumerate() {
        let status = if item.resolved { " [已解决]" } else { "" };
        let header = format!("{}. 「{}」{status}", idx + 1, item.quote.trim());
        let comment = item.comment.trim();
        if comment.is_empty() {
            lines.push(header);
        } else {
            lines.push(format!("{header}\n   {comment}"));
        }
    }
    lines.join("\n")
}

pub fn active_message_annotations(annotations: &[DraftAnnotation]) -> Vec<MessageAnnotation> {
    annotations
        .iter()
        .filter(|item| !item.resolved)
        .map(DraftAnnotation::to_message_annotation)
        .collect()
}

fn byte_index_of_char(text: &str, char_idx: usize) -> usize {
    text.char_indices().nth(char_idx).map_or(text.len(), |(byte, _)| byte)
}

fn byte_to_char_index(text: &str, byte_idx: usize) -> usize {
    text.get(..byte_idx).map_or(0, |s| s.chars().count())
}

fn slice_chars(text: &str, start_char: usize, end_char: usize) -> &str {
    let start_byte = byte_index_of_char(text, start_char);
    let end_byte = byte_index_of_char(text, end_char);
    text.get(start_byte..end_byte).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_resolve_and_format_cjk_annotations() {
        let text = "前缀说明：这里是一段需要批注的中文正文。末尾补充。";
        let start = "前缀说明：".chars().count();
        let end = start + "这里是一段需要批注的中文正文".chars().count();
        let captured = capture_text_annotation("m1", text, start, end).expect("captured");
        assert_eq!(captured.quote, "这里是一段需要批注的中文正文");
        assert_eq!(captured.prefix, "前缀说明：");
        assert_eq!(captured.suffix, "。末尾补充。");

        let exact = resolve_annotation_char_range(
            text,
            &captured.quote,
            Some(captured.start_offset),
            Some(captured.end_offset),
            &captured.prefix,
            &captured.suffix,
        );
        assert_eq!(exact, Some((start, end)));

        let shifted_text = format!("新增开头！{text}");
        let relocated = resolve_annotation_char_range(
            &shifted_text,
            &captured.quote,
            Some(captured.start_offset),
            Some(captured.end_offset),
            &captured.prefix,
            &captured.suffix,
        );
        assert_eq!(relocated, Some((start + 5, end + 5)));

        let mut ann = captured;
        ann.comment = "补充性能口径".into();
        assert!(format_annotations(&[ann.clone()]).contains("补充性能口径"));
        assert_eq!(active_message_annotations(&[ann.clone()]).len(), 1);
        ann.resolved = true;
        assert!(format_annotations(&[ann.clone()]).contains("[已解决]"));
        assert!(active_message_annotations(&[ann]).is_empty());
    }
}
