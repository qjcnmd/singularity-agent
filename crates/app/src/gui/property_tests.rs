use std::path::PathBuf;

use super::attachments::{AttachmentPaths, MAX_ALLOWED_ATTACHMENTS};
use super::is_blocked_open_extension;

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
fn blocked_open_extensions_covers_windows_shell_execute_vectors() {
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

    for safe in ["rs", "ts", "md", "txt", "json", "png"] {
        assert!(!is_blocked_open_extension(safe), "safe extension .{safe} must remain allowed");
    }
}
