use protocol::{BuiltinToolName, UserQuestionAnswer};
use serde_json::{Map, Value};

use crate::state::todos::{parse_todos, todo_summary};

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
    let parsed: Value = serde_json::from_str(output).ok()?;
    let raw = parsed.as_object()?.get("answers")?.as_array()?;
    let mut answers = Vec::with_capacity(raw.len());
    for entry in raw {
        let obj = entry.as_object()?;
        let id = obj.get("id")?.as_str()?.to_owned();
        let selected_raw = obj.get("selected")?.as_array()?;
        let mut selected = Vec::with_capacity(selected_raw.len());
        for item in selected_raw {
            selected.push(item.as_str()?.to_owned());
        }
        let text = obj.get("text")?.as_str()?.to_owned();
        let skipped = obj.get("skipped")?.as_bool()?;
        answers.push(UserQuestionAnswer { id, selected, text, skipped });
    }
    Some(answers)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolIconKind {
    Terminal,
    File,
    Edit,
    Search,
    Web,
    Skill,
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

pub fn first_line(text: &str) -> String {
    text.lines().next().map_or_else(String::new, |l| l.trim().to_owned())
}

pub fn as_record(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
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
    match name {
        BuiltinToolName::Bash => ToolSpec {
            title: Some("运行命令"),
            icon: ToolIconKind::Terminal,
            activity_category: ToolActivityCategory::Bash,
            mutates_workspace: true,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: true,
            tracks_live_tasks: true,
            special_output: Some(SpecialToolOutput::Command),
        },
        BuiltinToolName::CodeExec => ToolSpec {
            title: Some("编排脚本"),
            icon: ToolIconKind::Terminal,
            activity_category: ToolActivityCategory::Bash,
            mutates_workspace: true,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: Some(SpecialToolOutput::Command),
        },
        BuiltinToolName::Read => ToolSpec {
            title: Some("读取文件"),
            icon: ToolIconKind::File,
            activity_category: ToolActivityCategory::Read,
            mutates_workspace: false,
            file_arg: true,
            openable_file: true,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::Grep => ToolSpec {
            title: Some("搜索内容"),
            icon: ToolIconKind::Search,
            activity_category: ToolActivityCategory::Read,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::Glob => ToolSpec {
            title: Some("查找文件"),
            icon: ToolIconKind::Search,
            activity_category: ToolActivityCategory::Read,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::Edit => ToolSpec {
            title: Some("编辑文件"),
            icon: ToolIconKind::Edit,
            activity_category: ToolActivityCategory::Edit,
            mutates_workspace: true,
            file_arg: true,
            openable_file: false,
            diff_output: true,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::Write => ToolSpec {
            title: Some("写入文件"),
            icon: ToolIconKind::Edit,
            activity_category: ToolActivityCategory::Edit,
            mutates_workspace: true,
            file_arg: true,
            openable_file: false,
            diff_output: true,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::WebSearch => ToolSpec {
            title: Some("联网搜索"),
            icon: ToolIconKind::Web,
            activity_category: ToolActivityCategory::Web,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::WebFetch => ToolSpec {
            title: Some("读取网页"),
            icon: ToolIconKind::Web,
            activity_category: ToolActivityCategory::Web,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::Skill => ToolSpec {
            title: Some("读取技能"),
            icon: ToolIconKind::Skill,
            activity_category: ToolActivityCategory::Other,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::Todo => ToolSpec {
            title: Some("待办"),
            icon: ToolIconKind::Todo,
            activity_category: ToolActivityCategory::Other,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: Some(SpecialToolOutput::Todo),
        },
        BuiltinToolName::AskUserQuestion => ToolSpec {
            title: Some("询问用户"),
            icon: ToolIconKind::Question,
            activity_category: ToolActivityCategory::Ask,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: Some(SpecialToolOutput::Question),
        },
        BuiltinToolName::McpSchema => ToolSpec {
            title: None,
            icon: ToolIconKind::Mcp,
            activity_category: ToolActivityCategory::Other,
            mutates_workspace: false,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
        },
        BuiltinToolName::McpCall => ToolSpec {
            title: None,
            icon: ToolIconKind::Mcp,
            activity_category: ToolActivityCategory::Other,
            mutates_workspace: true,
            file_arg: false,
            openable_file: false,
            diff_output: false,
            background: false,
            tracks_live_tasks: false,
            special_output: None,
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
        BuiltinToolName::Todo | BuiltinToolName::AskUserQuestion => None,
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
        BuiltinToolName::Todo => parse_todos(args).map(|todos| todo_summary(&todos)),
        BuiltinToolName::AskUserQuestion => input
            .get("questions")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("question"))
            .and_then(Value::as_str)
            .map(first_line),
        BuiltinToolName::Read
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

pub fn tool_tracks_live_tasks(name: &str) -> bool {
    get_tool_spec(name).is_some_and(|spec| spec.tracks_live_tasks)
}

pub fn is_mutating_tool(name: &str) -> bool {
    get_tool_spec(name).is_some_and(|spec| spec.mutates_workspace)
}
