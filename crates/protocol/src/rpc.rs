use crate::{
    AppBootstrap, ChangedFile, ContextModule, ImageUpload, McpSaveParams, McpServerParams, McpServerState,
    ModelCatalogResult, ModelSelection, ProviderApiProtocol, ProviderConfigurationInput,
    QuestionAnswerParams, SessionFileDiffResult, SessionReadResult, SessionSearchHit, SessionStartResult,
    SkillCatalog, TextDocument, Workspace,
};
use serde::{Deserialize, Serialize};
use std::{fmt, marker::PhantomData};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyParams {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentParams {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundTaskParams {
    pub session_id: String,
    pub task_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceAddParams {
    pub root: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceParams {
    pub workspace_root: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillsListParams {
    pub workspace_root: String,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptionalWorkspaceParams {
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstructionsSaveParams {
    pub workspace_root: Option<String>,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileReadParams {
    pub cwd: String,
    pub path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderSaveParams {
    pub provider: ProviderConfigurationInput,
    pub api_key: Option<String>,
}

impl fmt::Debug for ProviderSaveParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderSaveParams")
            .field("provider", &self.provider)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderParams {
    pub provider_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebSearchSaveParams {
    pub base_url: String,
    pub api_key: Option<String>,
}

impl fmt::Debug for WebSearchSaveParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSearchSaveParams")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscoverModelsParams {
    pub provider_id: String,
    pub api_protocol: ProviderApiProtocol,
    pub base_url: String,
    pub api_key: Option<String>,
}

impl fmt::Debug for DiscoverModelsParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscoverModelsParams")
            .field("provider_id", &self.provider_id)
            .field("api_protocol", &self.api_protocol)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionParams {
    pub session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionReadParams {
    pub session_id: String,
    #[serde(default)]
    pub focus_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFocusParams {
    pub session_id: Option<String>,
    #[serde(default)]
    pub focus_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionStartParams {
    pub workspace_root: String,
    pub selection: ModelSelection,
    pub text: String,
    pub images: Vec<ImageUpload>,
    pub files: Vec<String>,
    pub disabled_modules: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageInput {
    pub text: String,
    #[serde(default)]
    pub images: Vec<ImageUpload>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub annotations: Vec<crate::MessageAnnotation>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionTextParams {
    pub session_id: String,
    #[serde(flatten)]
    pub message: MessageInput,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionImageParams {
    pub session_id: String,
    pub image_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionRenameParams {
    pub session_id: String,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSettingsParams {
    pub session_id: String,
    pub selection: ModelSelection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFileDiffParams {
    pub workspace_root: String,
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionRewindParams {
    pub session_id: String,
    pub message_id: String,
    #[serde(flatten)]
    pub message: MessageInput,
    #[serde(default)]
    pub keep_image_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionSearchParams {
    pub query: String,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionSwitchBranchParams {
    pub session_id: String,
    pub entry_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDraftParams {
    pub session_key: String,
    pub draft_json: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveDraftsParams {
    pub session_keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavePrefsParams {
    pub prefs_json: serde_json::Value,
}

#[derive(Debug)]
pub struct RpcEncoder<T>(PhantomData<fn(T)>);

impl<T: Serialize> RpcEncoder<T> {
    pub fn encode(self, value: T) -> T {
        value
    }
}

macro_rules! rpc_methods {
    ($($variant:ident => $wire:literal ($params:ty) -> $result:ty),* $(,)?) => {
        #[derive(Debug, Deserialize)]
        #[serde(tag = "method", content = "params")]
        pub enum RpcRequest {
            $(#[serde(rename = $wire)] $variant($params),)*
        }

        #[derive(Debug)]
        pub enum TypedRpcRequest {
            $($variant($params, RpcEncoder<$result>),)*
        }

        impl RpcRequest {
            #[cfg(test)]
            pub(crate) const ALL_METHODS: &[&str] = &[$($wire,)*];

            pub fn into_typed(self) -> TypedRpcRequest {
                match self {
                    $(Self::$variant(params) => TypedRpcRequest::$variant(params, RpcEncoder(PhantomData)),)*
                }
            }
        }
    };
}
rpc_methods! {
    AppBootstrap => "app.bootstrap" (EmptyParams) -> AppBootstrap,
    AppSaveDraft => "app.saveDraft" (SaveDraftParams) -> (),
    AppRemoveDrafts => "app.removeDrafts" (RemoveDraftsParams) -> (),
    AppSavePrefs => "app.savePrefs" (SavePrefsParams) -> (),
    FileRead => "file.read" (FileReadParams) -> TextDocument,
    SkillsList => "skills.list" (SkillsListParams) -> SkillCatalog,
    InstructionsRead => "instructions.read" (OptionalWorkspaceParams) -> TextDocument,
    InstructionsSave => "instructions.save" (InstructionsSaveParams) -> TextDocument,
    WorkspaceAdd => "workspace.add" (WorkspaceAddParams) -> Workspace,
    WorkspaceRemove => "workspace.remove" (WorkspaceParams) -> (),
    SubagentSettingsRead => "subagent.settingsRead" (EmptyParams) -> crate::SubagentOptions,
    SubagentSettingsSave => "subagent.settingsSave" (crate::SubagentSettings) -> crate::SubagentOptions,
    ModelRead => "model.read" (EmptyParams) -> ModelCatalogResult,
    ModelSaveProvider => "model.saveProvider" (ProviderSaveParams) -> ModelCatalogResult,
    ModelDiscover => "model.discover" (DiscoverModelsParams) -> Vec<String>,
    ModelRemoveProvider => "model.removeProvider" (ProviderParams) -> ModelCatalogResult,
    ModelSaveWebSearch => "model.saveWebSearch" (WebSearchSaveParams) -> ModelCatalogResult,
    McpList => "mcp.list" (OptionalWorkspaceParams) -> Vec<McpServerState>,
    McpSave => "mcp.save" (McpSaveParams) -> Vec<McpServerState>,
    McpRemove => "mcp.remove" (McpServerParams) -> Vec<McpServerState>,
    McpReconnect => "mcp.reconnect" (McpServerParams) -> McpServerState,
    ContextPreview => "context.preview" (WorkspaceParams) -> Vec<ContextModule>,
    SessionStart => "session.start" (SessionStartParams) -> SessionStartResult,
    SessionRead => "session.read" (SessionReadParams) -> SessionReadResult,
    SessionFocus => "session.focus" (SessionFocusParams) -> (),
    SessionImageRead => "session.imageRead" (SessionImageParams) -> String,
    SessionRename => "session.rename" (SessionRenameParams) -> (),
    SessionDelete => "session.delete" (SessionParams) -> (),
    SessionSubmit => "session.submit" (SessionTextParams) -> (),
    SessionAnswerQuestion => "session.answerQuestion" (QuestionAnswerParams) -> (),
    SessionAbort => "session.abort" (SessionParams) -> (),
    SessionCompact => "session.compact" (SessionParams) -> (),
    SessionContext => "session.context" (SessionParams) -> (),
    SubagentRead => "session.readSubagent" (SubagentParams) -> crate::ThreadHistory,
    SubagentStop => "session.stopSubagent" (SubagentParams) -> (),
    BackgroundTaskStop => "session.stopBackgroundTask" (BackgroundTaskParams) -> (),
    SessionUpdateSettings => "session.updateSettings" (UpdateSettingsParams) -> (),
    SessionChangedFiles => "session.changedFiles" (WorkspaceParams) -> Vec<ChangedFile>,
    SessionFileDiff => "session.fileDiff" (SessionFileDiffParams) -> SessionFileDiffResult,
    SessionSearch => "session.search" (SessionSearchParams) -> Vec<SessionSearchHit>,
    SessionSwitchBranch => "session.switchBranch" (SessionSwitchBranchParams) -> SessionReadResult,
    SessionRewind => "session.rewind" (SessionRewindParams) -> SessionReadResult,
}
