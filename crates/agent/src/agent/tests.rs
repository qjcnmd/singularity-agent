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

pub(super) struct TempDir(PathBuf);
impl TempDir {
    pub(super) fn new(tag: &str) -> Self {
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
                    | BuiltinToolName::ListAgents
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
                    | BuiltinToolName::ListAgents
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
    use super::subagent_config::{Delegation, DelegationRequest, settings};
    use protocol::SubagentSettings;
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
    let reasoning_parent = ModelSelection {
        reasoning: Some("high".into()),
        ..parent.clone()
    };
    let initial =
        Delegation::load(home, &reasoning_parent, &["mcp:offline".into()], models, vec![], true).unwrap();
    let inherited = initial.resolve(&json!({"prompt":"task"})).unwrap();
    let schema = initial.schema();
    let fields = &schema.parameters_schema["properties"]["overrides"]["properties"];
    assert!(fields.get("model").is_some());
    assert!(fields.get("reasoning_effort").is_some());
    assert!(matches!(
        initial.resolve(&json!({"prompt":"task","overrides":{"reasoning_effort":"high"}})).unwrap(),
        DelegationRequest::New { selection, .. } if selection.reasoning.as_deref() == Some("high")
    ));
    assert!(matches!(
        initial.resolve(&json!({"prompt":"task","overrides":{"model":"local/demo"}})).unwrap(),
        DelegationRequest::New { selection, .. } if selection == parent
    ));
    for key in ["instructions", "tools", "skills", "mcp"] {
        assert!(fields.get(key).is_none());
        assert!(initial.resolve(&json!({"prompt":"task","overrides":{(key):"on"}})).is_err());
    }
    assert!(matches!(
        inherited,
        DelegationRequest::New { selection, disabled_modules, allowed_mcp: None, .. }
            if selection==reasoning_parent && disabled_modules.iter().any(|id| id == "mcp:offline")
    ));
    let servers = vec!["selected".into(), "other".into()];
    let defaults = SubagentSettings {
        skills: Some(false),
        mcp: Some(["selected".to_owned()].into()),
        model: Some(parent.clone()),
        reasoning_effort: Some("default".into()),
        ..SubagentSettings::default()
    };
    let saved = settings(home, models, servers.clone(), Some(defaults)).expect("save settings");
    let policy = Delegation::load(home, &reasoning_parent, &["write".into()], models, servers, true)
        .expect("load settings");
    let schema = policy.schema();
    assert!(schema.description.contains("local/demo") && schema.description.contains("selected"));
    assert!(!schema.description.contains("other"));
    assert!(schema.parameters_schema["properties"].get("overrides").is_none());
    assert!(policy.resolve(&json!({"prompt":"task","overrides":{"model":"local/demo"}})).is_err());
    for overrides in [
        json!({"skills": true}),
        json!({"tools": []}),
        json!({"instructions": []}),
        json!({"mcp": ["other"]}),
    ] {
        assert!(policy.resolve(&json!({"prompt":"task","overrides":overrides})).is_err());
    }
    assert!(policy.resolve(&json!({"prompt":"task","overrides":{"fork_context":true}})).is_err());
    assert!(policy.resolve(&json!({"prompt":"task","agent_id":"a","overrides":{"tools":[]}})).is_err());
    assert!(policy.resolve(&json!({"prompt":"task","tools":["read"]})).is_err());
    assert!(schema.parameters_schema["properties"].get("agent_id").is_none());
    assert!(policy.resolve(&json!({"prompt":"continue","agent_id":"a"})).is_err());
    assert!(policy.resolve(&json!({"prompt":"task","overrides":{"reasoning_effort":"high"}})).is_err());
    let DelegationRequest::New {
        selection, disabled_modules, allowed_mcp, ..
    } = policy.resolve(&json!({"prompt":"task"})).expect("use defaults")
    else {
        unreachable!("no agent_id was supplied")
    };
    assert_eq!(selection, parent);
    assert_eq!(allowed_mcp, Some(vec!["selected".to_owned()]));
    let mut custom = saved.settings;
    custom.tools = Some(Default::default());
    custom.reasoning_effort = None;
    settings(home, models, saved.mcp, Some(custom)).expect("disable optional tools");
    let no_tools = Delegation::load(home, &reasoning_parent, &[], models, vec!["selected".into()], true)
        .unwrap()
        .resolve(&json!({"prompt":"task"}))
        .unwrap();
    assert!(matches!(
        no_tools,
        DelegationRequest::New { disabled_modules, selection, .. } if selection.reasoning.is_none() && disabled_modules.iter().any(|id| id == "web")
    ));
    for id in ["write", "skills", "mcp:other"] {
        assert!(disabled_modules.iter().any(|item| item == id));
    }
    assert!(!disabled_modules.iter().any(|item| item == "mcp:selected"));
}

pub(super) fn make_request_context(tmp: &TempDir) -> (RequestContext, Arc<PrefixCache>, PathBuf) {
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
                    reasoning_variants: Some(vec!["high".into()]),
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
    prefix_cache.config_epoch().bump();
    prefix_cache.invalidate();
    assert_eq!(prefix_cache.generation(), 1);
    ctx.preload_instructions().expect("preload v1");
    std::fs::write(&agents_md, [0xff]).expect("detect redundant instruction reads");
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

    prefix_cache.invalidate();
    prefix_cache.config_epoch().bump();
    ctx.preload_instructions().expect("defer until pending epoch is applied");
    assert!(ctx.preloaded_instructions.is_none());
    ctx.ensure_prefix(&mut |_| {}, &cancel).await.expect("load pending epoch");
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
        "tools": ["read", "ghost-tool"],
        "reasoningEffort": "high",
        "locked": ["tools", "skills", "instructions", "mcp", "reasoning_effort"]
    });
    std::fs::write(home.join("subagents.json"), stale.to_string()).expect("write stale config");
    let options = settings(&home, &models, Vec::new(), None).expect("legacy settings remain readable");
    assert_eq!(options.settings.model, None);
    assert_eq!(options.settings.reasoning_effort, None);
    assert_eq!(options.settings.tools, Some(["read".to_owned()].into()));
    assert!(
        options.notice.as_deref().is_some_and(|notice| notice.contains("ghost-tool")),
        "settings must surface a degradation hint: {:?}",
        options.notice
    );
    let policy = Delegation::load(&home, &parent, &[], &models, Vec::new(), true)
        .expect("missing optional modules degrade instead of disabling subagents");
    assert!(policy.schema().description.contains("local/demo"));
    assert!(!policy.schema().description.contains("gone/old"));
    let request = policy.resolve(&serde_json::json!({"prompt": "task"})).expect("resolve defaults");
    assert!(
        matches!(request, super::subagent_config::DelegationRequest::New { selection, .. } if selection.provider == "local")
    );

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
    let hint = CollaborationHint::Root {
        parent: parent.clone(),
        active_agents: Vec::new(),
    };
    let inspected = super::modules::inspect(
        &cwd,
        &ctx.config,
        Arc::clone(&ctx.handles.models),
        &ctx.handles.mcp,
        hint.clone(),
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
        "model": { "provider": "gone", "model": "old", "reasoning": null }
    });
    std::fs::write(home.join("subagents.json"), locked.to_string()).expect("write locked config");
    let error = Delegation::load(&home, &parent, &[], &models, Vec::new(), true)
        .expect_err("locked invalid model must disable the subagent module");
    assert!(error.contains("gone/old"), "clear reason expected: {error}");
    let options = settings(&home, &models, Vec::new(), None).expect("settings still load for repair");
    assert!(options.unavailable.as_deref().is_some_and(|reason| reason.contains("gone/old")));
    for (disabled, busy) in [(false, true), (false, false), (true, false)] {
        ctx.config.disabled_modules = if disabled { vec!["subagent".into()] } else { vec![] };
        let assembly = super::modules::load(
            &cwd,
            &ctx.config,
            None,
            Arc::clone(&models),
            (&ctx.handles.mcp, None),
            CollaborationHint::Root {
                parent: parent.clone(),
                active_agents: if busy {
                    vec![("child-42".into(), "检查 \"A&B\" <库>\nextra".into())]
                } else {
                    vec![]
                },
            },
            Some(ctx.context_window()),
            &cancel,
        )
        .await
        .expect("load survives an unavailable subagent module");
        assert_eq!(
            assembly.messages.iter().any(|message| message.content().iter().any(
                |block| matches!(block, model::ContentBlock::Text {text, ..} if text.contains(
                    "<subagents>\n  <agent id=\"child-42\" description=\"检查 &quot;A&amp;B&quot; &lt;库&gt;\" />\n</subagents>"
                ))
            )),
            busy
        );
        let module = assembly.modules.iter().find(|m| m.id == "subagent").expect("subagent module");
        assert_eq!(module.detail.contains("gone/old"), !disabled);
        assert_eq!(module.enabled, busy);
        assert_eq!(module.tokens > 0, busy);
        let tools = assembly.registry.provider_schemas();
        assert!(!tools.iter().any(|tool| tool.name == "subagent"));
        for name in ["send_message", "list_agents", "wait_agent", "stop_agent"] {
            assert_eq!(tools.iter().any(|tool| tool.name == name), busy, "{name}");
        }
    }
}
