use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use app_core::skills::{Skill, SkillCatalog};
use mcp::{McpDiscovery, McpManager, McpServerDiscovery};
use model::ModelConfigManager;
use protocol::{BuiltinToolName, McpServerInput, McpTransportConfig};
use tokio_util::sync::CancellationToken;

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

#[tokio::test]
async fn modules_assemble_exposes_all_builtin_tools_in_canonical_order() {
    let tmp = TempDir::new("modules-contract");
    let models = ModelConfigManager::open(tmp.0.clone());
    models
        .save_web_search("https://search.example.invalid", Some("sk-test"))
        .expect("save web search");
    let web = Arc::new(models.web_search_access().expect("web search access"));

    let mini_mcp = r#"const rl=require('readline').createInterface({input:process.stdin});rl.on('line',l=>{const m=JSON.parse(l);if(m.method==='initialize')process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:m.id,result:{protocolVersion:m.params?.protocolVersion??'2025-03-26',capabilities:{tools:{}},serverInfo:{name:'t',version:'1'}}})+'\n');else if(m.method==='tools/list')process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:m.id,result:{tools:[{name:'ping',description:'ping',inputSchema:{type:'object',properties:{}}}]}})+'\n');});"#;
    let mcp = McpManager::open(tmp.0.clone());
    mcp.save(
        McpServerInput {
            server_id: "demo".into(),
            startup_timeout_sec: 15,
            tool_timeout_sec: 15,
            transport: McpTransportConfig::Stdio {
                command: "node".into(),
                args: vec!["-e".into(), mini_mcp.into()],
                cwd: None,
                env: BTreeMap::new(),
            },
        },
        &tmp.0,
    )
    .await
    .expect("save mcp server");
    let discovery = mcp.discover(&tmp.0, &CancellationToken::new(), &[]).await;
    mcp.shutdown().await;
    assert_eq!(discovery.servers.len(), 1);
    let demo_tools = discovery.servers[0].tools.clone();
    assert!(!demo_tools.is_empty(), "mcp server should expose a tool");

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
        mcp: McpDiscovery {
            servers: vec![McpServerDiscovery {
                id: "demo".into(),
                tools: demo_tools.clone(),
                prompt: None,
                error: None,
            }],
            error: None,
        },
        web: Some(Arc::clone(&web)),
        context_window: None,
        interactive_ui,
        disabled: &[],
    };

    let full = assemble(make_inputs(true));
    let full_names: Vec<String> = full.registry.provider_schemas().into_iter().map(|s| s.name).collect();
    let expected_all: Vec<&str> = BuiltinToolName::ALL.iter().map(|t| t.as_str()).collect();
    assert_eq!(full_names, expected_all);

    let headless = assemble(make_inputs(false));
    let headless_names: Vec<String> =
        headless.registry.provider_schemas().into_iter().map(|s| s.name).collect();
    let expected_headless: Vec<&str> = BuiltinToolName::ALL
        .iter()
        .copied()
        .filter(|t| !matches!(t, BuiltinToolName::Todo | BuiltinToolName::AskUserQuestion))
        .map(BuiltinToolName::as_str)
        .collect();
    assert_eq!(headless_names, expected_headless);
}
