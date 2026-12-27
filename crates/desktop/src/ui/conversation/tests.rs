use super::{ConversationUi, QuestionCardEvent, apply_question_event};
use crate::state::AppStore;
use protocol::{
    ModelSelection, PendingQuestion, SessionPhase, SessionReadResult, SessionRuntime, ThreadHistory,
    ThreadSummary, UserQuestion, UserQuestionOption,
};
use rune::TextEdit;

fn seed_session(store: &mut AppStore, pending_question: Option<PendingQuestion>) {
    store.backend.prefs.selected_session_id = Some("s-q".into());
    store.apply_session_read_ok(SessionReadResult {
        revision: 1,
        history: ThreadHistory {
            summary: ThreadSummary {
                thread_id: "s-q".into(),
                cwd: "C:/demo".into(),
                created_at: "2026-12-20T08:00:00Z".into(),
                updated_at: "2026-12-20T08:00:00Z".into(),
                title: Some("Q".into()),
                status: None,
            },
            turns: Vec::new(),
        },
        runtime: SessionRuntime {
            phase: SessionPhase::Idle,
            failure: None,
            selection: ModelSelection {
                provider: "demo".into(),
                model: "m1".into(),
                reasoning: None,
            },
            pending_selection: None,
            context_usage: None,
            model_usage: None,
            pending_question,
            pending_messages: Vec::new(),
            todos: Vec::new(),
        },
        context: None,
        background_tasks: Vec::new(),
        subagents: Vec::new(),
    });
}

#[test]
fn apply_question_event_handles_multistep_custom_prev_next_skip_and_submit() {
    let mut store = AppStore::new(false, 1280.0);
    let item_id = "q-test-1".to_owned();
    seed_session(
        &mut store,
        Some(PendingQuestion {
            item_id: item_id.clone(),
            questions: vec![
                UserQuestion {
                    id: "q1".into(),
                    question: "First?".into(),
                    options: vec![
                        UserQuestionOption { label: "A".into(), description: None },
                        UserQuestionOption { label: "B".into(), description: None },
                    ],
                    multi_select: true,
                },
                UserQuestion {
                    id: "q2".into(),
                    question: "Second?".into(),
                    options: vec![UserQuestionOption { label: "X".into(), description: None }],
                    multi_select: false,
                },
            ],
        }),
    );
    let mut ui = ConversationUi::default();

    assert!(
        apply_question_event(
            &mut store,
            &mut ui,
            QuestionCardEvent::ChooseOption {
                item_id: item_id.clone(),
                question_index: 0,
                label: "A".into(),
                multi_select: true,
                auto_advance: false,
            },
        )
        .is_none()
    );
    assert!(
        apply_question_event(&mut store, &mut ui, QuestionCardEvent::Next { item_id: item_id.clone() },)
            .is_none()
    );

    ui.question_custom_edit = TextEdit::new("custom-val");
    assert!(
        apply_question_event(&mut store, &mut ui, QuestionCardEvent::Prev { item_id: item_id.clone() },)
            .is_none()
    );
    assert_eq!(ui.question_custom_edit.text, "");
    assert!(
        apply_question_event(&mut store, &mut ui, QuestionCardEvent::Next { item_id: item_id.clone() },)
            .is_none()
    );
    assert_eq!(ui.question_custom_edit.text, "custom-val");

    let answers =
        apply_question_event(&mut store, &mut ui, QuestionCardEvent::Submit { item_id: item_id.clone() })
            .expect("submit returns answers");
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0].selected, vec!["A"]);
    assert_eq!(answers[1].text, "custom-val");
    assert!(!answers[1].skipped);

    let skipped =
        apply_question_event(&mut store, &mut ui, QuestionCardEvent::Skip { item_id, question_index: 1 })
            .expect("skip on last submits");
    assert!(skipped[1].skipped);
    assert!(skipped[1].text.is_empty());
}

use super::cards::typing_breathe_frame;

#[test]
fn typing_breathe_frame_matches_keyframes_and_staggers() {
    let (a0, s0) = typing_breathe_frame(0.0, 0.0);
    assert!((a0 - 0.26).abs() < 1e-3);
    assert!((s0 - 0.86).abs() < 1e-3);
    let (ap, sp) = typing_breathe_frame(0.5, 0.0);
    assert!((ap - 0.88).abs() < 1e-3);
    assert!((sp - 1.0).abs() < 1e-3);
    let (a_rest, s_rest) = typing_breathe_frame(1.1, 0.0);
    assert!((a_rest - 0.26).abs() < 1e-3);
    assert!((s_rest - 0.86).abs() < 1e-3);
    let (d0, _) = typing_breathe_frame(0.35, 0.0);
    let (d1, _) = typing_breathe_frame(0.35, 0.18);
    let (d2, _) = typing_breathe_frame(0.35, 0.36);
    assert!((d0 - d1).abs() > 0.05 && (d1 - d2).abs() > 0.05);
}

#[test]
fn thinking_tail_preview_matches_full_whitespace_collapse_tail() {
    use super::thinking::thinking_tail_preview;
    for raw in [
        "",
        "hello   world\n\t你好  世界",
        &format!("{}  tail_中文_marker", "alpha beta\n".repeat(120)),
    ] {
        let trimmed = raw.trim();
        let expected_full = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        let expected: String =
            expected_full.chars().skip(expected_full.chars().count().saturating_sub(400)).collect();
        assert_eq!(thinking_tail_preview(trimmed, 400), expected);
    }

    let mut flow = super::thinking::ThinkingFlow::default();
    let mut tick = |text: &str| {
        flow.follow("step", text, 0.016, 14.0);
        flow.offset("step")
    };
    assert_eq!(tick("分析"), 0.0);
    let first = tick("分析  next");
    let second = tick("分析  next");
    assert!(first > second && second > 0.0);
    assert_eq!(tick("重试"), 0.0);
    let suffix = "流".repeat(36);
    let width = rune::text::measure(&suffix, &[], rune::TextStyle::new(14.0, 400.0), None).0;
    let burst = format!("重试{suffix}");
    assert!(tick(&burst) > width * 0.9);
    for _ in 0..60 {
        tick(&burst);
    }
    assert_eq!(tick(&burst), 0.0);
}

#[test]
fn conversation_tick_tracks_timeline_revision_and_stops_when_settled() {
    let mut store = AppStore::new(false, 1280.0);
    seed_session(&mut store, None);
    let mut ui = ConversationUi::default();

    assert!(ui.tick(&store, 0.016, false));
    assert_eq!(ui.seen_timeline_revision, Some(store.timeline_revision()));
    assert!(ui.tick(&store, 0.016, true));
    assert!(!ui.tick(&store, 0.016, false));
}

#[test]
fn viewed_images_identifies_direct_image_reads_without_output_prefix_guessing() {
    use super::activity::{
        ActivityGroupSegment, is_pure_image_read_group, segment_activity_group, viewed_images_for_row,
    };
    use crate::state::timeline::{ActivityRow, ActivityRowItem};
    use protocol::{HistoryItem, ImageAttachment, ToolResult, ToolStatus};
    use serde_json::json;

    let sample_img = |id: &str| ImageAttachment {
        id: id.into(),
        name: format!("{id}.png"),
        mime_type: "image/png".into(),
        width: 120,
        height: 80,
    };
    let tool_row = |key: &str,
                    name: &str,
                    status: ToolStatus,
                    output: &str,
                    is_error: bool,
                    imgs: Vec<ImageAttachment>| {
        ActivityRow {
            key: key.into(),
            item: ActivityRowItem::History(crate::state::timeline::SharedHistoryItem::owned(
                HistoryItem::Tool {
                    id: key.into(),
                    status,
                    name: name.into(),
                    args: json!({}),
                    result: Some(ToolResult {
                        output: output.into(),
                        background_task_id: None,
                        images: imgs,
                        read_source: None,
                        file_created: None,
                        diff_stats: None,
                        mcp_read_only: false,
                        is_error,
                        duration_ms: None,
                    }),
                    todos: None,
                },
            )),
        }
    };

    let read_changed_prefix =
        tool_row("r1", "read", ToolStatus::Completed, "已读取图片: a.png", false, vec![sample_img("i1")]);
    assert_eq!(viewed_images_for_row(&read_changed_prefix).map(<[_]>::len), Some(1));

    let legacy_view =
        tool_row("r2", "view_image", ToolStatus::Completed, "legacy note", false, vec![sample_img("i2")]);
    assert_eq!(viewed_images_for_row(&legacy_view).map(<[_]>::len), Some(1));

    let code_exec_with_prefix = tool_row(
        "r3",
        "code_exec",
        ToolStatus::Completed,
        "Read image: a.png (120 × 80)\n这里还有一段必须能看到的分析",
        false,
        vec![sample_img("i3")],
    );
    let mcp_with_prefix = tool_row(
        "r4",
        "mcp_call",
        ToolStatus::Completed,
        "Read image: screenshot.png\nMCP detail",
        false,
        vec![sample_img("i4")],
    );
    assert!(viewed_images_for_row(&code_exec_with_prefix).is_none());
    assert!(viewed_images_for_row(&mcp_with_prefix).is_none());

    let read_no_img = tool_row("r5", "read", ToolStatus::Completed, "Read image: text.rs", false, vec![]);
    let read_failed =
        tool_row("r6", "read", ToolStatus::Failed, "Read image: bad.png", true, vec![sample_img("i6")]);
    let read_error_flag =
        tool_row("r7", "read", ToolStatus::Completed, "Read image: err.png", true, vec![sample_img("i7")]);
    let read_running =
        tool_row("r8", "read", ToolStatus::Running, "Read image: slow.png", false, vec![sample_img("i8")]);
    let read_no_result = ActivityRow {
        key: "r8b".into(),
        item: ActivityRowItem::History(crate::state::timeline::SharedHistoryItem::owned(HistoryItem::Tool {
            id: "r8b".into(),
            status: ToolStatus::Completed,
            name: "read".into(),
            args: json!({}),
            result: None,
            todos: None,
        })),
    };
    assert!(viewed_images_for_row(&read_no_img).is_none());
    assert!(viewed_images_for_row(&read_failed).is_none());
    assert!(viewed_images_for_row(&read_error_flag).is_none());
    assert!(viewed_images_for_row(&read_running).is_none());
    assert!(viewed_images_for_row(&read_no_result).is_none());

    let edit_row = tool_row("e1", "edit", ToolStatus::Completed, "ok", false, vec![]);
    let read_third =
        tool_row("r9", "read", ToolStatus::Completed, "Read image: c.png", false, vec![sample_img("i9")]);
    let mixed = [
        edit_row,
        read_changed_prefix,
        legacy_view,
        code_exec_with_prefix,
        read_third,
    ];
    assert!(is_pure_image_read_group(&mixed[1..3]));
    assert!(!is_pure_image_read_group(&mixed[2..4]));

    use ActivityGroupSegment::{Images, Row};
    let segments = segment_activity_group(&mixed);
    let [
        Row(edit),
        Images { run_key: first, images: pair },
        Row(script),
        Images { run_key: second, images: single },
    ] = segments.as_slice()
    else {
        panic!("expected an edit, two merged reads, a script and a separate read");
    };
    assert_eq!(edit.key, "e1");
    assert_eq!(pair.iter().map(|img| img.id.as_str()).collect::<Vec<_>>(), ["i1", "i2"]);
    assert_eq!(script.key, "r3");
    assert!(matches!(single.as_slice(), [img] if img.id == "i9"));
    assert_ne!(first, second);

    let initial = segment_activity_group(&mixed[..2]);
    assert!(matches!(initial.as_slice(), [Row(_), Images { run_key, .. }] if run_key == first));
}

#[test]
fn expanded_running_thinking_skips_ticker_and_sticks_header_with_scrollbar() {
    use super::{ConversationAction, apply_conversation_action, conversation_view};
    use crate::state::timeline::{
        ActivityRow, ActivityRowItem, SharedHistoryItem, TimelineItem, TimelineRow,
    };
    use crate::ui::CachedTheme;
    use crate::ui::annotations::AnnotationsUi;
    use protocol::{HistoryItem, ThreadTurn, TurnStatus};
    use rune::{Env, Runtime};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;
    use std::time::Instant;

    let mut flow = super::thinking::ThinkingFlow::default();
    let step_key = "content:t1:th1".to_owned();
    let make_row = |text: &str| {
        vec![TimelineRow {
            key: format!("activity:{step_key}"),
            stable: false,
            item: TimelineItem::ActivityGroup {
                rows: vec![ActivityRow {
                    key: step_key.clone(),
                    item: ActivityRowItem::History(SharedHistoryItem::owned(HistoryItem::Thinking {
                        id: "th1".into(),
                        status: TurnStatus::Running,
                        text: text.into(),
                    })),
                }],
            },
        }]
    };
    let mut expanded = BTreeSet::from([step_key.clone()]);
    flow.tick(&make_row("initial"), &expanded, 0.016, 13.0);
    flow.tick(&make_row("initial plus delta"), &expanded, 0.016, 13.0);
    assert_eq!(flow.offset(&step_key), 0.0);
    expanded.clear();
    flow.tick(&make_row("initial"), &expanded, 0.016, 13.0);
    flow.tick(&make_row("initial plus delta"), &expanded, 0.016, 13.0);
    assert!(flow.offset(&step_key) > 0.0);

    let mut store = AppStore::new(false, 1280.0);
    let long_thinking = (0..120)
        .map(|i| format!("Line {i}: deep reasoning step details"))
        .collect::<Vec<_>>()
        .join("\n");
    store.backend.prefs.selected_session_id = Some("s-q".into());
    store.apply_session_read_ok(SessionReadResult {
        revision: 1,
        history: ThreadHistory {
            summary: ThreadSummary {
                thread_id: "s-q".into(),
                cwd: "C:/demo".into(),
                created_at: "2026-12-20T08:00:00Z".into(),
                updated_at: "2026-12-20T08:00:00Z".into(),
                title: Some("Think".into()),
                status: None,
            },
            turns: vec![Arc::new(ThreadTurn {
                turn_id: "t1".into(),
                status: TurnStatus::Running,
                started_at: "2026-12-20T08:00:00Z".into(),
                finished_at: None,
                stats: None,
                error: None,
                items: vec![HistoryItem::Thinking {
                    id: "th1".into(),
                    status: TurnStatus::Running,
                    text: long_thinking,
                }],
            })],
        },
        runtime: SessionRuntime {
            phase: SessionPhase::Running,
            failure: None,
            selection: ModelSelection {
                provider: "demo".into(),
                model: "m1".into(),
                reasoning: None,
            },
            pending_selection: None,
            context_usage: None,
            model_usage: None,
            pending_question: None,
            pending_messages: Vec::new(),
            todos: Vec::new(),
        },
        context: None,
        background_tasks: Vec::new(),
        subagents: Vec::new(),
    });

    struct Harness {
        store: AppStore,
        theme: CachedTheme,
        ui: ConversationUi,
        annotations: AnnotationsUi,
        images: BTreeMap<(String, String), rune::Pixels>,
    }
    let tokens = crate::theme::ThemeTokens::with_font_size(false, crate::theme::AccentId::default(), 14.0);
    let kit = crate::theme::build_kit(false, &tokens);
    let syntax_theme = crate::theme::build_syntax_theme(&kit, false);
    let markdown_style = crate::theme::build_markdown_style(&kit, &tokens);
    let mut ui = ConversationUi::default();
    ui.expanded_keys.insert(step_key.clone());
    let state = Harness {
        store,
        theme: CachedTheme {
            tokens,
            kit,
            syntax_theme,
            markdown_style,
        },
        ui,
        annotations: AnnotationsUi::default(),
        images: BTreeMap::new(),
    };
    let mut rt = Runtime::new(
        state,
        |s: &Harness, _| {
            conversation_view(
                &s.store,
                &s.theme,
                true,
                &s.ui,
                &s.annotations,
                &s.images,
                |s: &mut Harness, a: ConversationAction| {
                    apply_conversation_action(&mut s.store, &mut s.ui, &mut s.annotations, a, Instant::now());
                },
                |s: &mut Harness| &mut s.ui.inline_edit,
            )
        },
        (800.0, 420.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    rt.frame(0.1);
    let elems = rt.elements();
    let find = |k: &str| elems.iter().find(|e| e.key.as_deref() == Some(k));
    let toggle_key = format!("thinking-toggle-{step_key}");
    assert!(find("scroll-bar").is_some(), "conversation scrollbar must mount");
    let vp = find("conversation-scroll").expect("conversation scroll viewport");
    let hdr = find(&toggle_key).expect("sticky thinking header");
    assert!(hdr.stuck > 0.0, "scrolling into long expanded thinking must stick its header");
    assert!((hdr.rect[1] - vp.rect[1]).abs() < 2.0, "stuck header must align to viewport top");
}
