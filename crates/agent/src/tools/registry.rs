use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ::mcp::McpTool;
use app_core::skills::SkillCatalog;
use model::ToolDefinition;
use protocol::BuiltinToolName;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::bash;
use super::code_exec;
use super::edit;
pub(crate) use super::execution::{OutputBudget, ToolConcurrency, ToolContext, ToolDisplay, ToolExecution};
use super::glob;
use super::grep;
use super::mcp;
use super::read;
use super::skill;
use super::todo;
use super::web;
use super::write;

pub(crate) const DEFAULT_MAX_LINES: usize = 2000;
pub(crate) const DEFAULT_MAX_BYTES: usize = 50 * 1024;
pub(crate) const SANDBOX_INNER_MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const COMMAND_MAX_LINES: usize = 1000;
pub(crate) const COMMAND_MAX_BYTES: usize = 24 * 1024;
pub(crate) const COMMAND_MODEL_MAX_LINES: usize = 1000;
pub(crate) const COMMAND_MODEL_MAX_BYTES: usize = 24 * 1024;
pub(crate) const WEB_MAX_LINES: usize = 800;
pub(crate) const WEB_MAX_BYTES: usize = 32 * 1024;

pub(crate) const fn default_max_kb() -> usize {
    DEFAULT_MAX_BYTES / 1024
}

pub(crate) fn default_cap_summary() -> String {
    format!("{DEFAULT_MAX_LINES} lines or {}KB", default_max_kb())
}

pub(crate) fn command_cap_summary() -> String {
    format!("{COMMAND_MODEL_MAX_LINES} lines or {}KB", COMMAND_MODEL_MAX_BYTES / 1024)
}

pub(super) fn normalized_joined_path_key(joined: &Path) -> String {
    if let Ok(canonical) = joined.canonicalize() {
        return app_core::workspace_key(&canonical);
    }
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut probe = normalized.as_path();
    while let Some(parent) = probe.parent() {
        if let Some(name) = probe.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(canonical_parent) = parent.canonicalize() {
            let mut resolved = canonical_parent;
            for part in tail.into_iter().rev() {
                resolved.push(part);
            }
            return app_core::workspace_key(&resolved);
        }
        probe = parent;
    }
    app_core::workspace_key(&normalized)
}

fn normalized_path_key(cwd: &Path, raw: &str) -> String {
    normalized_joined_path_key(&super::file_ops::resolve_tool_path(cwd, raw))
}

pub(crate) enum DispatchedTool {
    Control(super::question::QuestionArgs),
    Collaboration(BuiltinToolName, Value),
    Worker(WorkerTool),
}

pub(crate) enum WorkerTool {
    Edit(edit::EditArgs),
    Write(write::WriteArgs),
    Read(read::ReadArgs),
    Grep(grep::GrepArgs),
    Glob(glob::GlobArgs),
    Skill(skill::SkillArgs, Arc<SkillCatalog>),
    Todo(todo::TodoArgs),
    Bash(bash::BashCommand),
    CodeExec(code_exec::ValidatedCodeExecArgs, Arc<ToolRegistrySnapshot>),
    McpSchema(mcp::SchemaLookup),
    Mcp(McpTool, serde_json::Map<String, Value>),
    WebSearch(web::WebSearchArgs, Arc<model::WebSearchAccess>),
    WebFetch(web::WebFetchArgs, Arc<model::WebSearchAccess>),
}

enum BlockingTool {
    Read(read::ReadArgs),
    Grep(grep::GrepArgs),
    Glob(glob::GlobArgs),
    Skill(skill::SkillArgs, Arc<SkillCatalog>),
    McpSchema(mcp::SchemaLookup),
}

impl DispatchedTool {
    pub(crate) fn concurrency(&self, cwd: &Path) -> ToolConcurrency {
        match self {
            Self::Control(_) | Self::Collaboration(..) => ToolConcurrency::GlobalBarrier,
            Self::Worker(worker) => worker.concurrency(cwd),
        }
    }
}

impl WorkerTool {
    pub(super) fn concurrency(&self, cwd: &Path) -> ToolConcurrency {
        match self {
            Self::Read(args) => {
                let joined = super::file_ops::resolve_tool_path(cwd, &args.path);
                if joined.is_dir() {
                    ToolConcurrency::WorkspaceRead
                } else {
                    ToolConcurrency::PathRead(normalized_joined_path_key(&joined))
                }
            }
            Self::Edit(args) => ToolConcurrency::PathWrite(normalized_path_key(cwd, &args.path)),
            Self::Write(args) => ToolConcurrency::PathWrite(normalized_path_key(cwd, &args.path)),
            Self::Grep(_) | Self::Glob(_) => ToolConcurrency::WorkspaceRead,
            Self::Todo(_) => ToolConcurrency::Serial,
            Self::Skill(_, _) | Self::McpSchema(_) | Self::WebSearch(_, _) | Self::WebFetch(_, _) => {
                ToolConcurrency::Parallel
            }
            Self::Bash(bash::BashCommand::ListTasks | bash::BashCommand::TaskOutput { .. }) => {
                ToolConcurrency::Parallel
            }
            Self::Mcp(tool, _) if tool.read_only => ToolConcurrency::Parallel,
            Self::Bash(_) | Self::CodeExec(_, _) | Self::Mcp(_, _) => ToolConcurrency::GlobalBarrier,
        }
    }

    pub(crate) async fn execute<F: Future<Output = ()> + Send>(
        self,
        context: ToolContext,
        on_update: impl FnMut(String) -> F + Send,
    ) -> ToolExecution {
        let ToolContext {
            cwd,
            output_directory,
            output_budget,
            signal,
            bash_tasks,
            file_reads,
        } = context;
        let blocking = match self {
            Self::Edit(args) => return Box::pin(edit::execute(args, cwd, file_reads, signal)).await,
            Self::Write(args) => return Box::pin(write::execute(args, cwd, file_reads, signal)).await,
            Self::Todo(args) => return todo::execute(&args),
            Self::Mcp(tool, args) => {
                return Box::pin(mcp::execute(tool, args, output_directory, output_budget, &signal)).await;
            }
            Self::WebSearch(args, access) => {
                return Box::pin(web::execute_search(args, access, output_directory, output_budget, &signal))
                    .await;
            }
            Self::WebFetch(args, access) => {
                return Box::pin(web::execute_fetch(args, access, output_directory, output_budget, &signal))
                    .await;
            }
            Self::Bash(args) => {
                return Box::pin(bash_tasks.execute(
                    args,
                    cwd,
                    output_directory,
                    output_budget,
                    signal,
                    on_update,
                ))
                .await;
            }
            Self::CodeExec(args, registry) => {
                let inner_ctx = ToolContext {
                    cwd,
                    output_directory,
                    output_budget,
                    signal,
                    bash_tasks,
                    file_reads,
                };
                return Box::pin(code_exec::execute(args, registry, inner_ctx, on_update)).await;
            }
            Self::Read(args) => BlockingTool::Read(args),
            Self::Grep(args) => BlockingTool::Grep(args),
            Self::Glob(args) => BlockingTool::Glob(args),
            Self::Skill(args, catalog) => BlockingTool::Skill(args, catalog),
            Self::McpSchema(tools) => BlockingTool::McpSchema(tools),
        };
        tokio::task::spawn_blocking(move || match blocking {
            BlockingTool::Read(args) => read::execute(&args, &cwd, &file_reads, output_budget, &signal),
            BlockingTool::Grep(args) => grep::execute(&args, &cwd, output_budget, &signal),
            BlockingTool::Glob(args) => glob::execute(&args, &cwd, output_budget, &signal),
            BlockingTool::Skill(args, catalog) => skill::execute(&args, &catalog),
            BlockingTool::McpSchema(tools) => mcp::execute_schema(&tools, &output_directory, output_budget),
        })
        .await
        .expect("tool worker completes while the runtime is running")
    }
}

pub(crate) const ABORTED_MESSAGE: &str = "Operation aborted";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StaticToolMeta {
    pub module_id: &'static str,
    pub detail: &'static str,
    pub locked: bool,
    pub interactive_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinToolGroup {
    Collaboration,
    Static(StaticToolMeta),
    Web,
    Skills,
    Mcp,
}

pub(crate) struct BuiltinToolPolicy {
    schema: Option<fn() -> ToolDefinition>,
    pub group: BuiltinToolGroup,
    pub scriptable: bool,
}

pub(crate) fn tool_schema(tool: BuiltinToolName) -> ToolDefinition {
    tool_policy(tool).schema.expect("static tool schema")()
}

pub(crate) const fn tool_policy(tool: BuiltinToolName) -> BuiltinToolPolicy {
    match tool {
        BuiltinToolName::Subagent
        | BuiltinToolName::ListAgents
        | BuiltinToolName::WaitAgent
        | BuiltinToolName::SendMessage
        | BuiltinToolName::StopAgent => BuiltinToolPolicy {
            schema: None,
            group: BuiltinToolGroup::Collaboration,
            scriptable: false,
        },
        BuiltinToolName::Bash => BuiltinToolPolicy {
            schema: Some(bash::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "bash",
                detail: "在工作目录执行命令与管理后台任务",
                locked: true,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::CodeExec => BuiltinToolPolicy {
            schema: Some(code_exec::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "code-exec",
                detail: "在 QuickJS 沙箱中自由编排多工具串并行调用",
                locked: false,
                interactive_only: false,
            }),
            scriptable: false,
        },
        BuiltinToolName::Read => BuiltinToolPolicy {
            schema: Some(read::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "read",
                detail: "读取文本、图片或目录",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Grep => BuiltinToolPolicy {
            schema: Some(grep::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "grep",
                detail: "在工作区搜索文件内容",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Glob => BuiltinToolPolicy {
            schema: Some(glob::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "glob",
                detail: "按通配符查找工作区文件",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Edit => BuiltinToolPolicy {
            schema: Some(edit::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "edit",
                detail: "精确替换文本文件内容",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Write => BuiltinToolPolicy {
            schema: Some(write::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "write",
                detail: "创建或覆盖写入文本文件",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Todo => BuiltinToolPolicy {
            schema: Some(todo::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "todo",
                detail: "管理多步骤任务待办清单",
                locked: false,
                interactive_only: true,
            }),
            scriptable: false,
        },
        BuiltinToolName::AskUserQuestion => BuiltinToolPolicy {
            schema: Some(super::question::spec),
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "ask-user-question",
                detail: "向用户提问",
                locked: false,
                interactive_only: true,
            }),
            scriptable: false,
        },
        BuiltinToolName::WebSearch => BuiltinToolPolicy {
            schema: Some(web::search_spec),
            group: BuiltinToolGroup::Web,
            scriptable: true,
        },
        BuiltinToolName::WebFetch => BuiltinToolPolicy {
            schema: Some(web::fetch_spec),
            group: BuiltinToolGroup::Web,
            scriptable: true,
        },
        BuiltinToolName::Skill => BuiltinToolPolicy {
            schema: Some(skill::spec),
            group: BuiltinToolGroup::Skills,
            scriptable: false,
        },
        BuiltinToolName::McpSchema => BuiltinToolPolicy {
            schema: Some(mcp::schema_spec),
            group: BuiltinToolGroup::Mcp,
            scriptable: true,
        },
        BuiltinToolName::McpCall => BuiltinToolPolicy {
            schema: Some(mcp::call_spec),
            group: BuiltinToolGroup::Mcp,
            scriptable: true,
        },
    }
}

#[derive(Default, Clone)]
pub(crate) struct ToolRegistrySnapshot {
    pub(crate) collaboration: crate::agent::collaboration::Capabilities,
    enabled_static: BTreeSet<BuiltinToolName>,
    mcp_servers: BTreeMap<String, Arc<[McpTool]>>,
    skills: Option<Arc<SkillCatalog>>,
    web: Option<Arc<model::WebSearchAccess>>,
    script_only: bool,
}

impl ToolRegistrySnapshot {
    pub(crate) fn enable_static(&mut self, tool: BuiltinToolName) {
        let is_static = matches!(tool_policy(tool).group, BuiltinToolGroup::Static(_));
        debug_assert!(is_static, "dynamic tool `{}` cannot be enabled via enable_static", tool.as_str());
        if is_static {
            self.enabled_static.insert(tool);
        }
    }

    pub(crate) fn set_skills(&mut self, catalog: Arc<SkillCatalog>) {
        self.skills = Some(catalog);
    }

    pub(crate) fn set_web(&mut self, access: Arc<model::WebSearchAccess>) {
        self.web = Some(access);
    }

    pub(crate) fn add_mcp_server(&mut self, server_id: String, tools: Vec<McpTool>) {
        if !tools.is_empty() {
            self.mcp_servers.insert(server_id, tools.into());
        }
    }

    fn server_tools(&self, server: &str) -> Result<&Arc<[McpTool]>, ToolExecution> {
        self.mcp_servers
            .get(server)
            .ok_or_else(|| error_result(format!("Unknown MCP server: {server}")))
    }

    pub(crate) fn is_enabled(&self, tool: BuiltinToolName) -> bool {
        let policy = tool_policy(tool);
        if self.script_only && !policy.scriptable {
            return false;
        }
        match policy.group {
            BuiltinToolGroup::Collaboration => self.collaboration.enabled(tool),
            BuiltinToolGroup::Static(_) => self.enabled_static.contains(&tool),
            BuiltinToolGroup::Skills => self.skills.is_some(),
            BuiltinToolGroup::Web => self.web.is_some(),
            BuiltinToolGroup::Mcp => !self.mcp_servers.is_empty(),
        }
    }

    fn enabled_tools(&self) -> impl Iterator<Item = BuiltinToolName> {
        BuiltinToolName::ALL.iter().copied().filter(|&tool| self.is_enabled(tool))
    }

    pub(crate) fn provider_schemas(&self) -> Vec<ToolDefinition> {
        self.enabled_tools()
            .map(|tool| self.collaboration.schema(tool).unwrap_or_else(|| tool_schema(tool)))
            .collect()
    }

    pub(super) fn enabled_tool_names(&self) -> Vec<&'static str> {
        self.enabled_tools().map(BuiltinToolName::as_str).collect()
    }

    fn script_snapshot(&self) -> Self {
        Self { script_only: true, ..self.clone() }
    }

    pub(crate) fn preflight(&self, name: &str, args: &Value) -> Result<DispatchedTool, ToolExecution> {
        let unknown = || error_result(format!("tool execution failed: unknown tool: {name}"));
        let tool_name = BuiltinToolName::from_name(name).ok_or_else(unknown)?;
        if !self.is_enabled(tool_name) {
            return Err(unknown());
        }
        match tool_name {
            BuiltinToolName::Subagent
            | BuiltinToolName::ListAgents
            | BuiltinToolName::WaitAgent
            | BuiltinToolName::SendMessage
            | BuiltinToolName::StopAgent => Ok(DispatchedTool::Collaboration(tool_name, args.clone())),
            BuiltinToolName::Bash => deserialize_args_or_error::<bash::BashArgs>(args)?
                .validate()
                .map(|args| DispatchedTool::Worker(WorkerTool::Bash(args))),
            BuiltinToolName::CodeExec => {
                let parsed = deserialize_args_or_error::<code_exec::CodeExecArgs>(args)?.validate()?;
                Ok(DispatchedTool::Worker(WorkerTool::CodeExec(parsed, Arc::new(self.script_snapshot()))))
            }
            BuiltinToolName::Read => {
                deserialize_args_or_error(args).map(|args| DispatchedTool::Worker(WorkerTool::Read(args)))
            }
            BuiltinToolName::Grep => deserialize_args_or_error::<grep::GrepArgs>(args)?
                .validate()
                .map(|args| DispatchedTool::Worker(WorkerTool::Grep(args))),
            BuiltinToolName::Glob => deserialize_args_or_error::<glob::GlobArgs>(args)?
                .validate()
                .map(|args| DispatchedTool::Worker(WorkerTool::Glob(args))),
            BuiltinToolName::Edit => {
                deserialize_args_or_error(args).map(|args| DispatchedTool::Worker(WorkerTool::Edit(args)))
            }
            BuiltinToolName::Write => {
                deserialize_args_or_error(args).map(|args| DispatchedTool::Worker(WorkerTool::Write(args)))
            }
            BuiltinToolName::Todo => deserialize_args_or_error::<todo::TodoArgs>(args)?
                .validate()
                .map(|args| DispatchedTool::Worker(WorkerTool::Todo(args))),
            BuiltinToolName::AskUserQuestion => {
                deserialize_args_or_error::<super::question::QuestionArgs>(args)?
                    .validate()
                    .map(DispatchedTool::Control)
            }
            BuiltinToolName::Skill => {
                let catalog = self.skills.as_ref().ok_or_else(unknown)?;
                deserialize_args_or_error(args)
                    .map(|args| DispatchedTool::Worker(WorkerTool::Skill(args, Arc::clone(catalog))))
            }
            BuiltinToolName::WebSearch => {
                let access = self.web.as_ref().ok_or_else(unknown)?;
                deserialize_args_or_error::<web::WebSearchArgs>(args)?
                    .validate()
                    .map(|args| DispatchedTool::Worker(WorkerTool::WebSearch(args, Arc::clone(access))))
            }
            BuiltinToolName::WebFetch => {
                let access = self.web.as_ref().ok_or_else(unknown)?;
                deserialize_args_or_error::<web::WebFetchArgs>(args)?
                    .validate()
                    .map(|args| DispatchedTool::Worker(WorkerTool::WebFetch(args, Arc::clone(access))))
            }
            BuiltinToolName::McpSchema => {
                let args: mcp::McpSchemaArgs = deserialize_args_or_error(args)?;
                if args.tools.is_empty() {
                    return Err(error_result("tools must contain at least one tool name"));
                }
                let tools = Arc::clone(self.server_tools(&args.server)?);
                Ok(DispatchedTool::Worker(WorkerTool::McpSchema(mcp::SchemaLookup { tools, args })))
            }
            BuiltinToolName::McpCall => {
                let args: mcp::McpCallArgs = deserialize_args_or_error(args)?;
                let tools = self.server_tools(&args.server)?;
                let tool = mcp::lookup_tool(tools, &args.server, &args.tool).map_err(error_result)?;
                Ok(DispatchedTool::Worker(WorkerTool::Mcp(tool.clone(), args.arguments)))
            }
        }
    }
}

pub(crate) fn error_result(message: impl Into<String>) -> ToolExecution {
    ToolExecution::error(message)
}

pub(crate) fn deserialize_args_or_error<T: DeserializeOwned>(args: &Value) -> Result<T, ToolExecution> {
    if let Value::String(raw) = args
        && let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(raw)
    {
        return T::deserialize(&parsed)
            .map_err(|error| error_result(format!("invalid tool arguments: {error}")));
    }
    T::deserialize(args).map_err(|error| error_result(format!("invalid tool arguments: {error}")))
}

pub(crate) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Ok(<Option<T> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}
