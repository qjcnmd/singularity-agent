use serde::{Deserialize, Serialize};

macro_rules! builtin_tools {
    ($($variant:ident => $name:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum BuiltinToolName {
            $(#[serde(rename = $name)] $variant,)*
        }

        impl BuiltinToolName {
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

builtin_tools! {
    Bash => "bash",
    CodeExec => "code_exec",
    Read => "read",
    Grep => "grep",
    Glob => "glob",
    Edit => "edit",
    Write => "write",
    Todo => "todo",
    AskUserQuestion => "ask_user_question",
    Skill => "skill",
    WebSearch => "web_search",
    WebFetch => "web_fetch",
    McpSchema => "mcp_schema",
    McpCall => "mcp_call",
    Subagent => "subagent",
    SendMessage => "send_message",
    WaitAgent => "wait_agent",
    StopAgent => "stop_agent",
}
