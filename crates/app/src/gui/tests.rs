use std::ffi::OsStr;
use std::path::PathBuf;

use protocol::{SessionPhase, StreamEnvelope, StreamEvent, TurnEvent, TurnEventEnvelope};

use super::attachments::{AttachmentPaths, MAX_ALLOWED_ATTACHMENTS};
use super::bridge::try_coalesce_text_delta;
use super::{is_blocked_open_extension, is_blocked_open_extension_with_pathext};

#[test]
fn attachment_paths_concurrent_allow_preserves_inflight_and_bounds_capacity() {
    let paths = AttachmentPaths::default();
    let first_a = PathBuf::from(r"C:\tmp\a.png");
    let first_b = PathBuf::from(r"C:\tmp\b.png");
    let second_c = PathBuf::from(r"C:\tmp\c.png");

    paths.allow(&[first_a.clone(), first_b.clone()]);
    // A second drag/pick while batch 1 reads are in flight must not clear batch 1.
    paths.allow(std::slice::from_ref(&second_c));

    assert!(paths.take(&first_a), "first batch path a must remain readable");
    assert!(!paths.take(&first_a), "consumed attachment path must not be replayable");
    assert!(paths.take(&first_b), "first batch path b must remain readable");
    assert!(paths.take(&second_c), "second batch path c must be readable");

    // Re-allowing refreshes recency and capacity stays strictly bounded at MAX_ALLOWED_ATTACHMENTS.
    let total = MAX_ALLOWED_ATTACHMENTS + 20;
    let batch: Vec<PathBuf> = (0..total).map(|i| PathBuf::from(format!(r"C:\tmp\img_{i}.png"))).collect();
    paths.allow(&batch);

    for evicted in &batch[..20] {
        assert!(!paths.take(evicted), "oldest entry {} must be evicted past cap", evicted.display());
    }
    for kept in &batch[20..] {
        assert!(paths.take(kept), "recent entry {} must remain allowed", kept.display());
    }
}

#[test]
fn blocked_open_extensions_handles_case_ads_safe_types_and_pathext() {
    let vectors = [
        "exe",
        "lnk",
        "url",
        "scf",
        "chm",
        "jar",
        "iso",
        "vhd",
        "vhdx",
        "appref-ms",
        "settingcontent-ms",
        "library-ms",
        "search-ms",
        "msu",
        "appx",
        "msix",
        "wsc",
        "sct",
        "ps1",
        "ps2",
        "psm1",
        "psd1",
    ];
    for ext in vectors {
        assert!(is_blocked_open_extension(ext), "extension .{ext} must be blocked");
        assert!(
            is_blocked_open_extension(&ext.to_ascii_uppercase()),
            "uppercase extension .{ext} must be blocked"
        );
        assert!(
            is_blocked_open_extension(&format!("{ext}:Zone.Identifier")),
            "ADS-suffixed extension .{ext} must be blocked"
        );
    }

    let custom_pathext = OsStr::new(".PY; .CUSTOM ; ;");
    assert!(is_blocked_open_extension_with_pathext("py", Some(custom_pathext)));
    assert!(is_blocked_open_extension_with_pathext("CUSTOM:Zone.Identifier", Some(custom_pathext)));
    assert!(!is_blocked_open_extension_with_pathext("py", None));

    for safe in ["rs", "ts", "md", "txt", "json", "png"] {
        assert!(!is_blocked_open_extension_with_pathext(safe, Some(custom_pathext)));
    }
}

fn text_delta_frame(
    revision: u64,
    session_id: &str,
    turn_id: Option<&str>,
    phase: SessionPhase,
    item_id: &str,
    thinking: bool,
    delta: &str,
) -> StreamEnvelope {
    StreamEnvelope {
        revision,
        event: StreamEvent::TurnEvent {
            session_id: session_id.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: turn_id.map(str::to_owned),
                phase,
                event: TurnEvent::TextDelta {
                    item_id: item_id.into(),
                    thinking,
                    delta: delta.into(),
                },
            }),
        },
    }
}

#[test]
fn try_coalesce_text_delta_merges_matching_frames_and_respects_boundaries() {
    let mut base = text_delta_frame(5, "s1", Some("t1"), SessionPhase::Running, "m1:text:0", false, "hel");
    let matching = text_delta_frame(8, "s1", Some("t1"), SessionPhase::Running, "m1:text:0", false, "lo");
    assert!(try_coalesce_text_delta(&mut base, matching).is_none());
    assert_eq!(base.revision, 8);
    let StreamEvent::TurnEvent { payload, .. } = &base.event else {
        panic!("expected TurnEvent");
    };
    let TurnEvent::TextDelta { delta, .. } = &payload.event else {
        panic!("expected TextDelta");
    };
    assert_eq!(delta, "hello");

    let non_matching = [
        text_delta_frame(9, "s2", Some("t1"), SessionPhase::Running, "m1:text:0", false, "x"),
        text_delta_frame(9, "s1", Some("t2"), SessionPhase::Running, "m1:text:0", false, "x"),
        text_delta_frame(9, "s1", Some("t1"), SessionPhase::Compacting, "m1:text:0", false, "x"),
        text_delta_frame(9, "s1", Some("t1"), SessionPhase::Running, "m2:text:0", false, "x"),
        text_delta_frame(9, "s1", Some("t1"), SessionPhase::Running, "m1:text:0", true, "x"),
        StreamEnvelope {
            revision: 9,
            event: StreamEvent::TurnEvent {
                session_id: "s1".into(),
                payload: Box::new(TurnEventEnvelope {
                    turn_id: Some("t1".into()),
                    phase: SessionPhase::Running,
                    event: TurnEvent::ToolOutput {
                        item_id: "m1:tool:0".into(),
                        output: "out".into(),
                    },
                }),
            },
        },
    ];
    for candidate in non_matching {
        assert!(try_coalesce_text_delta(&mut base, candidate).is_some());
        assert_eq!(base.revision, 8);
    }
}
