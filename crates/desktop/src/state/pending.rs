#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PendingAction {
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
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadStatus {
    Loading(u64),
    Failed(String),
}

impl ReadStatus {
    pub(crate) fn error(&self) -> Option<&str> {
        match self {
            Self::Loading(_) => None,
            Self::Failed(message) => Some(message),
        }
    }
}

pub(crate) struct ModelDiscovery {
    pub(crate) seq: u64,
    pub(crate) provider_id: String,
    pub(crate) protocol: protocol::ProviderApiProtocol,
    pub(crate) base_url: String,
    pub(crate) api_key_hash: u64,
    pub(crate) result: Option<Result<Vec<String>, String>>,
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
    SubagentSaveFailed(String),
    InstructionsSaved {
        target: Option<String>,
        content: String,
    },
}
