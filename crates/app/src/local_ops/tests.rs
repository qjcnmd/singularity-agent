use std::ffi::OsStr;

use super::{is_blocked_open_extension, is_blocked_open_extension_with_pathext};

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
