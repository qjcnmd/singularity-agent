use super::*;
use protocol::ChangedFileStatus;

#[test]
fn path_and_tab_helpers_match_expected_behavior() {
    assert_eq!(workspace_relative_path("./src/lib.rs", "C:\\Repo"), Some("src/lib.rs".into()));
    assert_eq!(workspace_relative_path("../outside.rs", "C:/Repo"), None);
    assert_eq!(display_path("C:/Users/me/proj/a.rs", "C:/other", Some("C:/Users/me")), "~/proj/a.rs");
    assert_eq!(
        classify_markdown_href("https://example.com/a"),
        MarkdownLinkTarget::External("https://example.com/a".into())
    );
    assert_eq!(classify_markdown_href("javascript:alert(1)"), MarkdownLinkTarget::None);
    assert_eq!(classify_markdown_href("main.rs:12:4"), MarkdownLinkTarget::File("main.rs".into()));

    let mut tabs = FileTabState::default();
    assert!(tabs.open_file("src/a.rs", "C:/repo", None, None));
    tabs.open_changed_files("C:/repo", Some("src/a.rs".into()));
    assert_eq!(tabs.tabs.len(), 2);
    assert!(tabs.active_tab().is_some_and(FileTab::is_changes));
    assert!(tabs.close_workspace_changes(if cfg!(windows) { "c:\\repo" } else { "C:/repo" }));
    assert_eq!(tabs.tabs.len(), 1);
    assert!(tabs.active_tab().is_some_and(|t| !t.is_changes()));
}

#[test]
fn changes_cache_respects_clear_seq_and_bounds() {
    let mut cache = WorkspaceChangesCache::default();
    let stale = cache.begin_request();
    let ws_alt = if cfg!(windows) { "c:\\repo" } else { "C:/repo" };
    cache.clear(Some("C:/repo"));
    assert!(!cache.store_changed_files(
        ws_alt,
        "v1",
        stale,
        vec![ChangedFile {
            path: "a.rs".into(),
            added: 1,
            deleted: 0,
            status: ChangedFileStatus::Modified,
        }],
    ));
    let fresh = cache.begin_request();
    assert!(cache.store_changed_files(ws_alt, "v1", fresh, Vec::new()));
    assert!(cache.latest_changed_files("C:/repo").is_some());
}

#[test]
fn store_diff_survives_newer_changed_files_seq_but_respects_clear() {
    let mut cache = WorkspaceChangesCache::default();
    let diff_seq = cache.begin_request();
    let files_seq = cache.begin_request();
    assert!(cache.store_changed_files("C:/repo", "", files_seq, Vec::new()));
    let sample = SessionFileDiffResult {
        path: "readme.md".into(),
        output: "+1 -0\n@@ -1,0 +1,1 @@\n+# hi\n".into(),
    };
    assert!(cache.store_diff("C:/repo", "readme.md", "", diff_seq, sample.clone()));
    assert!(cache.cached_diff("C:/repo", "readme.md", "").is_some());

    let stale_seq = cache.begin_request();
    cache.clear(Some("C:/repo"));
    assert!(!cache.store_diff("C:/repo", "readme.md", "", stale_seq, sample));
}

#[test]
fn open_file_normalizes_and_deduplicates_windows_and_posix_paths() {
    let mut tabs = FileTabState::default();
    assert!(tabs.open_file("src\\ui\\mod.rs", "C:\\Repo\\", None, None));
    assert_eq!(tabs.tabs.len(), 1);
    assert!(tabs.open_file("src/ui/mod.rs", if cfg!(windows) { "c:/repo" } else { "C:/Repo" }, None, None));
    assert_eq!(tabs.tabs.len(), 1);
    match tabs.active_tab() {
        Some(FileTab::File { cwd, path, .. }) => {
            assert_eq!(path, "src/ui/mod.rs");
            assert!(!cwd.contains('\\'));
        }
        other => panic!("expected File tab, got {other:?}"),
    }
}
