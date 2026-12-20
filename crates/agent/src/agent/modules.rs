use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use app_core::skills::SkillCatalog;
use app_core::{InstructionFile, estimate_tokens_of};
use mcp::McpDiscovery;
use model::{ContentBlock, Message, estimate_tool_tokens};
use protocol::{BuiltinToolName, ContextGroup, ContextModule};
use tokio_util::sync::CancellationToken;

use super::{AgentConfig, AgentError};
use crate::tools::{self, ToolRegistrySnapshot};

const SYSTEM_PROMPT: &str = "system";
const GLOBAL_INSTRUCTIONS: &str = "global-instructions";
const PROJECT_INSTRUCTIONS: &str = "project-instructions";
const WEB_MODULE_ID: &str = "web";
const SKILLS_MODULE_ID: &str = "skills";
const MCP_PREFIX: &str = "mcp:";

const MCP_SUMMARY_MAX_CHARS: usize = 120;

struct StaticToolMeta {
    module_id: &'static str,
    detail: &'static str,
    locked: bool,
}

fn static_tool_meta(name: BuiltinToolName) -> StaticToolMeta {
    match name {
        BuiltinToolName::Bash => StaticToolMeta {
            module_id: "bash",
            detail: "在工作目录执行命令与管理后台任务",
            locked: true,
        },
        BuiltinToolName::CodeExec => StaticToolMeta {
            module_id: "code-exec",
            detail: "在 QuickJS 沙箱中自由编排多工具串并行调用",
            locked: false,
        },
        BuiltinToolName::Edit => StaticToolMeta {
            module_id: "edit",
            detail: "精确替换文本文件内容",
            locked: false,
        },
        BuiltinToolName::Write => StaticToolMeta {
            module_id: "write",
            detail: "创建或覆盖写入文本文件",
            locked: false,
        },
        BuiltinToolName::Read => StaticToolMeta {
            module_id: "read",
            detail: "读取文本、图片或目录",
            locked: false,
        },
        BuiltinToolName::Grep => StaticToolMeta {
            module_id: "grep",
            detail: "在工作区搜索文件内容",
            locked: false,
        },
        BuiltinToolName::Glob => StaticToolMeta {
            module_id: "glob",
            detail: "按通配符查找工作区文件",
            locked: false,
        },
        BuiltinToolName::Todo => StaticToolMeta {
            module_id: "todo",
            detail: "管理多步骤任务待办清单",
            locked: false,
        },
        BuiltinToolName::AskUserQuestion => StaticToolMeta {
            module_id: "ask-user-question",
            detail: "向用户提问",
            locked: false,
        },
        _ => unreachable!("static_tool_meta called for non-static tool `{}`", name.as_str()),
    }
}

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
    let prefix: String = chars.by_ref().take(MCP_SUMMARY_MAX_CHARS).collect();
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
        let text = files
            .iter()
            .map(|file| {
                format!("# Instructions from {}\n\n{}", app_core::display_path(&file.path), file.content)
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let detail = if files.is_empty() {
            "没有找到这类指令文件".to_string()
        } else {
            files.iter().map(|file| app_core::display_path(&file.path)).collect::<Vec<_>>().join("\n")
        };
        if collector.push(id, ContextGroup::Instructions, label, detail, estimate_tokens_of(&text), false)
            && !files.is_empty()
        {
            file_messages.push(text);
        }
    }

    for &name in BuiltinToolName::ALL {
        let tools::BuiltinToolGroup::Static { interactive_only } = tools::tool_group(name) else {
            continue;
        };
        if interactive_only && !interactive_ui {
            continue;
        }
        let StaticToolMeta { module_id, detail, locked } = static_tool_meta(name);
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
    let skill_tokens = estimate_tokens_of(&skill_prompt)
        + estimate_tool_tokens([&tools::tool_schema(BuiltinToolName::Skill)]);
    let skill_detail = if skill_prompt.is_empty() {
        "没有可公布给模型的技能".to_string()
    } else {
        skills.model_skills().map(|skill| skill.name.as_str()).collect::<Vec<_>>().join("、")
    };
    if collector.push(
        SKILLS_MODULE_ID,
        ContextGroup::Skills,
        "Skills",
        skill_detail,
        if skill_prompt.is_empty() { 0 } else { skill_tokens },
        false,
    ) && !skill_prompt.is_empty()
    {
        collector.developer.push(skill_prompt);
        registry.set_skills(Arc::new(skills));
    }

    if let Some(error) = mcp.error {
        collector.developer.push(format!("Unavailable MCP configuration:\n{error}"));
    }
    let mut proxy_accounted = false;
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
                if !proxy_accounted {
                    proxy_accounted = true;
                    if let Some(module) = collector.modules.last_mut() {
                        module.tokens += mcp_proxy_tokens();
                    }
                }
                registry.add_mcp_server(server.id, server.tools);
            }
        }
    }

    let today_utc = app_core::today_utc();
    let core_system = assemble_developer_instructions(&registry);
    let environment = assemble_environment_section(cwd, &today_utc);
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
    Assembly {
        messages,
        registry,
        modules: collector.modules,
    }
}

pub(crate) async fn load(
    cwd: &Path,
    config: &AgentConfig,
    preloaded_instructions: Option<Vec<InstructionFile>>,
    models: Arc<model::ModelConfigManager>,
    mcp: &mcp::McpManager,
    context_window: Option<u64>,
    cancellation: &CancellationToken,
) -> super::Result<Assembly> {
    if cancellation.is_cancelled() {
        return Err(AgentError::Aborted);
    }
    let discover_cwd = cwd.to_path_buf();
    let home = config.instruction_home.clone();
    let (instructions, skills, web) = tokio::task::spawn_blocking(move || {
        let instructions = match preloaded_instructions {
            Some(files) => files,
            None => app_core::load_agent_instructions(&discover_cwd, &home).map_err(std::io::Error::other)?,
        };
        let skills = SkillCatalog::discover(&discover_cwd, &home);
        for diagnostic in &skills.diagnostics {
            tracing::warn!(%diagnostic, "skill discovery diagnostic");
        }
        let web = models.web_search_access().map(Arc::new);
        Ok::<_, std::io::Error>((instructions, skills, web))
    })
    .await
    .expect("skill discovery completes while the runtime is running")?;
    if cancellation.is_cancelled() {
        return Err(AgentError::Aborted);
    }
    let skipped_servers: Vec<String> = config
        .disabled_modules
        .iter()
        .filter_map(|id| id.strip_prefix(MCP_PREFIX))
        .map(str::to_owned)
        .collect();
    let discovered = mcp.discover(cwd, cancellation, &skipped_servers).await;
    if cancellation.is_cancelled() {
        return Err(AgentError::Aborted);
    }
    Ok(assemble(ModuleInputs {
        cwd: &app_core::display_path(cwd),
        instructions,
        skills,
        mcp: discovered,
        web,
        context_window,
        interactive_ui: config.interactive_ui,
        disabled: &config.disabled_modules,
    }))
}

pub async fn inspect(
    cwd: &Path,
    config: &AgentConfig,
    models: Arc<model::ModelConfigManager>,
    mcp: &mcp::McpManager,
    context_window: Option<u64>,
    cancellation: &CancellationToken,
) -> std::result::Result<Vec<ContextModule>, AgentError> {
    Ok(load(cwd, config, None, models, mcp, context_window, cancellation).await?.modules)
}

pub fn preview(
    cwd: &str,
    instructions: Vec<InstructionFile>,
    skills: SkillCatalog,
    servers: Vec<protocol::McpServerState>,
    web: Option<Arc<model::WebSearchAccess>>,
    interactive_ui: bool,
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
    let file_tools: Vec<&str> = [
        BuiltinToolName::Read,
        BuiltinToolName::Edit,
        BuiltinToolName::Write,
    ]
    .into_iter()
    .filter(|&tool| registry.is_enabled(tool))
    .map(BuiltinToolName::as_str)
    .collect();
    let search_tools: Vec<&str> = [BuiltinToolName::Grep, BuiltinToolName::Glob]
        .into_iter()
        .filter(|&tool| registry.is_enabled(tool))
        .map(BuiltinToolName::as_str)
        .collect();
    let mut routing = Vec::new();
    if !file_tools.is_empty() {
        routing.push(format!(
            "Prefer {} for file inspection and edits (preserves CRLF/BOM, runs in parallel)",
            file_tools.join("/")
        ));
    }
    if !search_tools.is_empty() {
        let prefix = if routing.is_empty() { "Prefer " } else { "and " };
        routing.push(format!("{prefix}{} for search", search_tools.join("/")));
    }
    if !routing.is_empty() {
        let tail = if registry.is_enabled(BuiltinToolName::CodeExec) {
            "; use bash for commands and tests, and code_exec for multi-step JS orchestration."
        } else {
            "; use bash for commands and tests."
        };
        let _ = write!(out, "\n- {}{tail}", routing.join(" "));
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
