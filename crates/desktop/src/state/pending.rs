pub fn origin_session(id: Option<&str>) -> String {
    format!("session:{}", id.unwrap_or("none"))
}
pub fn origin_control(session_id: Option<&str>, control_id: &str) -> String {
    format!("control:{}:{control_id}", session_id.unwrap_or("none"))
}
fn origin_rename_session(session_id: &str) -> String {
    format!("inline:session.rename:{session_id}")
}
fn origin_delete_session(session_id: &str) -> String {
    format!("inline:session.delete:{session_id}")
}
fn origin_rewind(session_id: &str) -> String {
    format!("inline:session.rewind:{session_id}")
}
fn origin_remove_workspace(root: &str) -> String {
    format!("inline:workspace.remove:{root}")
}
pub fn origin_save_provider(provider_id: &str) -> String {
    format!("inline:model.saveProvider:{provider_id}")
}
pub fn origin_remove_provider(provider_id: &str) -> String {
    format!("inline:model.removeProvider:{provider_id}")
}
fn origin_save_mcp(server_id: &str) -> String {
    format!("inline:mcp.save:{server_id}")
}

pub const ORIGIN_WEB_SEARCH: &str = "inline:model.saveWebSearch:web";
const ORIGIN_DIRECTORY_PICKER: &str = "directory:picker";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PendingAction {
    SubmitSession(Option<String>),
    AbortSession(String),
    CompactSession(String),
    RewindSession(String),
    SwitchBranch(String),
    UpdateSessionSettings(String),
    RenameSession(String),
    DeleteSession(String),
    AnswerQuestion { session_id: String, item_id: String },
    StopSubagent { session_id: String, agent_id: String },
    StopBackgroundTask { session_id: String, task_id: String },
    AddWorkspace,
    RemoveWorkspace(String),
    SaveProvider(String),
    RemoveProvider(String),
    SaveWebSearch,
    SaveMcp(String),
    RemoveMcp(String),
    SaveInstructions(Option<String>),
    SaveSubagents,
}

impl PendingAction {
    pub fn origin(&self) -> String {
        match self {
            Self::SubmitSession(sid) => origin_session(sid.as_deref()),
            Self::AbortSession(sid)
            | Self::CompactSession(sid)
            | Self::SwitchBranch(sid)
            | Self::UpdateSessionSettings(sid) => origin_session(Some(sid)),
            Self::RewindSession(sid) => origin_rewind(sid),
            Self::RenameSession(sid) => origin_rename_session(sid),
            Self::DeleteSession(sid) => origin_delete_session(sid),
            Self::AnswerQuestion { session_id, item_id } => origin_control(Some(session_id), item_id),
            Self::StopSubagent { session_id, agent_id } => origin_control(Some(session_id), agent_id),
            Self::StopBackgroundTask { session_id, task_id } => origin_control(Some(session_id), task_id),
            Self::AddWorkspace => ORIGIN_DIRECTORY_PICKER.to_owned(),
            Self::RemoveWorkspace(root) => origin_remove_workspace(root),
            Self::SaveProvider(pid) => origin_save_provider(pid),
            Self::RemoveProvider(pid) => origin_remove_provider(pid),
            Self::SaveWebSearch => ORIGIN_WEB_SEARCH.to_owned(),
            Self::SaveMcp(sid) => origin_save_mcp(sid),
            Self::RemoveMcp(sid) => format!("inline:mcp.remove:{sid}"),
            Self::SaveInstructions(key) => {
                format!("inline:instructions.save:{}", key.as_deref().unwrap_or("global"))
            }
            Self::SaveSubagents => "inline:subagents.save".to_owned(),
        }
    }
}

pub type DecodedImageEvent = (crate::bridge::ImageDecodeKey, Result<(u32, u32, Vec<u8>), String>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindCompletion {
    pub session_id: String,
    pub message_id: String,
    pub edit_seq: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsCompletion {
    ProviderSaved(String),
    ProviderRemoved(String),
    WebSearchSaved {
        key_hash: u64,
    },
    McpSaved {
        server_id: String,
        error: Option<String>,
    },
    InstructionsSaved {
        seq: u64,
        target_key: Option<String>,
        error: Option<String>,
    },
}
