use std::path::PathBuf;

use uuid::Uuid;

use super::{COMMAND_MAX_BYTES, COMMAND_MODEL_MAX_BYTES, CaptureState, WEB_MAX_BYTES};

struct TestDir(PathBuf);

impl TestDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create test temp dir");
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn capture_state_short_header_oversized_line_preserves_head_tail_and_spill() {
    let dir = TestDir::new("p17-capture-20k");
    let huge_body = format!("HEAD_20K_{}_TAIL_20K", "中".repeat(9_000));
    let raw = format!("{{\n  \"docid\": \"d1\",\n  \"text\": \"{huge_body}\"\n}}\n");

    let mut cap = CaptureState::new(dir.0.clone());
    cap.ingest(&raw);
    let done = cap.finish_with_model(false);

    assert!(
        done.model_content.len() >= COMMAND_MODEL_MAX_BYTES / 2,
        "20KB oversized line crushed to {} bytes",
        done.model_content.len()
    );
    assert!(done.model_content.contains("HEAD_20K_"));
    assert!(done.model_content.contains("_TAIL_20K"));
    let spill_path = done.model_snapshot.full_output.expect("spill path present");
    assert_eq!(std::fs::read_to_string(spill_path).expect("read spill"), raw);
}

#[test]
fn capture_state_drained_tail_above_96kb_preserves_both_head_and_tail_of_oversized_line() {
    let repeated = super::fold_command_lines("warn\nwarn\nwarn\nend\n");
    let tail = super::truncate_folded_lines(&repeated, true, 2, COMMAND_MODEL_MAX_BYTES);
    assert_eq!((tail.content.as_str(), tail.raw_lines, tail.raw_bytes), ("end", 1, 4));
    let byte_tail = super::truncate_folded_lines(&repeated, true, 3, "... (repeated 3 times)\nend".len());
    assert_eq!(byte_tail.content, "end");
    let full = super::truncate_folded_lines(&repeated, true, 3, COMMAND_MODEL_MAX_BYTES);
    assert_eq!(full.content, "warn\n... (repeated 3 times)\nend");

    let dir = TestDir::new("p17-capture-120k");
    let mut bounded = CaptureState::new(dir.0.clone());
    bounded.ingest(&"line\n".repeat(super::COMMAND_HEAD_LINES + 1));
    assert_eq!(bounded.head.lines().count(), super::COMMAND_HEAD_LINES);
    let huge_body = format!("HEAD_120K_{}_TAIL_120K", "x".repeat(120_000));
    let raw = format!("header1\nheader2\n{huge_body}\nfooter\n");

    let mut cap = CaptureState::new(dir.0.clone());
    for chunk in raw.as_bytes().chunks(4096) {
        cap.ingest(std::str::from_utf8(chunk).expect("valid utf8"));
    }
    let done = cap.finish_with_model(false);

    assert!(
        done.model_content.len() >= COMMAND_MODEL_MAX_BYTES / 2,
        "drained >96KB model_content crushed to {} bytes: {:?}",
        done.model_content.len(),
        &done.model_content[..done.model_content.len().min(300)]
    );
    assert!(done.model_content.contains("HEAD_120K_"), "missing head payload");
    assert!(done.model_content.contains("_TAIL_120K"), "missing tail payload");
    assert!(done.model_content.contains("footer"), "missing footer");

    assert!(
        done.display_content.len() >= COMMAND_MAX_BYTES / 2,
        "drained >96KB display_content crushed to {} bytes",
        done.display_content.len()
    );
    assert!(done.display_content.contains("HEAD_120K_"));
    assert!(done.display_content.contains("_TAIL_120K"));

    let spill_path = done.model_snapshot.full_output.expect("spill path present");
    assert_eq!(std::fs::read_to_string(spill_path).expect("read spill"), raw);
}

#[test]
fn format_head_tail_and_head_bounded_fill_remaining_budget_after_short_header() {
    let dir = TestDir::new("p17-unfolded-60k");
    let huge_body = format!("HEAD_UNFOLDED_{}_TAIL_UNFOLDED", "字".repeat(20_000));
    let raw = format!("header1\nheader2\n{huge_body}\nfooter\n");

    let ht = super::format_head_tail_bounded(&raw, &dir.0);
    assert!(
        ht.content.len() >= COMMAND_MAX_BYTES / 2,
        "format_head_tail_bounded crushed oversized line to {} bytes",
        ht.content.len()
    );
    assert!(ht.content.contains("HEAD_UNFOLDED_"));
    assert!(ht.content.contains("_TAIL_UNFOLDED"));
    assert_eq!(std::fs::read_to_string(ht.spill_path.expect("ht spill")).expect("read ht spill"), raw);

    let hb = super::format_head_bounded_with_spill(&raw, &dir.0);
    assert!(
        hb.display.len() >= WEB_MAX_BYTES / 2,
        "format_head_bounded_with_spill crushed oversized line to {} bytes",
        hb.display.len()
    );
    assert!(hb.display.contains("HEAD_UNFOLDED_"));
    assert!(
        hb.display.contains("lines 1-3 of 4, last line truncated"),
        "unexpected summary label: {}",
        &hb.display[hb.display.len().saturating_sub(240)..]
    );
    assert_eq!(std::fs::read_to_string(hb.spill_path.expect("hb spill")).expect("read hb spill"), raw);
}
