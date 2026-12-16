use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use app_core::skills::{Skill, SkillCatalog};
use mcp::McpDiscovery;
use model::ModelConfigManager;
use protocol::BuiltinToolName;

use super::dispatch::can_start_tool;
use super::modules::{ModuleInputs, assemble};
use crate::tools::ToolConcurrency;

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

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("singularity-agent-{tag}-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn modules_assemble_exposes_all_non_mcp_builtin_tools_in_canonical_order() {
    let tmp = TempDir::new("modules-contract");
    let models = ModelConfigManager::open(tmp.0.clone());
    models
        .save_web_search("https://search.example.invalid", Some("sk-test"))
        .expect("save web search");
    let web = Arc::new(models.web_search_access().expect("web search access"));

    let make_inputs = |interactive_ui: bool| ModuleInputs {
        cwd: ".",
        instructions: Vec::new(),
        skills: SkillCatalog {
            skills: vec![Skill {
                name: "demo".into(),
                description: "Demo skill".into(),
                path: tmp.0.join("SKILL.md"),
                user_invocable: true,
                disable_model_invocation: false,
            }],
            diagnostics: Vec::new(),
        },
        mcp: McpDiscovery::default(),
        web: Some(Arc::clone(&web)),
        context_window: None,
        interactive_ui,
        disabled: &[],
    };

    let full = assemble(make_inputs(true));
    let full_names: Vec<String> = full.registry.provider_schemas().into_iter().map(|s| s.name).collect();
    let expected_non_mcp: Vec<&str> = BuiltinToolName::ALL
        .iter()
        .copied()
        .filter(|t| !matches!(t, BuiltinToolName::McpSchema | BuiltinToolName::McpCall))
        .map(BuiltinToolName::as_str)
        .collect();
    assert_eq!(full_names, expected_non_mcp);
    assert!(!full.registry.is_enabled(BuiltinToolName::McpSchema));
    assert!(!full.registry.is_enabled(BuiltinToolName::McpCall));

    let headless = assemble(make_inputs(false));
    let headless_names: Vec<String> =
        headless.registry.provider_schemas().into_iter().map(|s| s.name).collect();
    let expected_headless: Vec<&str> = BuiltinToolName::ALL
        .iter()
        .copied()
        .filter(|t| {
            !matches!(
                t,
                BuiltinToolName::Todo
                    | BuiltinToolName::AskUserQuestion
                    | BuiltinToolName::McpSchema
                    | BuiltinToolName::McpCall
            )
        })
        .map(BuiltinToolName::as_str)
        .collect();
    assert_eq!(headless_names, expected_headless);
}
