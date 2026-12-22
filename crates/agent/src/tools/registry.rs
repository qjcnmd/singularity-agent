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
use tokio_util::sync::CancellationToken;

use super::bash;
use super::code_exec;
use super::edit;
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

#[derive(Debug, Default)]
pub(crate) enum ToolOutcomeMeta {
    #[default]
    Plain,
    Read(protocol::ReadSource),
    Edited(protocol::DiffStats),
    Written {
        file_created: bool,
        diff_stats: protocol::DiffStats,
    },
    Background,
}

#[derive(Debug)]
enum ToolOutcome {
    Ok(ToolOutcomeMeta),
    Error,
}

#[derive(Debug, Default)]
struct ToolClearingMeta {
    spill_path: Option<String>,
    bash_status: Option<crate::session::BashStatus>,
    task_header: Option<String>,
}

#[derive(Debug)]
pub(crate) struct ToolExecution {
    content: String,
    display: Option<Box<ToolDisplay>>,
    clearing: Option<Box<ToolClearingMeta>>,
    images: Vec<crate::image::InputImage>,
    outcome: ToolOutcome,
    duration_ms: Option<u64>,
    invalidate_prefix: bool,
}

#[derive(Debug)]
pub(crate) struct ToolDisplay {
    pub output: String,
    pub background_task_id: Option<String>,
}

impl ToolExecution {
    pub(crate) fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            display: None,
            clearing: None,
            images: Vec::new(),
            outcome: ToolOutcome::Ok(ToolOutcomeMeta::Plain),
            duration_ms: None,
            invalidate_prefix: false,
        }
    }

    pub(crate) fn error(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            display: None,
            clearing: None,
            images: Vec::new(),
            outcome: ToolOutcome::Error,
            duration_ms: None,
            invalidate_prefix: false,
        }
    }

    pub(crate) fn with_display(mut self, display: ToolDisplay) -> Self {
        self.display = Some(Box::new(display));
        self
    }

    pub(crate) fn with_spill_path(mut self, spill_path: Option<String>) -> Self {
        self.set_spill_path(spill_path);
        self
    }

    pub(crate) fn set_spill_path(&mut self, spill_path: Option<String>) {
        if let Some(path) = spill_path {
            self.clearing.get_or_insert_with(Default::default).spill_path = Some(path);
        }
    }

    pub(crate) fn with_bash_status(mut self, status: crate::session::BashStatus) -> Self {
        self.clearing.get_or_insert_with(Default::default).bash_status = Some(status);
        self
    }

    pub(crate) fn with_task_header(mut self, header: String) -> Self {
        self.clearing.get_or_insert_with(Default::default).task_header = Some(header);
        self
    }

    fn with_outcome_meta(mut self, meta: ToolOutcomeMeta) -> Self {
        if !self.is_error() {
            self.outcome = ToolOutcome::Ok(meta);
        }
        self
    }

    pub(crate) fn with_read_source(self, source: protocol::ReadSource) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Read(source))
    }

    pub(crate) fn with_diff_stats(self, diff_stats: protocol::DiffStats) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Edited(diff_stats))
    }

    pub(crate) fn with_write_outcome(self, file_created: bool, diff_stats: protocol::DiffStats) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Written { file_created, diff_stats })
    }

    pub(crate) fn with_background_yield(self) -> Self {
        self.with_outcome_meta(ToolOutcomeMeta::Background)
    }

    pub(crate) fn mark_error(&mut self) {
        self.outcome = ToolOutcome::Error;
    }

    pub(crate) fn mark_invalidate_prefix(&mut self) {
        self.invalidate_prefix = true;
    }

    pub(crate) fn should_invalidate_prefix(&self) -> bool {
        self.invalidate_prefix
    }

    pub(crate) fn set_duration_ms(&mut self, duration_ms: u64) {
        self.duration_ms = Some(duration_ms);
    }

    pub(crate) fn push_image(&mut self, image: crate::image::InputImage) {
        self.images.push(image);
    }

    pub(crate) fn append_content(&mut self, suffix: &str) {
        self.content.push_str(suffix);
    }

    pub(crate) fn replace_content(&mut self, content: String) {
        self.content = content;
    }

    pub(crate) fn content(&self) -> &str {
        &self.content
    }

    pub(crate) fn display(&self) -> Option<&ToolDisplay> {
        self.display.as_deref()
    }

    pub(crate) fn into_display_or_content(self) -> String {
        self.display.map_or(self.content, |display| display.output)
    }

    pub(crate) fn images(&self) -> &[crate::image::InputImage] {
        &self.images
    }

    pub(crate) fn take_images(&mut self) -> Vec<crate::image::InputImage> {
        std::mem::take(&mut self.images)
    }

    pub(crate) fn is_error(&self) -> bool {
        matches!(self.outcome, ToolOutcome::Error)
    }

    pub(crate) fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    pub(crate) fn spill_path(&self) -> Option<&str> {
        self.clearing.as_deref().and_then(|meta| meta.spill_path.as_deref())
    }

    pub(crate) fn bash_status(&self) -> Option<crate::session::BashStatus> {
        self.clearing.as_deref().and_then(|meta| meta.bash_status)
    }

    pub(crate) fn task_header(&self) -> Option<&str> {
        self.clearing.as_deref().and_then(|meta| meta.task_header.as_deref())
    }

    pub(crate) fn read_source(&self) -> Option<protocol::ReadSource> {
        match self.outcome {
            ToolOutcome::Ok(ToolOutcomeMeta::Read(source)) => Some(source),
            _ => None,
        }
    }

    pub(crate) fn file_created(&self) -> Option<bool> {
        match self.outcome {
            ToolOutcome::Ok(ToolOutcomeMeta::Written { file_created, .. }) => Some(file_created),
            _ => None,
        }
    }

    pub(crate) fn diff_stats(&self) -> Option<protocol::DiffStats> {
        match self.outcome {
            ToolOutcome::Ok(
                ToolOutcomeMeta::Edited(diff_stats) | ToolOutcomeMeta::Written { diff_stats, .. },
            ) => Some(diff_stats),
            _ => None,
        }
    }

    pub(crate) fn yielded_to_background(&self) -> bool {
        matches!(self.outcome, ToolOutcome::Ok(ToolOutcomeMeta::Background))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputBudget {
    Model,
    Sandbox { max_bytes: usize },
}

#[derive(Clone)]
pub(crate) struct ToolContext {
    pub cwd: std::path::PathBuf,
    pub output_directory: std::path::PathBuf,
    pub output_budget: OutputBudget,
    pub signal: CancellationToken,
    pub bash_tasks: Arc<bash::BashTasks>,
    pub file_reads: Arc<super::FileReadTracker>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolConcurrency {
    Parallel,
    PathRead(String),
    WorkspaceRead,
    PathWrite(String),
    Serial,
    GlobalBarrier,
}

impl ToolConcurrency {
    pub(crate) const fn is_read_only(&self) -> bool {
        matches!(self, Self::Parallel | Self::PathRead(_) | Self::WorkspaceRead)
    }

    pub(crate) fn is_compatible_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::GlobalBarrier, _) | (_, Self::GlobalBarrier) => false,
            (Self::Parallel, _) | (_, Self::Parallel) => true,
            (Self::Serial, Self::Serial) => false,
            (Self::Serial, _) | (_, Self::Serial) => true,
            (Self::PathWrite(pa), Self::PathWrite(pb)) => pa != pb,
            (Self::PathWrite(pw), Self::PathRead(pr)) | (Self::PathRead(pr), Self::PathWrite(pw)) => pw != pr,
            (Self::PathWrite(_), Self::WorkspaceRead) | (Self::WorkspaceRead, Self::PathWrite(_)) => false,
            (Self::PathRead(_) | Self::WorkspaceRead, Self::PathRead(_) | Self::WorkspaceRead) => true,
        }
    }
}

fn normalized_joined_path_key(joined: &Path) -> String {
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
    McpSchema(Vec<McpTool>),
    Mcp(McpTool, serde_json::Map<String, Value>),
    WebSearch(web::WebSearchArgs, Arc<model::WebSearchAccess>),
    WebFetch(web::WebFetchArgs, Arc<model::WebSearchAccess>),
}

enum BlockingTool {
    Read(read::ReadArgs),
    Grep(grep::GrepArgs),
    Glob(glob::GlobArgs),
    Skill(skill::SkillArgs, Arc<SkillCatalog>),
    McpSchema(Vec<McpTool>),
}

impl DispatchedTool {
    pub(crate) fn concurrency(&self, cwd: &Path) -> ToolConcurrency {
        match self {
            Self::Control(_) => ToolConcurrency::GlobalBarrier,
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

pub(crate) fn tool_schema(tool: BuiltinToolName) -> ToolDefinition {
    match tool {
        BuiltinToolName::Bash => bash::spec(),
        BuiltinToolName::CodeExec => code_exec::spec(),
        BuiltinToolName::Read => read::spec(),
        BuiltinToolName::Grep => grep::spec(),
        BuiltinToolName::Glob => glob::spec(),
        BuiltinToolName::Edit => edit::spec(),
        BuiltinToolName::Write => write::spec(),
        BuiltinToolName::Todo => todo::spec(),
        BuiltinToolName::AskUserQuestion => super::question::spec(),
        BuiltinToolName::Skill => skill::spec(),
        BuiltinToolName::WebSearch => web::search_spec(),
        BuiltinToolName::WebFetch => web::fetch_spec(),
        BuiltinToolName::McpSchema => mcp::schema_spec(),
        BuiltinToolName::McpCall => mcp::call_spec(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StaticToolMeta {
    pub module_id: &'static str,
    pub detail: &'static str,
    pub locked: bool,
    pub interactive_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinToolGroup {
    Static(StaticToolMeta),
    Web,
    Skills,
    Mcp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BuiltinToolPolicy {
    pub group: BuiltinToolGroup,
    pub scriptable: bool,
}

pub(crate) const fn tool_policy(tool: BuiltinToolName) -> BuiltinToolPolicy {
    match tool {
        BuiltinToolName::Bash => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "bash",
                detail: "在工作目录执行命令与管理后台任务",
                locked: true,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::CodeExec => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "code-exec",
                detail: "在 QuickJS 沙箱中自由编排多工具串并行调用",
                locked: false,
                interactive_only: false,
            }),
            scriptable: false,
        },
        BuiltinToolName::Read => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "read",
                detail: "读取文本、图片或目录",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Grep => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "grep",
                detail: "在工作区搜索文件内容",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Glob => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "glob",
                detail: "按通配符查找工作区文件",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Edit => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "edit",
                detail: "精确替换文本文件内容",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Write => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "write",
                detail: "创建或覆盖写入文本文件",
                locked: false,
                interactive_only: false,
            }),
            scriptable: true,
        },
        BuiltinToolName::Todo => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "todo",
                detail: "管理多步骤任务待办清单",
                locked: false,
                interactive_only: true,
            }),
            scriptable: false,
        },
        BuiltinToolName::AskUserQuestion => BuiltinToolPolicy {
            group: BuiltinToolGroup::Static(StaticToolMeta {
                module_id: "ask-user-question",
                detail: "向用户提问",
                locked: false,
                interactive_only: true,
            }),
            scriptable: false,
        },
        BuiltinToolName::WebSearch | BuiltinToolName::WebFetch => BuiltinToolPolicy {
            group: BuiltinToolGroup::Web,
            scriptable: true,
        },
        BuiltinToolName::Skill => BuiltinToolPolicy {
            group: BuiltinToolGroup::Skills,
            scriptable: false,
        },
        BuiltinToolName::McpSchema | BuiltinToolName::McpCall => BuiltinToolPolicy {
            group: BuiltinToolGroup::Mcp,
            scriptable: true,
        },
    }
}

#[derive(Default, Clone)]
pub(crate) struct ToolRegistrySnapshot {
    enabled_static: BTreeSet<BuiltinToolName>,
    mcp_servers: BTreeMap<String, Vec<McpTool>>,
    skills: Option<Arc<SkillCatalog>>,
    web: Option<Arc<model::WebSearchAccess>>,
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
            self.mcp_servers.insert(server_id, tools);
        }
    }

    pub(crate) fn is_enabled(&self, tool: BuiltinToolName) -> bool {
        match tool_policy(tool).group {
            BuiltinToolGroup::Static(_) => self.enabled_static.contains(&tool),
            BuiltinToolGroup::Skills => self.skills.is_some(),
            BuiltinToolGroup::Web => self.web.is_some(),
            BuiltinToolGroup::Mcp => !self.mcp_servers.is_empty(),
        }
    }

    pub(crate) fn provider_schemas(&self) -> Vec<ToolDefinition> {
        BuiltinToolName::ALL
            .iter()
            .copied()
            .filter(|&tool| self.is_enabled(tool))
            .map(tool_schema)
            .collect()
    }

    /// Returns canonical names of all tools enabled in this snapshot.
    /// For `code_exec`, the sandbox runs against a pre-filtered `script_snapshot()`, so JS exposure
    /// and `__invoke_tool` execution automatically share the exact same admission set.
    pub(super) fn enabled_tool_names(&self) -> Vec<&'static str> {
        BuiltinToolName::ALL
            .iter()
            .copied()
            .filter(|&tool| self.is_enabled(tool))
            .map(BuiltinToolName::as_str)
            .collect()
    }

    fn script_snapshot(&self) -> Self {
        let mut inner = Self::default();
        for &tool in BuiltinToolName::ALL {
            let policy = tool_policy(tool);
            if !policy.scriptable || !self.is_enabled(tool) {
                continue;
            }
            match policy.group {
                BuiltinToolGroup::Static(_) => {
                    inner.enabled_static.insert(tool);
                }
                BuiltinToolGroup::Web => {
                    inner.web = self.web.clone();
                }
                BuiltinToolGroup::Skills => {
                    inner.skills = self.skills.clone();
                }
                BuiltinToolGroup::Mcp => {
                    inner.mcp_servers = self.mcp_servers.clone();
                }
            }
        }
        inner
    }

    pub(crate) fn preflight(&self, name: &str, args: &Value) -> Result<DispatchedTool, ToolExecution> {
        let unknown = || error_result(format!("tool execution failed: unknown tool: {name}"));
        let tool_name = BuiltinToolName::from_name(name).ok_or_else(unknown)?;
        if !self.is_enabled(tool_name) {
            return Err(unknown());
        }
        match tool_name {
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
                let tools = mcp::lookup_tools(&self.mcp_servers, &args.server, &args.tools)?;
                Ok(DispatchedTool::Worker(WorkerTool::McpSchema(tools)))
            }
            BuiltinToolName::McpCall => {
                let args: mcp::McpCallArgs = deserialize_args_or_error(args)?;
                let tool = mcp::lookup_tool(&self.mcp_servers, &args.server, &args.tool)?;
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
