use std::collections::BTreeMap;
use std::path::Path;

use protocol::{
    AppBootstrap, BackgroundTaskState, BackgroundTaskUpdate, ModelSelection, RedactedModelCatalog,
    RedactedWebSearchConfig, SessionPhase, SessionRuntime, StreamEnvelope, StreamEvent, ThreadSummary,
    ToolResult, TurnCompletionStatus, TurnEvent, TurnEventEnvelope, VisibleBackgroundTask,
};
use tokio::sync::mpsc;

use super::app_server::actions::workspace_relative_path;
use super::file_view::resolve_safe_path;
use super::git_diff::parse::format_git_diff;
use super::stream_hub::{LIFECYCLE_RESERVE, StreamHub};

fn dummy_runtime(phase: SessionPhase) -> SessionRuntime {
    SessionRuntime {
        phase,
        selection: ModelSelection {
            provider: "local".into(),
            model: "demo".into(),
            reasoning: None,
        },
        context_usage: None,
        model_usage: None,
        pending_question: None,
        pending_messages: Vec::new(),
        failure: None,
    }
}

fn dummy_summary(id: &str) -> ThreadSummary {
    ThreadSummary {
        thread_id: id.into(),
        cwd: "/repo".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        title: None,
        status: None,
    }
}

fn dummy_bg_update(session_id: &str, state: BackgroundTaskState) -> StreamEvent {
    StreamEvent::BackgroundTaskUpdated {
        session_id: session_id.into(),
        payload: Box::new(BackgroundTaskUpdate {
            phase: SessionPhase::Running,
            task: VisibleBackgroundTask {
                task_id: "bg1".into(),
                command: "echo hi".into(),
                description: "echo".into(),
                output: String::new(),
                state,
            },
        }),
    }
}

#[test]
fn stream_hub_reserves_lifecycle_headroom_for_critical_frames() {
    let (tx, mut rx) = mpsc::channel::<StreamEnvelope>(LIFECYCLE_RESERVE + 4);
    let hub = StreamHub::new(tx.clone());
    hub.set_focused_session(Some("s1".into()), Some(1));

    // Fill down to the exact LIFECYCLE_RESERVE boundary with focused telemetry frames.
    for i in 0..4u64 {
        let rev = hub.emit(StreamEvent::TurnEvent {
            session_id: "s1".into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t1".into()),
                event: TurnEvent::TextDelta {
                    item_id: "m1:text:0".into(),
                    thinking: false,
                    delta: format!("chunk-{i}"),
                },
                phase: SessionPhase::Running,
            }),
        });
        assert_eq!(rev, i + 1);
    }
    assert_eq!(tx.capacity(), LIFECYCLE_RESERVE);

    // Additional telemetry (TextDelta, ToolOutput, running BackgroundTaskUpdated) must drop cleanly
    // without consuming the reserved lifecycle slots or advancing revision.
    let baseline_rev = hub.revision();
    for i in 0..20 {
        let event = match i % 3 {
            0 => StreamEvent::TurnEvent {
                session_id: "s1".into(),
                payload: Box::new(TurnEventEnvelope {
                    turn_id: Some("t1".into()),
                    event: TurnEvent::TextDelta {
                        item_id: "m1:text:0".into(),
                        thinking: false,
                        delta: "drop".into(),
                    },
                    phase: SessionPhase::Running,
                }),
            },
            1 => StreamEvent::TurnEvent {
                session_id: "s1".into(),
                payload: Box::new(TurnEventEnvelope {
                    turn_id: Some("t1".into()),
                    event: TurnEvent::ToolOutput {
                        item_id: "m1:tool:0".into(),
                        output: "noisy stdout".into(),
                    },
                    phase: SessionPhase::Running,
                }),
            },
            _ => dummy_bg_update("s1", BackgroundTaskState::Running),
        };
        assert_eq!(hub.emit(event), baseline_rev, "telemetry frame #{i} must drop inside reserve");
    }
    assert_eq!(tx.capacity(), LIFECYCLE_RESERVE);

    // State-critical lifecycle and fact frames must still be delivered into the reserved headroom.
    let critical = vec![
        StreamEvent::SessionChanged {
            session_id: "s1".into(),
            payload: dummy_runtime(SessionPhase::Running),
        },
        StreamEvent::TurnEvent {
            session_id: "s1".into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t1".into()),
                event: TurnEvent::MessageFinished {
                    message_id: "m1".into(),
                    items: Vec::new(),
                },
                phase: SessionPhase::Running,
            }),
        },
        StreamEvent::TurnEvent {
            session_id: "s1".into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t1".into()),
                event: TurnEvent::ToolFinished {
                    item_id: "m1:tool:0".into(),
                    result: ToolResult {
                        output: "ok".into(),
                        background_task_id: None,
                        images: Vec::new(),
                        read_source: None,
                        file_created: None,
                        diff_stats: None,
                        is_error: false,
                        duration_ms: Some(1),
                    },
                },
                phase: SessionPhase::Running,
            }),
        },
        StreamEvent::TurnEvent {
            session_id: "s1".into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t1".into()),
                event: TurnEvent::TurnCompleted {
                    status: TurnCompletionStatus::Completed,
                    finished_at: "2026-01-01T00:00:01Z".into(),
                    stats: None,
                },
                phase: SessionPhase::Running,
            }),
        },
        StreamEvent::TurnEvent {
            session_id: "s1".into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: None,
                event: TurnEvent::ContextInvalidated,
                phase: SessionPhase::Idle,
            }),
        },
        dummy_bg_update("s1", BackgroundTaskState::Exited { exit_code: 0, duration_ms: 10 }),
        StreamEvent::SessionSettled {
            session_id: "s1".into(),
            payload: dummy_runtime(SessionPhase::Idle),
            summary: dummy_summary("s1"),
        },
        StreamEvent::AppChanged {
            payload: AppBootstrap {
                drafts: None,
                ui_prefs: None,
                user_home: None,
                session_states: BTreeMap::new(),
                revision: baseline_rev,
                workspaces: Vec::new(),
                sessions_by_workspace: BTreeMap::new(),
                model_catalog: RedactedModelCatalog {
                    error: None,
                    default_selection: None,
                    providers: Vec::new(),
                    web_search: RedactedWebSearchConfig {
                        base_url: String::new(),
                        credential_configured: false,
                    },
                },
            },
        },
    ];
    let expected_count = 4 + critical.len();
    for (idx, event) in critical.into_iter().enumerate() {
        let rev = hub.emit(event);
        assert_eq!(rev, baseline_rev + idx as u64 + 1, "critical frame #{idx} must not be dropped");
    }

    let mut received = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        received.push(frame);
    }
    assert_eq!(received.len(), expected_count);
}

#[test]
fn format_git_diff_handles_multi_section_typechange_and_trailing_empty_section() {
    let typechange = concat!(
        "diff --git a/link.txt b/link.txt\n",
        "deleted file mode 100644\n",
        "index 257cc56..0000000\n",
        "--- a/link.txt\n",
        "+++ /dev/null\n",
        "@@ -1 +0,0 @@\n",
        "-old content\n",
        "diff --git a/link.txt b/link.txt\n",
        "new file mode 120000\n",
        "index 0000000..c57eff5\n",
        "--- /dev/null\n",
        "+++ b/link.txt\n",
        "@@ -0,0 +1 @@\n",
        "+target.txt\n",
        "\\ No newline at end of file\n",
    );
    let formatted = format_git_diff(typechange, false);
    assert_eq!(
        formatted,
        concat!(
            "+1 -1\n",
            "@@ -1 +0,0 @@\n",
            "-old content\n",
            "@@ -0,0 +1 @@\n",
            "+target.txt\n",
            "\\ No newline at end of file\n",
        )
    );

    // A trailing section without hunks (e.g. empty file creation after deletion) must not erase prior hunks.
    let trailing_empty = concat!(
        "diff --git a/f.txt b/f.txt\n",
        "deleted file mode 120000\n",
        "--- a/f.txt\n",
        "+++ /dev/null\n",
        "@@ -1 +0,0 @@\n",
        "-old-target\n",
        "diff --git a/f.txt b/f.txt\n",
        "new file mode 100644\n",
        "index 0000000..e69de29\n",
    );
    assert_eq!(format_git_diff(trailing_empty, false), "+0 -1\n@@ -1 +0,0 @@\n-old-target\n");
}

#[test]
fn stream_hub_focus_seq_ordering_and_reset_focus() {
    let (tx, mut rx) = mpsc::channel::<StreamEnvelope>(LIFECYCLE_RESERVE + 8);
    let hub = StreamHub::new(tx);
    let emit_delta = |sid: &str| {
        hub.emit(StreamEvent::TurnEvent {
            session_id: sid.into(),
            payload: Box::new(TurnEventEnvelope {
                turn_id: Some("t1".into()),
                phase: SessionPhase::Running,
                event: TurnEvent::TextDelta {
                    item_id: "m1:text:0".into(),
                    thinking: false,
                    delta: "x".into(),
                },
            }),
        })
    };

    // Unfocused: telemetry dropped.
    assert_eq!(emit_delta("s1"), 0);

    // Focus s1 at seq 5; stale seq 4 must be ignored.
    hub.set_focused_session(Some("s1".into()), Some(5));
    assert_eq!(emit_delta("s1"), 1);
    hub.set_focused_session(Some("s2".into()), Some(4));
    assert_eq!(emit_delta("s2"), 1);
    assert_eq!(emit_delta("s1"), 2);

    // Equal or higher seq updates focus.
    hub.set_focused_session(Some("s2".into()), Some(5));
    assert_eq!(emit_delta("s2"), 3);
    assert_eq!(emit_delta("s1"), 3);

    // Reset clears focus and sequence floor so seq 1 is accepted again.
    hub.reset_focus();
    assert_eq!(emit_delta("s2"), 3);
    hub.set_focused_session(Some("s1".into()), Some(1));
    assert_eq!(emit_delta("s1"), 4);

    let mut count = 0;
    while rx.try_recv().is_ok() {
        count += 1;
    }
    assert_eq!(count, 4);
}

#[test]
fn workspace_relative_path_rejects_escapes_and_normalizes_valid_paths() {
    let root = if cfg!(windows) {
        Path::new(r"C:\Work\Repo")
    } else {
        Path::new("/work/repo")
    };

    assert_eq!(workspace_relative_path(root, "src/lib.rs").expect("rel"), "src/lib.rs");
    assert_eq!(workspace_relative_path(root, "./a/./b.txt").expect("dot"), "a/b.txt");
    assert!(workspace_relative_path(root, "").is_err());
    assert!(workspace_relative_path(root, ".").is_err());
    assert!(workspace_relative_path(root, "../outside.txt").is_err());
    assert!(workspace_relative_path(root, "src/../../outside.txt").is_err());

    #[cfg(windows)]
    {
        assert_eq!(
            workspace_relative_path(root, r"c:\work\repo\src\main.rs").expect("case-insensitive prefix"),
            "src/main.rs"
        );
        assert!(workspace_relative_path(root, r"C:\Work\Other\file.rs").is_err());
        assert!(workspace_relative_path(root, r"D:\Work\Repo\file.rs").is_err());
    }
    #[cfg(not(windows))]
    {
        assert_eq!(
            workspace_relative_path(root, "/work/repo/src/main.rs").expect("abs inside"),
            "src/main.rs"
        );
        assert!(workspace_relative_path(root, "/work/other/file.rs").is_err());
    }
}

#[test]
fn resolve_safe_path_blocks_unsafe_windows_prefixes_and_resolves_valid_paths() {
    #[cfg(windows)]
    {
        for unsafe_path in [
            r"\\server\share\file.txt",
            "//server/share/file.txt",
            r"\\.\PhysicalDrive0",
            r"\\?\PIPE\demo",
            r"\??\C:\Windows\win.ini",
            "/??/C:/Windows/win.ini",
        ] {
            assert!(
                super::file_view::reject_unsafe_windows_path(Path::new(unsafe_path)).is_err(),
                "must reject {unsafe_path}"
            );
            assert!(
                resolve_safe_path(r"C:\repo", unsafe_path).is_err(),
                "resolve_safe_path must reject {unsafe_path}"
            );
        }
        assert!(resolve_safe_path(r"\\server\share", "file.txt").is_err());
        let resolved = resolve_safe_path(r"C:\repo", "src/lib.rs").expect("valid relative");
        assert_eq!(resolved, Path::new(r"C:\repo").join("src/lib.rs"));
        let abs = resolve_safe_path(r"C:\repo", r"C:\other\a.txt").expect("valid absolute disk");
        assert_eq!(abs, Path::new(r"C:\other\a.txt"));
    }
    #[cfg(not(windows))]
    {
        assert_eq!(resolve_safe_path("/repo", "src/lib.rs").expect("rel"), Path::new("/repo/src/lib.rs"));
        assert_eq!(resolve_safe_path("/repo", "/other/a.txt").expect("abs"), Path::new("/other/a.txt"));
    }
}
