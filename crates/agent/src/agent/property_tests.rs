use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use proptest::prelude::*;
use serde_json::json;

use super::dispatch::{
    BASH_YIELD_SKIP_MESSAGE, BatchBarrier, DispatchPlan, MAX_PARALLEL_TOOLS, QUESTION_SKIP_MESSAGE,
    can_start_tool, plan_next_tool,
};
use crate::tools::{
    ABORTED_MESSAGE, DispatchedTool, ToolConcurrency, ToolRegistrySnapshot, bash_tool, edit_tool, glob_tool,
    grep_tool, question_tool, read_tool, todo_tool, write_tool,
};

fn sample_classes() -> Vec<(&'static str, ToolConcurrency)> {
    vec![
        ("Parallel", ToolConcurrency::Parallel),
        ("PathRead(a)", ToolConcurrency::PathRead("a".into())),
        ("PathRead(b)", ToolConcurrency::PathRead("b".into())),
        ("WorkspaceRead", ToolConcurrency::WorkspaceRead),
        ("PathWrite(a)", ToolConcurrency::PathWrite("a".into())),
        ("PathWrite(b)", ToolConcurrency::PathWrite("b".into())),
        ("Serial", ToolConcurrency::Serial),
        ("GlobalBarrier", ToolConcurrency::GlobalBarrier),
    ]
}

fn pairwise_compatible(a: &ToolConcurrency, b: &ToolConcurrency) -> bool {
    match (a, b) {
        (ToolConcurrency::GlobalBarrier, _) | (_, ToolConcurrency::GlobalBarrier) => false,
        (ToolConcurrency::Parallel, _) | (_, ToolConcurrency::Parallel) => true,
        (ToolConcurrency::Serial, ToolConcurrency::Serial) => false,
        (ToolConcurrency::Serial, _) | (_, ToolConcurrency::Serial) => true,
        (ToolConcurrency::PathWrite(pa), ToolConcurrency::PathWrite(pb)) => pa != pb,
        (ToolConcurrency::PathWrite(pw), ToolConcurrency::PathRead(pr))
        | (ToolConcurrency::PathRead(pr), ToolConcurrency::PathWrite(pw)) => pw != pr,
        (ToolConcurrency::PathWrite(_), ToolConcurrency::WorkspaceRead)
        | (ToolConcurrency::WorkspaceRead, ToolConcurrency::PathWrite(_)) => false,
        (
            ToolConcurrency::PathRead(_) | ToolConcurrency::WorkspaceRead,
            ToolConcurrency::PathRead(_) | ToolConcurrency::WorkspaceRead,
        ) => true,
    }
}

#[derive(Debug, Clone)]
enum BatchCallKind {
    ReadA,
    ReadB,
    WriteA,
    WriteB,
    Grep,
    Todo,
    BashList,
    BashRun { yields: bool },
    Question,
    PreflightErr,
}

fn call_kind_strategy() -> impl Strategy<Value = BatchCallKind> {
    prop_oneof![
        2 => Just(BatchCallKind::ReadA),
        2 => Just(BatchCallKind::ReadB),
        2 => Just(BatchCallKind::WriteA),
        2 => Just(BatchCallKind::WriteB),
        1 => Just(BatchCallKind::Grep),
        1 => Just(BatchCallKind::Todo),
        1 => Just(BatchCallKind::BashList),
        2 => any::<bool>().prop_map(|yields| BatchCallKind::BashRun { yields }),
        1 => Just(BatchCallKind::Question),
        1 => Just(BatchCallKind::PreflightErr),
    ]
}

fn build_registry() -> ToolRegistrySnapshot {
    let mut reg = ToolRegistrySnapshot::default();
    reg.add_builtin([
        bash_tool(),
        read_tool(),
        edit_tool(),
        write_tool(),
        grep_tool(),
        glob_tool(),
        todo_tool(),
        question_tool(),
    ]);
    reg
}

fn preflight_kind(
    reg: &ToolRegistrySnapshot,
    kind: &BatchCallKind,
) -> Result<DispatchedTool, crate::tools::ToolExecution> {
    match kind {
        BatchCallKind::ReadA => reg.preflight("read", &json!({ "path": "a.txt" })),
        BatchCallKind::ReadB => reg.preflight("read", &json!({ "path": "b.txt" })),
        BatchCallKind::WriteA => reg.preflight("write", &json!({ "path": "a.txt", "content": "x" })),
        BatchCallKind::WriteB => reg.preflight("write", &json!({ "path": "b.txt", "content": "y" })),
        BatchCallKind::Grep => reg.preflight("grep", &json!({ "pattern": "needle" })),
        BatchCallKind::Todo => reg.preflight("todo", &json!({ "todos": [] })),
        BatchCallKind::BashList => reg.preflight("bash", &json!({ "task_action": "list" })),
        BatchCallKind::BashRun { .. } => reg.preflight("bash", &json!({ "command": "echo hi" })),
        BatchCallKind::Question => reg.preflight(
            "ask_user_question",
            &json!({ "questions": [{ "id": "q1", "question": "Proceed?" }] }),
        ),
        BatchCallKind::PreflightErr => reg.preflight("bash", &json!({})),
    }
}

#[tokio::test]
async fn can_start_tool_pairwise_compatibility_is_symmetric() {
    let dummy_id = tokio::spawn(async {}).id();
    let classes = sample_classes();
    for (name_a, class_a) in &classes {
        for (name_b, class_b) in &classes {
            let mut only_a = HashMap::new();
            only_a.insert(dummy_id, ("i".into(), "c".into(), class_a.clone()));
            let mut only_b = HashMap::new();
            only_b.insert(dummy_id, ("i".into(), "c".into(), class_b.clone()));
            let ab = can_start_tool(class_b, &only_a);
            let ba = can_start_tool(class_a, &only_b);
            assert_eq!(ab, ba, "can_start_tool must be symmetric for ({name_a}, {name_b}): {ab} != {ba}");
            assert_eq!(ab, pairwise_compatible(class_a, class_b));
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn dispatch_batch_scheduling_enforces_non_overlap_barriers_and_bijection(
        batch in prop::collection::vec(call_kind_strategy(), 1..=16),
        completion_picks in prop::collection::vec(0usize..32, 1..=32),
        cancel_after_step in prop::option::of(0usize..20),
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("build current-thread runtime");
        let reg = build_registry();
        let cwd = PathBuf::from(".");

        rt.block_on(async {
            let mut pending = batch
                .iter()
                .enumerate()
                .map(|(idx, kind)| (idx, kind.clone(), preflight_kind(&reg, kind)))
                .peekable();
            let mut in_flight: HashMap<tokio::task::Id, (String, String, ToolConcurrency)> = HashMap::new();
            let mut active_meta: Vec<(tokio::task::Id, usize, bool)> = Vec::new();
            let mut emitted: Vec<usize> = Vec::new();
            let mut barrier = BatchBarrier::None;
            let mut step = 0usize;
            let mut pick_idx = 0usize;

            loop {
                let cancelled = cancel_after_step.is_some_and(|at| step >= at);
                while in_flight.len() < MAX_PARALLEL_TOOLS {
                    let Some((_, _, next)) = pending.peek() else { break };
                    let plan = plan_next_tool(next, &cwd, cancelled, barrier);
                    if !can_start_tool(plan.concurrency(), &in_flight) {
                        break;
                    }
                    let (idx, kind, tool) = pending.next().expect("pending exists");
                    let was_ok = tool.is_ok();
                    let raw_conc = tool.as_ref().ok().map(|t| t.concurrency(&cwd));

                    // Assert barrier skip consistency.
                    if cancelled {
                        match &plan {
                            DispatchPlan::Skip(exec) => prop_assert_eq!(exec.content(), ABORTED_MESSAGE),
                            DispatchPlan::Run(_) => prop_assert!(false, "cancelled call must skip"),
                        }
                    } else if barrier == BatchBarrier::QuestionAnswered {
                        match &plan {
                            DispatchPlan::Skip(exec) => prop_assert_eq!(exec.content(), QUESTION_SKIP_MESSAGE),
                            DispatchPlan::Run(_) => prop_assert!(false, "post-question call must skip"),
                        }
                    } else if barrier == BatchBarrier::BashYielded {
                        if was_ok && !raw_conc.as_ref().expect("ok conc").is_read_only() {
                            match &plan {
                                DispatchPlan::Skip(exec) => {
                                    prop_assert_eq!(exec.content(), BASH_YIELD_SKIP_MESSAGE);
                                }
                                DispatchPlan::Run(_) => {
                                    prop_assert!(false, "non-read-only call after bash yield must skip");
                                }
                            }
                        } else {
                            prop_assert!(matches!(plan, DispatchPlan::Run(_)));
                        }
                    } else {
                        prop_assert!(matches!(plan, DispatchPlan::Run(_)));
                    }

                    let (conc, effective) = match plan {
                        DispatchPlan::Run(c) => (c, tool),
                        DispatchPlan::Skip(exec) => (ToolConcurrency::Parallel, Err(exec)),
                    };

                    match effective {
                        Err(_) if in_flight.is_empty() => {
                            emitted.push(idx);
                            step += 1;
                            continue;
                        }
                        Ok(DispatchedTool::Control(_)) => {
                            prop_assert!(in_flight.is_empty(), "control tool must run with empty in_flight");
                            emitted.push(idx);
                            barrier = BatchBarrier::QuestionAnswered;
                            step += 1;
                            continue;
                        }
                        _ => {}
                    }

                    // Verify pairwise non-overlap with every currently active worker before inserting.
                    for &(active_id, _, _) in &active_meta {
                        let (_, _, active_conc) = &in_flight[&active_id];
                        prop_assert!(
                            pairwise_compatible(&conc, active_conc),
                            "overlapping incompatible tools: {conc:?} vs {active_conc:?}"
                        );
                    }
                    let task_id = tokio::spawn(async {}).id();
                    let yields = matches!(kind, BatchCallKind::BashRun { yields: true })
                        && matches!(effective, Ok(DispatchedTool::Worker(_)));
                    in_flight.insert(task_id, (format!("item_{idx}"), format!("call_{idx}"), conc));
                    active_meta.push((task_id, idx, yields));
                    prop_assert!(in_flight.len() <= MAX_PARALLEL_TOOLS);
                    step += 1;
                }

                if active_meta.is_empty() {
                    prop_assert!(pending.peek().is_none(), "scheduler deadlocked with pending calls");
                    break;
                }

                // Complete one in-flight worker in arbitrary order.
                let pick = completion_picks[pick_idx % completion_picks.len()] % active_meta.len();
                pick_idx += 1;
                let (done_id, done_idx, yields) = active_meta.swap_remove(pick);
                in_flight.remove(&done_id);
                emitted.push(done_idx);
                if yields {
                    barrier = BatchBarrier::BashYielded;
                }
                step += 1;
            }

            // 1:1 result emission check.
            prop_assert_eq!(emitted.len(), batch.len(), "result count must match input batch");
            let unique: HashSet<usize> = emitted.iter().copied().collect();
            prop_assert_eq!(unique.len(), batch.len(), "each tool call must emit exactly once");
            Ok(())
        })?;
    }
}
