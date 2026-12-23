use super::{ConversationUi, QuestionCardEvent, apply_question_event};
use crate::state::AppStore;
use protocol::{
    ModelSelection, PendingQuestion, SessionPhase, SessionReadResult, SessionRuntime, ThreadHistory,
    ThreadSummary, UserQuestion, UserQuestionOption,
};
use rune::TextEdit;

fn seed_session(store: &mut AppStore, pending_question: Option<PendingQuestion>) {
    store.prefs.selected_session_id = Some("s-q".into());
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
            context_usage: None,
            model_usage: None,
            pending_question,
            pending_messages: Vec::new(),
        },
        context: None,
        background_tasks: Vec::new(),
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
    use super::activity::thinking_tail_preview;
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
            item: ActivityRowItem::History(Box::new(HistoryItem::Tool {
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
                    is_error,
                    duration_ms: None,
                }),
            })),
        }
    };

    // Direct `read` succeeds with image even if output text prefix changes.
    let read_changed_prefix =
        tool_row("r1", "read", ToolStatus::Completed, "已读取图片: a.png", false, vec![sample_img("i1")]);
    assert_eq!(viewed_images_for_row(&read_changed_prefix).map(<[_]>::len), Some(1));

    // Legacy `view_image` still renders as image step when completed with image.
    let legacy_view =
        tool_row("r2", "view_image", ToolStatus::Completed, "legacy note", false, vec![sample_img("i2")]);
    assert_eq!(viewed_images_for_row(&legacy_view).map(<[_]>::len), Some(1));

    // `code_exec` and `mcp_call` keep tool identity even when output starts with "Read image:".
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

    // Without images, failed, error result, or still running must not be treated as completed image read.
    let read_no_img = tool_row("r5", "read", ToolStatus::Completed, "Read image: text.rs", false, vec![]);
    let read_failed =
        tool_row("r6", "read", ToolStatus::Failed, "Read image: bad.png", true, vec![sample_img("i6")]);
    let read_error_flag =
        tool_row("r7", "read", ToolStatus::Completed, "Read image: err.png", true, vec![sample_img("i7")]);
    let read_running =
        tool_row("r8", "read", ToolStatus::Running, "Read image: slow.png", false, vec![sample_img("i8")]);
    let read_no_result = ActivityRow {
        key: "r8b".into(),
        item: ActivityRowItem::History(Box::new(HistoryItem::Tool {
            id: "r8b".into(),
            status: ToolStatus::Completed,
            name: "read".into(),
            args: json!({}),
            result: None,
        })),
    };
    assert!(viewed_images_for_row(&read_no_img).is_none());
    assert!(viewed_images_for_row(&read_failed).is_none());
    assert!(viewed_images_for_row(&read_error_flag).is_none());
    assert!(viewed_images_for_row(&read_running).is_none());
    assert!(viewed_images_for_row(&read_no_result).is_none());

    // Pure image group vs mixed group with consecutive merging separated by edit.
    assert!(is_pure_image_read_group(&[read_changed_prefix.clone(), legacy_view.clone()]));
    assert!(!is_pure_image_read_group(&[read_changed_prefix.clone(), code_exec_with_prefix.clone()]));

    let edit_row = tool_row("e1", "edit", ToolStatus::Completed, "ok", false, vec![]);
    let read_third =
        tool_row("r9", "read", ToolStatus::Completed, "Read image: c.png", false, vec![sample_img("i9")]);
    let mixed = [
        read_changed_prefix,
        legacy_view,
        edit_row,
        read_third,
        code_exec_with_prefix,
    ];
    let segments = segment_activity_group(&mixed);
    assert_eq!(segments.len(), 4);
    fn image_ids(imgs: &[ImageAttachment]) -> Vec<&str> {
        imgs.iter().map(|img| img.id.as_str()).collect()
    }
    match &segments[0] {
        ActivityGroupSegment::Images { run_key, images } => {
            assert_eq!(run_key, "img-run:r1");
            assert_eq!(image_ids(images), vec!["i1", "i2"]);
        }
        ActivityGroupSegment::Row(_) => panic!("expected merged image run at segment 0"),
    }
    assert!(matches!(&segments[1], ActivityGroupSegment::Row(r) if r.key == "e1"));
    match &segments[2] {
        ActivityGroupSegment::Images { run_key, images } => {
            assert_eq!(run_key, "img-run:r9");
            assert_eq!(image_ids(images), vec!["i9"]);
        }
        ActivityGroupSegment::Row(_) => panic!("expected standalone image run at segment 2"),
    }
    assert!(matches!(&segments[3], ActivityGroupSegment::Row(r) if r.key == "r3"));
}
