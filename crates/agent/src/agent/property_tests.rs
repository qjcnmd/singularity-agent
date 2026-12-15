use std::collections::HashMap;

use super::dispatch::can_start_tool;
use crate::tools::ToolConcurrency;

fn sample_classes() -> Vec<(&'static str, ToolConcurrency)> {
    vec![
        ("Parallel", ToolConcurrency::Parallel),
        ("PathRead(a)", ToolConcurrency::PathRead("a".into())),
        ("PathRead(b)", ToolConcurrency::PathRead("b".into())),
        ("WorkspaceRead", ToolConcurrency::WorkspaceRead),
        ("PathWrite([a])", ToolConcurrency::PathWrite(vec!["a".into()])),
        ("PathWrite([b])", ToolConcurrency::PathWrite(vec!["b".into()])),
        ("Serial", ToolConcurrency::Serial),
        ("GlobalBarrier", ToolConcurrency::GlobalBarrier),
    ]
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
        }
    }
}
