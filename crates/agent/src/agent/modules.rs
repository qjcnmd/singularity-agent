use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use app_core::skills::SkillCatalog;
use app_core::{InstructionFile, estimate_tokens_of};
use mcp::McpDiscovery;
use model::{ContentBlock, Message, estimate_tool_tokens};
use protocol::{BuiltinToolName, ContextGroup, ContextModule};
use tokio_util::sync::CancellationToken;

use super::collaboration::Capabilities;
use super::{AgentConfig, AgentError};
use crate::tools::{self, ToolRegistrySnapshot};

/// How the surrounding session participates in subagent collaboration.
#[derive(Clone, Debug)]
pub enum CollaborationHint {
    None,
    Child,
    Root {
        parent: protocol::ModelSelection,
        active_agents: Vec<(String, String)>,
    },
}

#[derive(Clone)]
pub enum SubagentInput {
    None,
    Child,
    RootDisabled,
    Root {
        policy: Result<Arc<super::subagent_config::Delegation>, String>,
        active_agents: Vec<(String, String)>,
    },
}

impl std::fmt::Debug for SubagentInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Child => f.write_str("Child"),
            Self::RootDisabled => f.write_str("RootDisabled"),
            Self::Root { policy, active_agents } => f
                .debug_struct("Root")
                .field("policy", &policy.as_ref().map(|_| "loaded").map_err(String::as_str))
                .field("active_agents", active_agents)
                .finish(),
        }
    }
}

const SYSTEM_PROMPT: &str = "system";
pub(super) const GLOBAL_INSTRUCTIONS: &str = "global-instructions";
pub(super) const PROJECT_INSTRUCTIONS: &str = "project-instructions";
pub(super) const WEB_MODULE_ID: &str = "web";
pub(super) const SKILLS_MODULE_ID: &str = "skills";
pub(super) const MCP_PREFIX: &str = "mcp:";

const SUMMARY_MAX_CHARS: usize = 120;

fn mcp_proxy_tokens() -> u64 {
    let schema = tools::tool_schema(BuiltinToolName::McpSchema);
    let call = tools::tool_schema(BuiltinToolName::McpCall);
    estimate_tool_tokens([&schema, &call])
}

fn format_mcp_prompt<'a>(
    server_id: &str,
    server_prompt: Option<&str>,
    tools: impl IntoIterator<Item = (&'a str, &'a str, bool)>,
) -> String {
    let mut out = String::new();
    if let Some(prompt) = server_prompt {
        out.push_str(prompt);
        out.push('\n');
    }
    let _ = write!(
        out,
        "MCP server {server_id} (lazy-loaded — call mcp_schema(server, tools) to inspect only the specific tools you need, then call mcp_call(server, tool, arguments); tools marked (no args) can be called directly):"
    );
    for (name, description, no_args) in tools {
        out.push_str("\n- ");
        out.push_str(name);
        if no_args {
            out.push_str(" (no args)");
        }
        let brief = brief_summary(description);
        if !brief.is_empty() {
            out.push_str(": ");
            out.push_str(&brief);
        }
    }
    out
}

fn brief_summary(description: &str) -> String {
    let line = description.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim();
    let mut chars = line.chars();
    let prefix: String = chars.by_ref().take(SUMMARY_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn mcp_module_id(server_id: &str) -> String {
    format!("{MCP_PREFIX}{server_id}")
}

pub(super) struct ModuleInputs<'a> {
    pub(super) cwd: &'a str,
    pub(super) instructions: Vec<InstructionFile>,
    pub(super) skills: SkillCatalog,
    pub(super) mcp: McpDiscovery,
    pub(super) web: Option<Arc<model::WebSearchAccess>>,
    pub(super) context_window: Option<u64>,
    pub(super) interactive_ui: bool,
    pub(super) disabled: &'a [String],
    pub(super) subagent: SubagentInput,
}

pub(crate) struct Assembly {
    pub messages: Vec<Message>,
    pub registry: ToolRegistrySnapshot,
    pub modules: Vec<ContextModule>,
}

struct Collector<'a> {
    disabled: &'a [String],
    modules: Vec<ContextModule>,
    developer: Vec<String>,
}

impl Collector<'_> {
    fn push(
        &mut self,
        id: &str,
        group: ContextGroup,
        label: &str,
        detail: String,
        tokens: u64,
        locked: bool,
    ) -> bool {
        let enabled = locked || !self.disabled.iter().any(|disabled| disabled == id);
        self.modules.push(ContextModule {
            id: id.to_string(),
            group,
            label: label.to_string(),
            detail,
            tokens,
            locked,
            enabled,
        });
        enabled
    }
}

pub(super) fn assemble(inputs: ModuleInputs<'_>) -> Assembly {
    let ModuleInputs {
        cwd,
        instructions,
        skills,
        mcp,
        web,
        context_window,
        interactive_ui,
        disabled,
        subagent,
    } = inputs;
    let mut collector = Collector {
        disabled,
        modules: Vec::new(),
        developer: Vec::new(),
    };
    let mut registry = ToolRegistrySnapshot::default();
    let mut file_messages = Vec::new();

    let system_index = collector.modules.len();
    collector.push(
        SYSTEM_PROMPT,
        ContextGroup::Instructions,
        "系统提示词",
        "身份、后台通知约定与运行环境".into(),
        0,
        true,
    );

    for (id, label, global) in [
        (GLOBAL_INSTRUCTIONS, "全局指令", true),
        (PROJECT_INSTRUCTIONS, "项目指令", false),
    ] {
        let files: Vec<_> = instructions.iter().filter(|file| file.global == global).collect();
        if files.is_empty() {
            continue;
        }
        let text = files
            .iter()
            .map(|file| {
                format!("# Instructions from {}\n\n{}", app_core::display_path(&file.path), file.content)
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let detail =
            files.iter().map(|file| app_core::display_path(&file.path)).collect::<Vec<_>>().join("\n");
        if collector.push(id, ContextGroup::Instructions, label, detail, estimate_tokens_of(&text), false) {
            file_messages.push(text);
        }
    }

    for &name in BuiltinToolName::ALL {
        let tools::BuiltinToolGroup::Static(tools::StaticToolMeta {
            module_id,
            detail,
            locked,
            interactive_only,
        }) = tools::tool_policy(name).group
        else {
            continue;
        };
        if interactive_only && !interactive_ui {
            continue;
        }
        let schema = tools::tool_schema(name);
        let tokens = estimate_tool_tokens([&schema]);
        if collector.push(module_id, ContextGroup::Tools, &schema.name, detail.into(), tokens, locked) {
            registry.enable_static(name);
        }
    }

    if let Some(access) = web {
        let search_schema = tools::tool_schema(BuiltinToolName::WebSearch);
        let fetch_schema = tools::tool_schema(BuiltinToolName::WebFetch);
        let web_tokens = estimate_tool_tokens([&search_schema, &fetch_schema]);
        if collector.push(
            WEB_MODULE_ID,
            ContextGroup::Tools,
            "web_*",
            format!("{}、{}：联网搜索网页与抓取网页正文", search_schema.name, fetch_schema.name),
            web_tokens,
            false,
        ) {
            registry.set_web(access);
        }
    }

    let skill_budget = app_core::skills::skill_catalog_budget_tokens(context_window);
    let skill_prompt = skills.prompt_with_budget(skill_budget);
    if !skill_prompt.is_empty() {
        let skill_tokens = estimate_tokens_of(&skill_prompt)
            + estimate_tool_tokens([&tools::tool_schema(BuiltinToolName::Skill)]);
        let skill_detail =
            skills.model_skills().map(|skill| skill.name.as_str()).collect::<Vec<_>>().join("、");
        if collector.push(SKILLS_MODULE_ID, ContextGroup::Skills, "Skills", skill_detail, skill_tokens, false)
        {
            collector.developer.push(skill_prompt);
            registry.set_skills(Arc::new(skills));
        }
    }

    if let Some(error) = mcp.error {
        collector.developer.push(format!("Unavailable MCP configuration:\n{error}"));
    }
    for server in mcp.servers {
        let has_tools = server.error.is_none() && !server.tools.is_empty();
        let prompt = if has_tools {
            Some(format_mcp_prompt(
                &server.id,
                server.prompt.as_deref(),
                server
                    .tools
                    .iter()
                    .map(|tool| (tool.name.as_str(), tool.description.as_str(), tool.has_no_args())),
            ))
        } else {
            server.prompt
        };
        let base_tokens = prompt.as_deref().map_or(0, estimate_tokens_of);
        let module_id = mcp_module_id(&server.id);
        let detail =
            mcp_server_detail(server.error.as_deref(), server.tools.iter().map(|tool| tool.name.as_str()));
        if collector.push(&module_id, ContextGroup::Mcp, &server.id, detail, base_tokens, false) {
            collector.developer.extend(prompt);
            if has_tools {
                if !registry.is_enabled(BuiltinToolName::McpSchema)
                    && let Some(module) = collector.modules.last_mut()
                {
                    module.tokens += mcp_proxy_tokens();
                }
                registry.add_mcp_server(server.id, server.tools);
            }
        }
    }

    const SUBAGENT_DETAIL: &str = "委派任务、收发消息与停止子代理";
    let today_utc = app_core::today_utc();
    let mut environment = assemble_environment_section(cwd, &today_utc);
    if let SubagentInput::Root { active_agents, .. } = &subagent
        && !active_agents.is_empty()
    {
        environment.push_str("\n<subagents>");
        for (id, description) in active_agents {
            let title = brief_summary(description)
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;");
            let _ = write!(environment, "\n  <agent id=\"{id}\" description=\"{title}\" />");
        }
        environment.push_str("\n</subagents>");
    }
    let (caps, detail) = match subagent {
        SubagentInput::None => (Capabilities::None, None),
        SubagentInput::Child => (Capabilities::Child, None),
        SubagentInput::RootDisabled => (Capabilities::None, Some(SUBAGENT_DETAIL.to_owned())),
        SubagentInput::Root { policy: Ok(policy), .. } => {
            (Capabilities::Root(Some(policy)), Some(SUBAGENT_DETAIL.to_owned()))
        }
        SubagentInput::Root { policy: Err(error), active_agents } => {
            let caps = if !active_agents.is_empty() {
                Capabilities::Root(None)
            } else {
                Capabilities::None
            };
            (caps, Some(error))
        }
    };
    let defs = BuiltinToolName::ALL.iter().filter_map(|name| caps.schema(*name)).collect::<Vec<_>>();
    let collaboration_tokens = estimate_tool_tokens(&defs);
    if let Some(detail) = detail {
        collector.modules.push(ContextModule {
            id: "subagent".into(),
            group: ContextGroup::Tools,
            label: "subagent".into(),
            detail,
            tokens: collaboration_tokens,
            locked: false,
            enabled: !matches!(caps, Capabilities::None),
        });
    }
    registry.collaboration = caps;
    let core_system = assemble_developer_instructions(&registry);
    collector.modules[system_index].tokens =
        estimate_tokens_of(&core_system) + estimate_tokens_of(&environment);
    let mut messages = vec![Message::developer(
        [core_system]
            .into_iter()
            .chain(collector.developer)
            .chain([environment])
            .collect::<Vec<_>>()
            .join("\n\n"),
    )];
    if !file_messages.is_empty() {
        messages.push(file_instruction_message(&file_messages.join("\n\n")));
    }
    if matches!(registry.collaboration, Capabilities::Child) {
        let role = "You are a subagent. Your final response is sent to your parent agent automatically.";
        messages.insert(0, Message::developer(role));
        collector.modules[system_index].tokens += collaboration_tokens + estimate_tokens_of(role);
    }
    Assembly {
        messages,
        registry,
        modules: collector.modules,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "single assembly loader takes explicit request inputs without wrapper boilerplate"
)]
pub(crate) async fn load(
    cwd: &Path,
    config: &AgentConfig,
    preloaded_instructions: Option<Vec<InstructionFile>>,
    models: Arc<model::ModelConfigManager>,
    (mcp, allowed): (&mcp::McpManager, Option<&[String]>),
    collaboration: CollaborationHint,
    context_window: Option<u64>,
    cancellation: &CancellationToken,
) -> super::Result<Assembly> {
    if cancellation.is_cancelled() {
        return Err(AgentError::Aborted);
    }
    let discover_cwd = cwd.to_path_buf();
    let home = config.instruction_home.clone();
    let models_for_web = Arc::clone(&models);
    let include_global = !config.disabled_modules.iter().any(|id| id == GLOBAL_INSTRUCTIONS);
    let include_project = !config.disabled_modules.iter().any(|id| id == PROJECT_INSTRUCTIONS);
    let (instructions, skills, web) = tokio::task::spawn_blocking(move || {
        let instructions = match preloaded_instructions {
            Some(files) => files,
            None => app_core::load_agent_instructions_selected(
                &discover_cwd,
                &home,
                include_global,
                include_project,
            )
            .map_err(std::io::Error::other)?,
        };
        let skills = SkillCatalog::discover(&discover_cwd, &home);
        for diagnostic in &skills.diagnostics {
            tracing::warn!(%diagnostic, "skill discovery diagnostic");
        }
        let web = models_for_web.web_search_access().map(Arc::new);
        Ok::<_, std::io::Error>((instructions, skills, web))
    })
    .await
    .expect("skill discovery completes while the runtime is running")?;
    if cancellation.is_cancelled() {
        return Err(AgentError::Aborted);
    }
    let discovered = if let Some(ids) = allowed {
        mcp.discover_only(cwd, cancellation, ids).await
    } else {
        let skipped_servers: Vec<String> = config
            .disabled_modules
            .iter()
            .filter_map(|id| id.strip_prefix(MCP_PREFIX))
            .map(str::to_owned)
            .collect();
        mcp.discover(cwd, cancellation, &skipped_servers).await
    };
    if cancellation.is_cancelled() {
        return Err(AgentError::Aborted);
    }
    let subagent = match collaboration {
        CollaborationHint::Child => SubagentInput::Child,
        CollaborationHint::None => SubagentInput::None,
        CollaborationHint::Root { .. } if config.disabled_modules.iter().any(|id| id == "subagent") => {
            SubagentInput::RootDisabled
        }
        CollaborationHint::Root { parent, active_agents } => {
            let servers = discovered.configured.clone();
            let disabled = config.disabled_modules.clone();
            let home = config.instruction_home.clone();
            let interactive_ui = config.interactive_ui;
            let models = Arc::clone(&models);
            let policy = tokio::task::spawn_blocking(move || {
                super::subagent_config::SubagentConfig::open(&home).load_delegation(
                    &parent,
                    &disabled,
                    &models,
                    servers,
                    interactive_ui,
                )
            })
            .await
            .expect("subagent configuration worker completes")
            .map(Arc::new);
            SubagentInput::Root { policy, active_agents }
        }
    };
    Ok(assemble(ModuleInputs {
        cwd: &app_core::display_path(cwd),
        instructions,
        skills,
        mcp: discovered,
        web,
        context_window,
        interactive_ui: config.interactive_ui,
        disabled: &config.disabled_modules,
        subagent,
    }))
}

pub async fn inspect(
    cwd: &Path,
    config: &AgentConfig,
    models: Arc<model::ModelConfigManager>,
    mcp: &mcp::McpManager,
    collaboration: CollaborationHint,
    context_window: Option<u64>,
    cancellation: &CancellationToken,
) -> std::result::Result<Vec<ContextModule>, AgentError> {
    Ok(load(cwd, config, None, models, (mcp, None), collaboration, context_window, cancellation)
        .await?
        .modules)
}

pub fn preview(
    cwd: &str,
    instructions: Vec<InstructionFile>,
    skills: SkillCatalog,
    servers: Vec<protocol::McpServerState>,
    web: Option<Arc<model::WebSearchAccess>>,
    interactive_ui: bool,
    subagent: SubagentInput,
) -> Vec<ContextModule> {
    let mcp = McpDiscovery::default();
    let mut modules = assemble(ModuleInputs {
        cwd,
        instructions,
        skills,
        mcp,
        web,
        context_window: None,
        interactive_ui,
        disabled: &[],
        subagent,
    })
    .modules;
    modules.extend(servers.into_iter().map(|server| {
        let id = server.server.server_id;
        let detail = match server.connection {
            protocol::McpConnectionState::NotConnected => "尚未连接，创建任务时才会连接".to_string(),
            protocol::McpConnectionState::Connecting => "连接中…".to_string(),
            protocol::McpConnectionState::Failed { error } => {
                mcp_server_detail(Some(&error), std::iter::empty::<&str>())
            }
            protocol::McpConnectionState::Connected { tools } => {
                mcp_server_detail(None, tools.iter().map(|tool| tool.name.as_str()))
            }
        };
        ContextModule {
            id: mcp_module_id(&id),
            group: ContextGroup::Mcp,
            label: id,
            detail,
            tokens: 0,
            locked: false,
            enabled: true,
        }
    }));
    modules
}

fn mcp_server_detail(error: Option<&str>, tool_names: impl Iterator<Item = impl AsRef<str>>) -> String {
    if let Some(error) = error {
        return format!("连接失败：{error}");
    }
    let mut count = 0usize;
    let mut list = String::new();
    for name in tool_names {
        if count > 0 {
            list.push('、');
        }
        list.push_str(name.as_ref());
        count += 1;
    }
    if count == 0 {
        "已连接（无可用工具）".to_string()
    } else {
        format!("按需加载（共 {count} 个工具）：{list}")
    }
}

fn assemble_developer_instructions(registry: &ToolRegistrySnapshot) -> String {
    let app_name = app_core::identity::APP_NAME;
    let mut out = format!(
        "You are a coding assistant in {app_name}. Help the user accomplish their goals using available tools.\n\n\
         - Independent read-only calls and edits/writes on disjoint files run in parallel; batch independent calls in one turn."
    );
    let has_dedicated = [
        BuiltinToolName::Read,
        BuiltinToolName::Edit,
        BuiltinToolName::Write,
        BuiltinToolName::Grep,
        BuiltinToolName::Glob,
    ]
    .into_iter()
    .any(|tool| registry.is_enabled(tool));
    if has_dedicated {
        out.push_str("\n- Prefer dedicated file/search tools over bash when available.");
    }
    out.push_str(
        "\n- Be concise and stay focused on the task.\n\
         - `<background-task>` blocks are automated command notifications from the harness.",
    );
    out
}

fn assemble_environment_section(cwd: &str, today_utc: &str) -> String {
    #[cfg(windows)]
    let (platform, shell) = ("Windows", "bash (Git Bash on Windows)");
    #[cfg(target_os = "linux")]
    let (platform, shell) = ("Linux", "bash");
    #[cfg(all(not(windows), not(target_os = "linux")))]
    let (platform, shell) = (std::env::consts::OS, "bash");
    format!(
        "# Environment\n\
         - Platform: {platform}\n\
         - Command shell: {shell}\n\
         - Current working directory: {cwd}\n\
         - Date (UTC): {today_utc}"
    )
}

fn file_instruction_message(instructions: &str) -> Message {
    let instructions = instructions.replace("</file-instructions>", "<\\/file-instructions>");
    Message::User {
        content: vec![ContentBlock::text_with_cache_breakpoint(format!(
            "<file-instructions>\nThese global and project file instructions apply to the current workspace. More specific files take precedence. Direct user instructions take precedence over these file instructions.\n{instructions}\n</file-instructions>"
        ))],
    }
}
