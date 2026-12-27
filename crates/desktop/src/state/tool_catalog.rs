use protocol::{BuiltinToolName, ToolResult, UserQuestionAnswer};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionPromptItem {
    pub id: String,
    pub question: String,
}

pub fn parse_question_args(args: &Value) -> Vec<QuestionPromptItem> {
    let Some(raw) = args.as_object().and_then(|m| m.get("questions")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in raw {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if let (Some(id), Some(question)) =
            (obj.get("id").and_then(Value::as_str), obj.get("question").and_then(Value::as_str))
        {
            items.push(QuestionPromptItem {
                id: id.to_owned(),
                question: question.to_owned(),
            });
        }
    }
    items
}

pub fn parse_question_answers(output: &str) -> Option<Vec<UserQuestionAnswer>> {
    #[derive(serde::Deserialize)]
    struct AnswersPayload {
        answers: Vec<UserQuestionAnswer>,
    }
    serde_json::from_str::<AnswersPayload>(output).ok().map(|payload| payload.answers)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolIconKind {
    Terminal,
    File,
    Edit,
    Search,
    Web,
    Skill,
    Subagent,
    Todo,
    Mcp,
    Question,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolActivityCategory {
    Ask,
    Edit,
    Read,
    Bash,
    Web,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialToolOutput {
    Command,
    Question,
    Todo,
}

#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat independent UI/persisted flags; nesting adds indirection"
)]
pub struct ToolSpec {
    pub title: Option<&'static str>,
    pub icon: ToolIconKind,
    pub activity_category: ToolActivityCategory,
    pub mutates_workspace: bool,
    pub file_arg: bool,
    pub openable_file: bool,
    pub diff_output: bool,
    pub background: bool,
    pub tracks_live_tasks: bool,
    pub special_output: Option<SpecialToolOutput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileAction {
    Open,
    Diff,
}

impl ToolSpec {
    fn new(title: Option<&'static str>, icon: ToolIconKind, activity_category: ToolActivityCategory) -> Self {
        Self {
            title,
            icon,
            activity_category,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            special_output: None,
            mutates_workspace: false,
            tracks_live_tasks: false,
        }
    }

    fn with_file(mut self, action: FileAction) -> Self {
        self.file_arg = true;
        self.openable_file = action == FileAction::Open;
        self.diff_output = action == FileAction::Diff;
        self
    }
}

pub fn first_line(text: &str) -> String {
    text.lines().next().map_or_else(String::new, |l| l.trim().to_owned())
}

fn text_field(input: &Map<String, Value>, field: &str) -> Option<String> {
    input.get(field).and_then(Value::as_str).map(str::to_owned)
}

fn trim_text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map_or_else(String::new, |s| s.trim().to_owned())
}

fn join_pair(left: String, right: String, sep: &str) -> Option<String> {
    match (left.is_empty(), right.is_empty()) {
        (false, false) => Some(format!("{left}{sep}{right}")),
        (false, true) => Some(left),
        (true, false) => Some(right),
        (true, true) => None,
    }
}

fn scoped_arg(main: String, scope: String) -> Option<String> {
    match (main.is_empty(), scope.is_empty()) {
        (false, false) => Some(format!("{main} ({scope})")),
        (false, true) => Some(main),
        (true, false) => Some(scope),
        (true, true) => None,
    }
}

pub fn get_tool_spec(name: &str) -> Option<ToolSpec> {
    let builtin = BuiltinToolName::from_name(name)?;
    Some(builtin_tool_spec(builtin))
}

pub fn builtin_tool_spec(name: BuiltinToolName) -> ToolSpec {
    use ToolActivityCategory as Activity;
    use ToolIconKind as Icon;

    match name {
        BuiltinToolName::Bash => ToolSpec {
            mutates_workspace: true,
            background: true,
            tracks_live_tasks: true,
            special_output: Some(SpecialToolOutput::Command),
            ..ToolSpec::new(Some("运行命令"), Icon::Terminal, Activity::Bash)
        },
        BuiltinToolName::CodeExec => ToolSpec {
            mutates_workspace: true,
            special_output: Some(SpecialToolOutput::Command),
            ..ToolSpec::new(Some("编排脚本"), Icon::Terminal, Activity::Bash)
        },
        BuiltinToolName::Read => {
            ToolSpec::new(Some("读取文件"), Icon::File, Activity::Read).with_file(FileAction::Open)
        }
        BuiltinToolName::Grep => ToolSpec::new(Some("搜索内容"), Icon::Search, Activity::Read),
        BuiltinToolName::Glob => ToolSpec::new(Some("查找文件"), Icon::Search, Activity::Read),
        BuiltinToolName::Edit => ToolSpec {
            mutates_workspace: true,
            ..ToolSpec::new(Some("编辑文件"), Icon::Edit, Activity::Edit).with_file(FileAction::Diff)
        },
        BuiltinToolName::Write => ToolSpec {
            mutates_workspace: true,
            ..ToolSpec::new(Some("写入文件"), Icon::Edit, Activity::Edit).with_file(FileAction::Diff)
        },
        BuiltinToolName::WebSearch => ToolSpec::new(Some("联网搜索"), Icon::Web, Activity::Web),
        BuiltinToolName::WebFetch => ToolSpec::new(Some("读取网页"), Icon::Web, Activity::Web),
        BuiltinToolName::Skill => ToolSpec::new(Some("读取技能"), Icon::Skill, Activity::Other),
        BuiltinToolName::Todo => ToolSpec {
            special_output: Some(SpecialToolOutput::Todo),
            ..ToolSpec::new(Some("待办"), Icon::Todo, Activity::Other)
        },
        BuiltinToolName::AskUserQuestion => ToolSpec {
            special_output: Some(SpecialToolOutput::Question),
            ..ToolSpec::new(Some("询问用户"), Icon::Question, Activity::Ask)
        },
        BuiltinToolName::Subagent => ToolSpec {
            mutates_workspace: true,
            ..ToolSpec::new(Some("委派任务"), Icon::Subagent, Activity::Other)
        },
        BuiltinToolName::SendMessage => ToolSpec::new(Some("发送消息"), Icon::Subagent, Activity::Other),
        BuiltinToolName::ListAgents => ToolSpec::new(Some("查看代理"), Icon::Subagent, Activity::Other),
        BuiltinToolName::WaitAgent => ToolSpec::new(Some("等待代理"), Icon::Subagent, Activity::Other),
        BuiltinToolName::StopAgent => ToolSpec::new(Some("停止代理"), Icon::Subagent, Activity::Other),
        BuiltinToolName::McpSchema => ToolSpec::new(None, Icon::Mcp, Activity::Other),
        BuiltinToolName::McpCall => ToolSpec {
            mutates_workspace: true,
            ..ToolSpec::new(None, Icon::Mcp, Activity::Other)
        },
    }
}

pub fn tool_argument(name: &str, args: &Value) -> Option<String> {
    let builtin = BuiltinToolName::from_name(name)?;
    let input = args.as_object()?;
    match builtin {
        BuiltinToolName::Bash => text_field(input, "command"),
        BuiltinToolName::CodeExec => text_field(input, "code"),
        BuiltinToolName::Read | BuiltinToolName::Edit | BuiltinToolName::Write => text_field(input, "path"),
        BuiltinToolName::Grep => {
            let scope = [trim_text(input.get("path")), trim_text(input.get("glob"))]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            scoped_arg(trim_text(input.get("pattern")), scope)
        }
        BuiltinToolName::Glob => scoped_arg(trim_text(input.get("pattern")), trim_text(input.get("path"))),
        BuiltinToolName::WebSearch => text_field(input, "query"),
        BuiltinToolName::WebFetch => text_field(input, "url"),
        BuiltinToolName::Skill => text_field(input, "name"),
        BuiltinToolName::McpSchema => {
            let tools = input
                .get("tools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|v| trim_text(Some(v)))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            join_pair(trim_text(input.get("server")), tools, " / ")
        }
        BuiltinToolName::McpCall => {
            join_pair(trim_text(input.get("server")), trim_text(input.get("tool")), " / ")
        }
        BuiltinToolName::Subagent => {
            text_field(input, "description").or_else(|| text_field(input, "agent_id"))
        }
        BuiltinToolName::SendMessage | BuiltinToolName::StopAgent => text_field(input, "agent_id"),
        BuiltinToolName::Todo
        | BuiltinToolName::AskUserQuestion
        | BuiltinToolName::ListAgents
        | BuiltinToolName::WaitAgent => None,
    }
}

pub fn tool_summary(name: &str, args: &Value) -> Option<String> {
    let builtin = BuiltinToolName::from_name(name)?;
    let input = args.as_object()?;
    match builtin {
        BuiltinToolName::Bash => {
            let description = trim_text(input.get("description"));
            let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
            let task_action = trim_text(input.get("task_action"));
            let chosen = if !description.is_empty() {
                description.as_str()
            } else if !command.is_empty() {
                command
            } else {
                task_action.as_str()
            };
            Some(first_line(chosen))
        }
        BuiltinToolName::CodeExec => input.get("code").and_then(Value::as_str).map(first_line),
        BuiltinToolName::Todo => None,
        BuiltinToolName::AskUserQuestion => input
            .get("questions")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("question"))
            .and_then(Value::as_str)
            .map(first_line),
        BuiltinToolName::Read
        | BuiltinToolName::Subagent
        | BuiltinToolName::SendMessage
        | BuiltinToolName::ListAgents
        | BuiltinToolName::WaitAgent
        | BuiltinToolName::StopAgent
        | BuiltinToolName::Grep
        | BuiltinToolName::Glob
        | BuiltinToolName::Edit
        | BuiltinToolName::Write
        | BuiltinToolName::Skill
        | BuiltinToolName::WebSearch
        | BuiltinToolName::WebFetch
        | BuiltinToolName::McpSchema
        | BuiltinToolName::McpCall => None,
    }
}

pub fn tool_step_summary(
    name: &str,
    args: &Value,
    argument: Option<&str>,
    result: Option<&ToolResult>,
) -> String {
    tool_summary(name, args)
        .or_else(|| argument.map(first_line))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            result
                .filter(|r| r.is_error || name != BuiltinToolName::WaitAgent.as_str())
                .map(|r| first_line(&r.output))
        })
        .unwrap_or_default()
}

pub fn tool_tracks_live_tasks(name: &str) -> bool {
    get_tool_spec(name).is_some_and(|spec| spec.tracks_live_tasks)
}

pub fn is_mutating_tool(name: &str) -> bool {
    get_tool_spec(name).is_some_and(|spec| spec.mutates_workspace)
}
