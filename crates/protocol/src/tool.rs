use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum BuiltinToolName {
    Bash,
    Read,
    Grep,
    Glob,
    Edit,
    Write,
    Todo,
    AskUserQuestion,
    Skill,
    WebSearch,
    WebFetch,
    McpSchema,
    McpCall,
}

impl BuiltinToolName {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Read => "read",
            Self::Grep => "grep",
            Self::Glob => "glob",
            Self::Edit => "edit",
            Self::Write => "write",
            Self::Todo => "todo",
            Self::AskUserQuestion => "ask_user_question",
            Self::Skill => "skill",
            Self::WebSearch => "web_search",
            Self::WebFetch => "web_fetch",
            Self::McpSchema => "mcp_schema",
            Self::McpCall => "mcp_call",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "bash" => Some(Self::Bash),
            "read" => Some(Self::Read),
            "grep" => Some(Self::Grep),
            "glob" => Some(Self::Glob),
            "edit" => Some(Self::Edit),
            "write" => Some(Self::Write),
            "todo" => Some(Self::Todo),
            "ask_user_question" => Some(Self::AskUserQuestion),
            "skill" => Some(Self::Skill),
            "web_search" => Some(Self::WebSearch),
            "web_fetch" => Some(Self::WebFetch),
            "mcp_schema" => Some(Self::McpSchema),
            "mcp_call" => Some(Self::McpCall),
            _ => None,
        }
    }
}
