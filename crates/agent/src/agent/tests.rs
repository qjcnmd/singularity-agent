use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use app_core::skills::{Skill, SkillCatalog};
use mcp::{McpDiscovery, McpManager};
use model::{ModelClient, ModelConfigManager};
use protocol::{
    BuiltinToolName, ModelConfigurationInput, ModelSelection, ProviderApiProtocol, ProviderConfigurationInput,
};
use tokio_util::sync::CancellationToken;

use super::dispatch::{can_start_tool, select_next_ready_index};
use super::modules::{ModuleInputs, SubagentInput, assemble};
use super::{
    AgentConfig, AgentError, AgentEvent, PrefixCache, RequestContext, SessionHandles, SteeringInboxHandle,
};
use crate::session::{SessionStore, SessionWriter};
use crate::tools::{BashTasks, FileReadTracker, ToolConcurrency};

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

#[test]
fn out_of_order_scheduler_avoids_hol_blocking_while_preserving_causality() {
    let write_a = ToolConcurrency::PathWrite("a".into());
    let write_b = ToolConcurrency::PathWrite("b".into());
    let read_a = ToolConcurrency::PathRead("a".into());
    let read_b = ToolConcurrency::PathRead("b".into());
    let ws_read = ToolConcurrency::WorkspaceRead;
    let barrier = ToolConcurrency::GlobalBarrier;
    let parallel = ToolConcurrency::Parallel;

    assert_eq!(select_next_ready_index([&read_a, &read_b], &[&write_a]), Some(1));
    assert_eq!(select_next_ready_index([&write_a, &read_a], &[&read_a]), None);
    assert_eq!(select_next_ready_index([&write_a, &write_b], &[&read_a]), Some(1));
    assert_eq!(select_next_ready_index([&ws_read, &read_b], &[&write_a]), Some(1));
    assert_eq!(select_next_ready_index([&ws_read, &write_b], &[&write_a]), None);
    assert_eq!(select_next_ready_index([&barrier, &parallel], &[&read_a]), None);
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
        subagent: SubagentInput::None,
    };

    let full = assemble(make_inputs(true));
    let full_names: Vec<String> = full.registry.provider_schemas().into_iter().map(|s| s.name).collect();
    let expected_non_mcp: Vec<&str> = BuiltinToolName::ALL
        .iter()
        .copied()
        .filter(|t| {
            !matches!(
                t,
                BuiltinToolName::McpSchema
                    | BuiltinToolName::McpCall
                    | BuiltinToolName::Subagent
                    | BuiltinToolName::SendMessage
                    | BuiltinToolName::WaitAgent
                    | BuiltinToolName::StopAgent
            )
        })
        .map(BuiltinToolName::as_str)
        .collect();
    assert_eq!(full_names, expected_non_mcp);
    assert!(!full.registry.is_enabled(BuiltinToolName::McpSchema));
    assert!(!full.registry.is_enabled(BuiltinToolName::McpCall));
    assert!(
        !full
            .modules
            .iter()
            .any(|m| matches!(m.id.as_str(), "global-instructions" | "project-instructions")),
        "missing instruction files must not emit placeholder modules"
    );
    assert!(full.modules.iter().any(|m| m.id == "skills"));

    let empty_skills = assemble(ModuleInputs {
        cwd: ".",
        instructions: Vec::new(),
        skills: SkillCatalog::default(),
        mcp: McpDiscovery::default(),
        web: None,
        context_window: None,
        interactive_ui: true,
        disabled: &[],
        subagent: SubagentInput::None,
    });
    assert!(
        !empty_skills.modules.iter().any(|m| m.id == "skills"),
        "empty skills catalog must not emit placeholder skills module"
    );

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
                    | BuiltinToolName::Subagent
                    | BuiltinToolName::SendMessage
                    | BuiltinToolName::WaitAgent
                    | BuiltinToolName::StopAgent
            )
        })
        .map(BuiltinToolName::as_str)
        .collect();
    assert_eq!(headless_names, expected_headless);
}

#[tokio::test]
async fn subagent_defaults_are_visible_but_locked_overrides_do_not_reach_execution() {
    use super::subagent_config::{Delegation, settings};
    use protocol::{SubagentField, SubagentSettings};
    use serde_json::json;

    let tmp = TempDir::new("delegation-options");
    let (context, _, _) = make_request_context(&tmp);
    let home = &context.config.instruction_home;
    let models = &context.handles.models;
    let parent = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    let servers = vec!["selected".into(), "other".into()];
    let defaults = SubagentSettings {
        skills: Some(false),
        mcp: Some(["selected".to_owned()].into()),
        locked: [SubagentField::Model, SubagentField::Mcp, SubagentField::Skills].into(),
        ..SubagentSettings::default()
    };
    settings(home, models, servers.clone(), Some(defaults)).expect("save settings");
    let policy =
        Delegation::load(home, &parent, &["write".into()], models, servers, true).expect("load settings");
    let schema = policy.schema();
    assert!(schema.description.contains("local/demo") && schema.description.contains("selected"));
    assert!(!schema.description.contains("other"));
    for key in ["model", "mcp", "skills"] {
        assert!(schema.parameters_schema["properties"]["overrides"]["properties"].get(key).is_none());
    }
    assert!(policy.resolve(&json!({"prompt":"task","overrides":{"skills":true}})).is_err());
    assert!(policy.resolve(&json!({"prompt":"task","agent_id":"a","overrides":{"tools":[]}})).is_err());
    assert!(policy.resolve(&json!({"prompt":"task","tools":["read"]})).is_err());
    let default = policy.resolve(&json!({"prompt":"task"})).expect("use defaults");
    assert!(!default.fork_context);
    assert_eq!(default.selection, parent);
    assert!(
        policy
            .resolve(&json!({"prompt":"task","overrides":{"reasoning_effort":"unsupported"}}))
            .is_err()
    );
    let run = policy
        .resolve(&json!({"prompt":"task","overrides":{"fork_context":true}}))
        .expect("allowed override");
    assert_eq!(run.selection, parent);
    assert!(run.fork_context);
    assert_eq!(run.allowed_mcp, Some(vec!["selected".to_owned()]));
    let no_tools = policy
        .resolve(&json!({"prompt":"task","overrides":{"tools":[]}}))
        .expect("disable optional tools");
    assert!(no_tools.disabled_modules.iter().any(|id| id == "web"));
    for id in ["write", "skills", "mcp:other"] {
        assert!(run.disabled_modules.iter().any(|item| item == id));
    }
    assert!(!run.disabled_modules.iter().any(|item| item == "mcp:selected"));

    let mut registry = crate::tools::ToolRegistrySnapshot::default();
    registry.collaboration = super::collaboration::Capabilities::Root(None);
    let tools = registry.provider_schemas();
    assert!(!tools.iter().any(|tool| tool.name == "subagent"));
    for name in ["send_message", "wait_agent", "stop_agent"] {
        assert!(tools.iter().any(|tool| tool.name == name));
    }
}

fn make_request_context(tmp: &TempDir) -> (RequestContext, Arc<PrefixCache>, PathBuf) {
    let home = tmp.0.join("home");
    let cwd = tmp.0.join("workspace");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&cwd).expect("create workspace");

    let models = Arc::new(ModelConfigManager::open(home.clone()));
    models
        .save_provider(
            ProviderConfigurationInput {
                api_protocol: ProviderApiProtocol::Responses,
                provider_id: "local".into(),
                display_name: None,
                base_url: "http://127.0.0.1:9".into(),
                models: vec![ModelConfigurationInput {
                    model_id: "demo".into(),
                    max_context_tokens: Some(32_000),
                    max_output_tokens: Some(4_000),
                    reasoning_variants: None,
                    icon: None,
                }],
            },
            Some("sk-test"),
        )
        .expect("save provider");
    let selection = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    let provider = ModelClient::new(&models, &selection).expect("build model client");
    let store = SessionStore::open(&home).expect("open session store");
    let session = store.create(&cwd, uuid::Uuid::now_v7(), selection, Vec::new()).expect("create session");
    let writer = SessionWriter::new(session);
    let prefix_cache = Arc::new(PrefixCache::default());
    let handles = SessionHandles {
        collaboration: Default::default(),
        bash_tasks: BashTasks::new(writer.clone(), Arc::new(|_| {}), Arc::new(|_| {})),
        session: writer,
        models,
        mcp: Arc::new(McpManager::open(home.clone())),
        prefix_cache: Arc::clone(&prefix_cache),
        file_reads: Arc::new(FileReadTracker::default()),
        steering_inbox: SteeringInboxHandle::default(),
    };
    let config = AgentConfig {
        instruction_home: home,
        disabled_modules: Vec::new(),
        interactive_ui: true,
    };
    (RequestContext::new(provider, config, handles), prefix_cache, cwd)
}

#[tokio::test]
async fn ensure_prefix_reloads_when_invalidated_mid_load_and_only_emits_fresh_context() {
    let tmp = TempDir::new("prefix-race");
    let (mut ctx, prefix_cache, cwd) = make_request_context(&tmp);
    let agents_md = cwd.join("AGENTS.md");
    std::fs::write(&agents_md, "STALE_RULE_V1").expect("write stale AGENTS.md");
    ctx.preload_instructions().expect("preload v1 instructions");

    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    let mut load_count = 0usize;
    let loaded = ctx
        .ensure_prefix_loop(&mut |event| events.push(event), &cancel, |generation| {
            load_count += 1;
            if load_count == 1 {
                assert_eq!(generation, 0);
                std::fs::write(&agents_md, "FRESH_RULE_V2").expect("write fresh AGENTS.md");
                prefix_cache.invalidate();
            }
        })
        .await
        .expect("ensure_prefix reloads fresh prefix");

    assert_eq!(load_count, 2, "must reload once after mid-load invalidation");
    let joined_prefix = loaded
        .definitions
        .messages
        .iter()
        .map(model::Message::content_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined_prefix.contains("FRESH_RULE_V2"), "returned prefix must contain updated AGENTS.md");
    assert!(
        !joined_prefix.contains("STALE_RULE_V1"),
        "returned prefix must not contain stale AGENTS.md"
    );

    let loaded_generations: Vec<u64> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ContextLoaded { generation, .. } => Some(*generation),
            _ => None,
        })
        .collect();
    assert_eq!(loaded_generations, vec![1], "only the fresh generation ContextLoaded may be emitted");

    let cached = ctx
        .ensure_prefix(&mut |event| events.push(event), &cancel)
        .await
        .expect("cached ensure_prefix");
    assert!(Arc::ptr_eq(&loaded, &cached));
    assert_eq!(events.iter().filter(|event| matches!(event, AgentEvent::ContextLoaded { .. })).count(), 1);

    ctx.handles.models.remove_provider("local").expect("remove selected provider");
    assert!(matches!(
        ctx.ensure_prefix(&mut |_| {}, &cancel).await,
        Err(AgentError::Provider(error)) if !error.is_retryable() && error.message.contains("local")
    ));
}

#[tokio::test]
async fn ensure_prefix_returns_aborted_when_cancelled_after_mid_load_invalidation() {
    let tmp = TempDir::new("prefix-cancel");
    let (mut ctx, prefix_cache, _cwd) = make_request_context(&tmp);
    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    let mut load_count = 0usize;

    let result = ctx
        .ensure_prefix_loop(&mut |event| events.push(event), &cancel, |_| {
            load_count += 1;
            prefix_cache.invalidate();
            cancel.cancel();
        })
        .await;

    assert!(matches!(result, Err(AgentError::Aborted)), "cancelled reload loop must abort cleanly");
    assert_eq!(load_count, 1, "must not retry after cancellation");
    assert!(
        events.iter().all(|event| !matches!(event, AgentEvent::ContextLoaded { .. })),
        "cancelled stale load must not emit ContextLoaded"
    );
}

#[tokio::test]
async fn global_config_epoch_invalidates_locked_prefix_and_emits_context_invalidated() {
    let tmp = TempDir::new("prefix-epoch");
    let (mut ctx, prefix_cache, cwd) = make_request_context(&tmp);
    let agents_md = cwd.join("AGENTS.md");
    std::fs::write(&agents_md, "EPOCH_V1").expect("write v1");
    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    ctx.preload_instructions().expect("preload v1");
    ctx.ensure_prefix(&mut |event| events.push(event), &cancel).await.expect("load v1");
    assert!(events.iter().any(|event| matches!(event, AgentEvent::ContextLoaded { .. })));

    std::fs::write(&agents_md, "EPOCH_V2").expect("write v2");
    let before = prefix_cache.generation();
    prefix_cache.config_epoch().bump();
    assert_ne!(prefix_cache.generation(), before, "epoch bump must advance the visible generation");
    events.clear();
    let loaded = ctx.ensure_prefix(&mut |event| events.push(event), &cancel).await.expect("load v2");
    let text = loaded
        .definitions
        .messages
        .iter()
        .map(model::Message::content_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("EPOCH_V2") && !text.contains("EPOCH_V1"));
    assert!(
        events.iter().any(|event| matches!(event, AgentEvent::ContextInvalidated)),
        "configuration invalidation must clear the stale context view"
    );
    assert!(events.iter().any(|event| matches!(event, AgentEvent::ContextLoaded { .. })));
}

#[tokio::test]
async fn disabled_instruction_modules_do_not_read_corrupt_agents_md() {
    let tmp = TempDir::new("disabled-instructions");
    let (mut ctx, _cache, cwd) = make_request_context(&tmp);
    std::fs::write(cwd.join("AGENTS.md"), [0xff, 0xfe, 0xfd]).expect("write corrupt AGENTS.md");
    ctx.config.disabled_modules = vec!["global-instructions".into(), "project-instructions".into()];
    ctx.preload_instructions().expect("disabled instructions must not be read");
    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    let loaded = ctx
        .ensure_prefix(&mut |event| events.push(event), &cancel)
        .await
        .expect("session prefix loads with instruction modules disabled");
    let text = loaded
        .definitions
        .messages
        .iter()
        .map(model::Message::content_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !text.contains("Instructions from"),
        "disabled instruction modules must not inject AGENTS.md content"
    );
}

#[tokio::test]
async fn invalid_subagent_references_degrade_safely_and_tokens_match_inspect() {
    use super::modules::CollaborationHint;
    use super::subagent_config::{Delegation, settings};

    let tmp = TempDir::new("subagent-degrade");
    let (mut ctx, _cache, cwd) = make_request_context(&tmp);
    let home = ctx.config.instruction_home.clone();
    let models = Arc::clone(&ctx.handles.models);
    let parent = ModelSelection {
        provider: "local".into(),
        model: "demo".into(),
        reasoning: None,
    };
    ctx.handles.collaboration =
        super::Collaboration::root(SteeringInboxHandle::default(), ctx.handles.session.clone(), || {});

    let stale = serde_json::json!({
        "model": { "provider": "gone", "model": "old", "reasoning": null },
        "tools": ["read", "ghost-tool"]
    });
    std::fs::write(home.join("subagents.json"), stale.to_string()).expect("write stale config");
    let options =
        settings(&home, &models, Vec::new(), None).expect("unlocked stale settings remain readable");
    assert_eq!(options.settings.model, None, "unlocked invalid model falls back to parent");
    assert!(
        options.notice.as_deref().is_some_and(|notice| notice.contains("已回退")),
        "settings must surface a degradation hint: {:?}",
        options.notice
    );
    let policy = Delegation::load(&home, &parent, &[], &models, Vec::new(), true)
        .expect("unlocked invalid references degrade instead of disabling subagents");
    assert!(policy.schema().description.contains("local/demo"));
    assert!(!policy.schema().description.contains("gone/old"));
    let request = policy.resolve(&serde_json::json!({"prompt": "task"})).expect("resolve defaults");
    assert_eq!(request.selection.provider, "local");

    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    ctx.ensure_prefix(&mut |event| events.push(event), &cancel).await.expect("runtime prefix");
    let runtime_modules = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ContextLoaded { context, .. } => Some(context.clone()),
            _ => None,
        })
        .expect("ContextLoaded event");
    let runtime_tokens = runtime_modules
        .iter()
        .find(|module| module.id == "subagent")
        .expect("subagent module")
        .tokens;
    let hint = CollaborationHint {
        child: false,
        has_group: true,
        busy: false,
        parent: parent.clone(),
    };
    let inspected = super::modules::inspect(
        &cwd,
        &ctx.config,
        Arc::clone(&ctx.handles.models),
        &ctx.handles.mcp,
        hint,
        Some(ctx.context_window()),
        &cancel,
    )
    .await
    .expect("inspect uses the same assembly");
    let inspect_tokens = inspected
        .iter()
        .find(|module| module.id == "subagent")
        .expect("subagent module in inspect")
        .tokens;
    assert!(runtime_tokens > 0, "subagent tools must be counted in runtime context");
    assert_eq!(inspect_tokens, runtime_tokens, "inspect and runtime subagent tokens must agree");

    let locked = serde_json::json!({
        "model": { "provider": "gone", "model": "old", "reasoning": null },
        "locked": ["model"]
    });
    std::fs::write(home.join("subagents.json"), locked.to_string()).expect("write locked config");
    let error = Delegation::load(&home, &parent, &[], &models, Vec::new(), true)
        .expect_err("locked invalid model must disable the subagent module");
    assert!(error.contains("已锁定") && error.contains("gone/old"), "clear reason expected: {error}");
    let options = settings(&home, &models, Vec::new(), None).expect("settings still load for repair");
    assert!(options.unavailable.as_deref().is_some_and(|reason| reason.contains("已锁定")));
    let inspected = super::modules::inspect(
        &cwd,
        &ctx.config,
        Arc::clone(&ctx.handles.models),
        &ctx.handles.mcp,
        CollaborationHint {
            child: false,
            has_group: true,
            busy: false,
            parent: parent.clone(),
        },
        Some(ctx.context_window()),
        &cancel,
    )
    .await
    .expect("inspect survives an unavailable subagent module");
    let module = inspected.iter().find(|module| module.id == "subagent").expect("subagent module");
    assert!(!module.enabled && module.detail.contains("已锁定"), "module must be marked unavailable");
}

fn test_subagent_meta(
    agent_id: &str,
    anchor: &str,
    status: crate::session::SubagentStatus,
    result: Option<crate::session::SubagentDelivery>,
) -> crate::session::SubagentMeta {
    use crate::session::SubagentMeta;
    use protocol::{SubagentState as State, VisibleSubagent};

    SubagentMeta {
        agent_id: agent_id.into(),
        anchor: anchor.into(),
        leaf: None,
        visible: VisibleSubagent {
            agent_id: agent_id.into(),
            description: "task".into(),
            selection: ModelSelection {
                provider: "local".into(),
                model: "demo".into(),
                reasoning: None,
            },
            state: State::Running,
            error: None,
            usage: None,
        },
        disabled_modules: Vec::new(),
        allowed_mcp: None,
        status,
        result,
    }
}

#[tokio::test]
async fn subagent_restore_reconciles_interrupted_suppressed_and_discarded_branches() {
    use super::Collaboration;
    use crate::session::{SubagentDelivery, SubagentStatus};
    use model::Message;
    use protocol::SubagentState as State;

    let tmp = TempDir::new("subagent-restore");
    let (ctx, _cache, _cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session;
    writer.with_sync(|session| {
        session
            .append_message_with_id("anchor", Message::user("anchor"), None, None)
            .expect("append anchor");
        let running = test_subagent_meta("a_running", "anchor", SubagentStatus::Finalizing, None);
        session.save_subagent(&running).expect("save running");
        let suppressed = test_subagent_meta(
            "a_suppressed",
            "anchor",
            SubagentStatus::Suppressed,
            Some(SubagentDelivery {
                repeats: None,
                id: "suppressed_res".into(),
                text: "[a_suppressed] Completed: hidden".into(),
            }),
        );
        session.save_subagent(&suppressed).expect("save suppressed");
        session
            .append_message_with_id("old_only", Message::user("old branch"), None, None)
            .expect("append discarded branch");
        session.select_branch("anchor", false).expect("switch to anchor");
        let discarded = test_subagent_meta(
            "a_discarded",
            "old_only",
            SubagentStatus::Undelivered,
            Some(SubagentDelivery {
                repeats: None,
                id: "discarded_res".into(),
                text: "[a_discarded] Completed: stale".into(),
            }),
        );
        session.save_subagent(&discarded).expect("save discarded");
    });

    let inbox = SteeringInboxHandle::default();
    let collaboration = Collaboration::root(inbox.clone(), writer.clone(), || {});
    writer.with_sync(|session| collaboration.restore(session));
    let listed = collaboration.list();
    assert_eq!(listed.len(), 2, "discarded branch subagents must not be restored: {listed:?}");
    let interrupted = listed
        .iter()
        .find(|subagent| subagent.agent_id == "a_running")
        .expect("interrupted subagent");
    assert_eq!(interrupted.state, State::Interrupted);
    let stored = writer.with_sync(|session| session.list_subagents().expect("list subagents"));
    let running = stored.iter().find(|meta| meta.agent_id == "a_running").expect("running meta");
    assert_eq!(running.status, SubagentStatus::Undelivered);
    let delivery = running.result.as_ref().expect("interrupted delivery");
    assert!(delivery.text.contains("Interrupted") && inbox.has_message(&delivery.id));
    let suppressed = stored.iter().find(|meta| meta.agent_id == "a_suppressed").expect("suppressed meta");
    assert_eq!(suppressed.status, SubagentStatus::Suppressed);
    assert!(suppressed.result.is_none(), "suppressed results must never be resurrected");
    assert!(!inbox.has_message("suppressed_res") && !inbox.has_message("discarded_res"));
}

#[tokio::test]
async fn subagent_restore_marks_delivered_and_reassigns_results_from_other_branches() {
    use super::Collaboration;
    use crate::session::{SubagentDelivery, SubagentStatus};
    use model::Message;

    let tmp = TempDir::new("subagent-delivered");
    let (ctx, _cache, _cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session;
    writer.with_sync(|session| {
        session
            .append_message_with_id("base", Message::user("base"), None, None)
            .expect("append base");
        session
            .append_message_with_id(
                "delivered_res",
                Message::Notification {
                    content: vec![model::ContentBlock::text("done")],
                },
                None,
                None,
            )
            .expect("append delivered result");
        let delivered = test_subagent_meta(
            "a_delivered",
            "base",
            SubagentStatus::Undelivered,
            Some(SubagentDelivery {
                repeats: None,
                id: "delivered_res".into(),
                text: "[a_delivered] Completed: ok".into(),
            }),
        );
        session.save_subagent(&delivered).expect("save delivered");
        session
            .append_message_with_id(
                "old_res",
                Message::Notification {
                    content: vec![model::ContentBlock::text("old branch")],
                },
                None,
                None,
            )
            .expect("append old branch result");
        session.select_branch("delivered_res", false).expect("discard old branch");
        let collision = test_subagent_meta(
            "a_collision",
            "base",
            SubagentStatus::Undelivered,
            Some(SubagentDelivery {
                repeats: None,
                id: "old_res".into(),
                text: "[a_collision] Completed: fresh".into(),
            }),
        );
        session.save_subagent(&collision).expect("save collision");
    });

    let inbox = SteeringInboxHandle::default();
    let collaboration = Collaboration::root(inbox.clone(), writer.clone(), || {});
    writer.with_sync(|session| collaboration.restore(session));
    let stored = writer.with_sync(|session| session.list_subagents().expect("list subagents"));
    let delivered = stored.iter().find(|meta| meta.agent_id == "a_delivered").expect("delivered meta");
    assert_eq!(delivered.status, SubagentStatus::Delivered);
    assert!(!inbox.has_message("delivered_res"));
    let collision = stored.iter().find(|meta| meta.agent_id == "a_collision").expect("collision meta");
    let reassigned = collision.result.as_ref().expect("reassigned delivery");
    assert_ne!(reassigned.id, "old_res", "a result ID from another branch must not be reused");
    assert!(inbox.has_message(&reassigned.id));
    assert_eq!(collision.status, SubagentStatus::Undelivered);
}
