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

    // Multi-select toggles A on then moves next.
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

    // Enter custom text on q2, step back, confirm custom edit syncs, step forward again.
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

    // Final submit returns both answers.
    let answers =
        apply_question_event(&mut store, &mut ui, QuestionCardEvent::Submit { item_id: item_id.clone() })
            .expect("submit returns answers");
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0].selected, vec!["A"]);
    assert_eq!(answers[1].text, "custom-val");
    assert!(!answers[1].skipped);

    // Skipping last question also submits with skipped=true.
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

    // First tick records session + revision and starts fade (with rm=false).
    assert!(ui.tick(&store, 0.016, false));
    assert_eq!(ui.seen_timeline_revision, Some(store.timeline_revision()));
    // Snapping under reduced_motion repaints once to settled opacity, then stays idle (false).
    assert!(ui.tick(&store, 0.016, true));
    assert!(!ui.tick(&store, 0.016, false));
}
