use super::*;
use protocol::ChangedFileStatus;

#[test]
fn path_and_tab_helpers_match_expected_behavior() {
    assert_eq!(workspace_relative_path("./src/lib.rs", "C:\\Repo"), Some("src/lib.rs".into()));
    assert_eq!(workspace_relative_path("../outside.rs", "C:/Repo"), None);
    assert_eq!(workspace_relative_path(" ././src/../main.rs ", "C:/Repo"), None);
    assert_eq!(workspace_relative_path("././src/main.rs", "C:/Repo").as_deref(), Some("src/main.rs"));
    assert_eq!(display_path("C:/Users/me/proj/a.rs", "C:/other", Some("C:/Users/me")), "~/proj/a.rs");
    assert_eq!(
        classify_markdown_href("https://example.com/a"),
        MarkdownLinkTarget::External("https://example.com/a".into())
    );
    assert_eq!(classify_markdown_href("javascript:alert(1)"), MarkdownLinkTarget::None);
    assert_eq!(classify_markdown_href("main.rs:12:4"), MarkdownLinkTarget::File("main.rs".into()));
    assert_eq!(
        classify_markdown_href("C:/路径/a.rs:2:10#L3"),
        MarkdownLinkTarget::File("C:/路径/a.rs".into())
    );
    assert_eq!(classify_markdown_href("main.rs:12:4:3"), MarkdownLinkTarget::None);

    let mut tabs = FileTabState::default();
    assert!(tabs.open_file("src/a.rs", "C:/repo", None, None));
    tabs.open_changed_files("C:/repo", Some("src/a.rs".into()));
    assert_eq!(tabs.tabs.len(), 2);
    assert!(tabs.active_tab().is_some_and(FileTab::is_changes));
    tabs.open_subagent("parent", "one".into(), "审查".into());
    tabs.open_subagent("parent", "two".into(), "审查".into());
    tabs.open_subagent("parent", "one".into(), "审查".into());
    assert_eq!(tabs.tabs.len(), 4);
    assert!(matches!(tabs.active_tab(), Some(FileTab::Subagent { agent_id, .. }) if agent_id == "one"));
    tabs.close_subagents();
    assert!(tabs.active_tab().is_some_and(FileTab::is_changes));
    assert!(tabs.close_workspace_changes(if cfg!(windows) { "c:\\repo" } else { "C:/repo" }));
    assert_eq!(tabs.tabs.len(), 1);
    assert!(tabs.active_tab().is_some_and(|t| !t.is_changes()));

    tabs.open_subagent("parent", "one".into(), "审查".into());
    let active = tabs.active_id.clone().unwrap();
    assert!(tabs.open_file("src/b.rs", "C:/repo", None, None));
    tabs.select(&active);
    tabs.close_subagents();
    assert!(matches!(tabs.active_tab(), Some(FileTab::File { path, .. }) if path == "src/b.rs"));
}

#[test]
fn changes_cache_respects_clear_seq_and_bounds() {
    let mut cache = WorkspaceChangesCache::default();
    let stale = cache.request_files("C:/repo", false).unwrap();
    let ws_alt = if cfg!(windows) { "c:\\repo" } else { "C:/repo" };
    cache.clear(Some("C:/repo"));
    let file = ChangedFile {
        path: "a.rs".into(),
        added: 1,
        deleted: 0,
        status: ChangedFileStatus::Modified,
    };
    assert!(!cache.finish_files(ws_alt, stale, Some(vec![file.clone()])));
    let first = cache.request_files(ws_alt, false).unwrap();
    assert_eq!(cache.request_files("C:/repo", false), None);
    let forced = cache.request_files(ws_alt, true).unwrap();
    assert!(!cache.finish_files(ws_alt, first, Some(Vec::new())));
    assert_eq!(cache.request_files(ws_alt, false), None);
    assert!(!cache.finish_files(ws_alt, forced, None));
    let fresh = cache.request_files(ws_alt, false).unwrap();
    assert!(cache.finish_files(ws_alt, fresh, Some(Vec::new())));
    assert_eq!(cache.request_files(ws_alt, false), None);
    assert!(cache.latest_changed_files("C:/repo").is_some());
    assert!(cache.file_candidates("C:/repo", "a").is_empty());
    let refresh = cache.request_files(ws_alt, true).unwrap();
    assert!(cache.finish_files(ws_alt, refresh, Some(vec![file])));
    assert_eq!(cache.file_candidates("C:/repo", "a"), ["a.rs"]);
    assert!(cache.file_candidates("C:/repo", "b").is_empty());
}

#[test]
fn finish_diff_survives_newer_changed_files_seq_but_respects_clear_and_per_path_seq() {
    let mut cache = WorkspaceChangesCache::default();
    let diff_seq = cache.request_diff("C:/repo", "readme.md", DiffRequest::Explicit).unwrap();
    let files_seq = cache.request_files("C:/repo", false).unwrap();
    assert!(cache.finish_files("C:/repo", files_seq, Some(Vec::new())));
    let sample = SessionFileDiffResult {
        path: "readme.md".into(),
        output: "+1 -0\n@@ -1,0 +1,1 @@\n+# hi\n".into(),
    };
    assert!(cache.finish_diff("C:/repo", "readme.md", diff_seq, Ok(sample.clone())));
    assert!(cache.cached_diff("C:/repo", "readme.md").is_some());

    let older_seq = cache.request_diff("C:/repo", "readme.md", DiffRequest::Refresh).unwrap();
    let newer_seq = cache.request_diff("C:/repo", "readme.md", DiffRequest::Refresh).unwrap();
    assert!(!cache.finish_diff("C:/repo", "readme.md", older_seq, Err("late".into())));
    assert!(cache.diff_error("C:/repo", "readme.md").is_none());
    let newer = SessionFileDiffResult {
        path: "readme.md".into(),
        output: "+2 -0\n@@ -1,0 +1,2 @@\n+# newer\n".into(),
    };
    assert!(cache.finish_diff("C:/repo", "readme.md", newer_seq, Ok(newer)));
    assert!(!cache.finish_diff("C:/repo", "readme.md", older_seq, Ok(sample.clone())));
    assert!(cache.cached_diff("C:/repo", "readme.md").unwrap().output.contains("# newer"));

    let failed = cache.request_diff("C:/repo", "readme.md", DiffRequest::Refresh).unwrap();
    assert!(cache.finish_diff("C:/repo", "readme.md", failed, Err("unavailable".into())));
    assert!(cache.cached_diff("C:/repo", "readme.md").is_none());
    assert_eq!(cache.diff_error("C:/repo", "readme.md"), Some("unavailable"));
    assert_eq!(cache.request_diff("C:/repo", "readme.md", DiffRequest::Automatic), None);
    let stale_seq = cache.request_diff("C:/repo", "readme.md", DiffRequest::Explicit).unwrap();
    assert_eq!(cache.request_diff("C:/repo", "readme.md", DiffRequest::Explicit), None);
    assert!(cache.diff_error("C:/repo", "readme.md").is_none());
    cache.clear(Some("C:/repo"));
    assert!(!cache.finish_diff("C:/repo", "readme.md", stale_seq, Ok(sample)));
}

#[test]
fn unicode_case_folding_paths_and_platform_case_sensitivity() {
    // Turkish dotted capital 'İ' (2 bytes) lowercases to "i\u{307}" (3 bytes); must not slice mid-char.
    assert_eq!(workspace_relative_path("C:/İ/src/lib.rs", "C:/İ"), Some("src/lib.rs".into()));
    assert_eq!(display_path("C:/İ/src/lib.rs", "C:/İ", None), "src/lib.rs");
    assert_eq!(display_path("C:/Users/İ/proj/a.rs", "C:/other", Some("C:/Users/İ")), "~/proj/a.rs");
    assert_eq!(display_path("C:/Users/İ", "C:/other", Some("C:/Users/İ")), "~");
    assert_eq!(workspace_relative_path("C:/repo-extra/a.rs", "C:/repo"), None);

    let id_upper = resolve_tab_id("/tmp/README.md", "/tmp", None);
    let id_lower = resolve_tab_id("/tmp/readme.md", "/tmp", None);
    if cfg!(windows) {
        assert_eq!(id_upper, id_lower);
    } else {
        assert_ne!(id_upper, id_lower);
    }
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

#[test]
fn resolve_session_title_handles_named_single_and_multiple_untitled() {
    let mk = |id: &str, created: &str, title: Option<&str>| ThreadSummary {
        thread_id: id.into(),
        cwd: "C:/repo".into(),
        created_at: created.into(),
        updated_at: created.into(),
        title: title.map(str::to_owned),
        status: None,
    };
    let single = [
        mk("s1", "2026-01-01T00:00:00Z", None),
        mk("s2", "2026-01-02T00:00:00Z", Some("  Fix  ")),
    ];
    assert_eq!(resolve_session_title(&single, &single[0]), NEW_TASK_TITLE);
    assert_eq!(resolve_session_title(&single, &single[1]), "Fix");

    let multi = [
        mk("s-b", "2026-01-02T00:00:00Z", Some("   ")),
        mk("s-a", "2026-01-01T00:00:00Z", None),
        mk("s-c", "2026-01-01T00:00:00Z", None),
    ];
    assert_eq!(resolve_session_title(&multi, &multi[1]), format!("{NEW_TASK_TITLE} 1"));
    assert_eq!(resolve_session_title(&multi, &multi[2]), format!("{NEW_TASK_TITLE} 2"));
    assert_eq!(resolve_session_title(&multi, &multi[0]), format!("{NEW_TASK_TITLE} 3"));
}

#[test]
fn diff_cache_enforces_byte_budget_and_trims_cold_workspaces() {
    let mut cache = WorkspaceChangesCache::default();
    let big_payload = "x".repeat(1_500_000);
    for (idx, ws) in [
        ("a.rs", "C:/ws1"),
        ("b.rs", "C:/ws1"),
        ("c.rs", "C:/ws1"),
        ("d.rs", "C:/ws2"),
    ] {
        cache.set_expanded(ws, idx, true);
        let seq = cache.request_diff(ws, idx, DiffRequest::Explicit).unwrap();
        assert!(cache.finish_diff(
            ws,
            idx,
            seq,
            Ok(SessionFileDiffResult {
                path: idx.into(),
                output: big_payload.clone(),
            }),
        ));
    }
    assert!(cache.cached_diff("C:/ws1", "a.rs").is_none());
    assert_eq!(cache.expanded_paths("C:/ws1").unwrap(), &BTreeSet::from(["c.rs".to_owned()]));
    assert!(cache.cached_diff("C:/ws2", "d.rs").is_some());

    let seq_e = cache.request_diff("C:/ws1", "e.rs", DiffRequest::Explicit).unwrap();
    assert!(cache.finish_diff(
        "C:/ws1",
        "e.rs",
        seq_e,
        Ok(SessionFileDiffResult {
            path: "e.rs".into(),
            output: "y".repeat(1_000_000)
        }),
    ));
    cache.trim_cold(Some("C:/ws1"), None, false);
    assert!(cache.cached_diff("C:/ws2", "d.rs").is_none());
    assert!(cache.cached_diff("C:/ws1", "c.rs").is_some(), "expanded diff must survive normal rest");
    assert!(
        cache.cached_diff("C:/ws1", "e.rs").is_none(),
        "unprotected diff evicted over 2 MiB budget"
    );
    assert!(cache.expanded_paths("C:/ws1").unwrap().contains("c.rs"));
    cache.trim_cold(Some("C:/ws1"), None, true);
    assert!(cache.cached_diff("C:/ws1", "c.rs").is_none());
    assert!(cache.expanded_paths("C:/ws1").unwrap().is_empty());

    cache.set_expanded("C:/ws1", r"src\lib.rs", true);
    assert!(cache.is_expanded("C:/ws1", "src/lib.rs"));
    assert!(cache.is_expanded("C:/ws1", r"src\lib.rs"));
}
