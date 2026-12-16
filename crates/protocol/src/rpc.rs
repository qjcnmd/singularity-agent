use crate::{
    AppBootstrap, ChangedFile, ContextModule, DirectoryPickResult, ImageUpload, McpListParams, McpSaveParams,
    McpServerParams, McpServerState, ModelCatalogResult, ModelSelection, ProviderApiProtocol,
    ProviderConfigurationInput, QuestionAnswerParams, SessionFileDiffResult, SessionReadResult,
    SessionSearchHit, SessionStartResult, SkillCatalog, TextDocument, Workspace,
};
use serde::{Deserialize, Serialize};
use std::{fmt, marker::PhantomData};

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "typescript", ts(type = "Record<string, never>"))]
#[serde(deny_unknown_fields)]
pub struct EmptyParams {}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundTaskParams {
    pub session_id: String,
    pub task_id: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct WorkspaceAddParams {
    pub root: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceParams {
    pub workspace_root: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillsListParams {
    pub workspace_root: String,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<bool>", optional))]
    pub refresh: bool,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstructionsReadParams {
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstructionsSaveParams {
    pub workspace_root: Option<String>,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct FileReadParams {
    pub cwd: String,
    pub path: String,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderSaveParams {
    pub provider: ProviderConfigurationInput,
    #[cfg_attr(feature = "typescript", ts(optional))]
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
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderParams {
    pub provider_id: String,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebSearchSaveParams {
    pub base_url: String,
    #[cfg_attr(feature = "typescript", ts(optional))]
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
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscoverModelsParams {
    pub provider_id: String,
    pub api_protocol: ProviderApiProtocol,
    pub base_url: String,
    #[cfg_attr(feature = "typescript", ts(optional = nullable))]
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
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionParams {
    pub session_id: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionReadParams {
    pub session_id: String,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(optional))]
    pub focus_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFocusParams {
    pub session_id: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(optional))]
    pub focus_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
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
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageInput {
    pub text: String,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<Vec<ImageUpload>>", optional))]
    pub images: Vec<ImageUpload>,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<Vec<String>>", optional))]
    pub files: Vec<String>,
    #[serde(default)]
    #[cfg_attr(
        feature = "typescript",
        ts(as = "Option<Vec<crate::MessageAnnotation>>", optional)
    )]
    pub annotations: Vec<crate::MessageAnnotation>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionTextParams {
    pub session_id: String,
    pub text: String,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<Vec<ImageUpload>>", optional))]
    pub images: Vec<ImageUpload>,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<Vec<String>>", optional))]
    pub files: Vec<String>,
    #[serde(default)]
    #[cfg_attr(
        feature = "typescript",
        ts(as = "Option<Vec<crate::MessageAnnotation>>", optional)
    )]
    pub annotations: Vec<crate::MessageAnnotation>,
}

impl SessionTextParams {
    pub fn into_message(self) -> MessageInput {
        MessageInput {
            text: self.text,
            images: self.images,
            files: self.files,
            annotations: self.annotations,
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionImageParams {
    pub session_id: String,
    pub image_id: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionRenameParams {
    pub session_id: String,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateSettingsParams {
    pub session_id: String,
    pub selection: ModelSelection,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionChangedFilesParams {
    pub workspace_root: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFileDiffParams {
    pub workspace_root: String,
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionRewindParams {
    pub session_id: String,
    pub message_id: String,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<Vec<String>>", optional))]
    pub keep_image_ids: Vec<String>,
    pub text: String,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<Vec<ImageUpload>>", optional))]
    pub images: Vec<ImageUpload>,
    #[serde(default)]
    #[cfg_attr(feature = "typescript", ts(as = "Option<Vec<String>>", optional))]
    pub files: Vec<String>,
    #[serde(default)]
    #[cfg_attr(
        feature = "typescript",
        ts(as = "Option<Vec<crate::MessageAnnotation>>", optional)
    )]
    pub annotations: Vec<crate::MessageAnnotation>,
}

impl SessionRewindParams {
    pub fn into_message(self) -> MessageInput {
        MessageInput {
            text: self.text,
            images: self.images,
            files: self.files,
            annotations: self.annotations,
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionSearchParams {
    pub query: String,
    #[cfg_attr(feature = "typescript", ts(optional))]
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionSwitchBranchParams {
    pub session_id: String,
    pub entry_id: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDraftParams {
    pub session_key: String,
    pub draft_json: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoveDraftsParams {
    pub session_keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavePrefsParams {
    pub prefs_json: serde_json::Value,
}

#[derive(Debug)]
pub struct RpcEncoder<T>(PhantomData<fn(T)>);

impl<T: Serialize> RpcEncoder<T> {
    pub fn encode(self, value: T) -> RpcResult<T> {
        RpcResult(value)
    }
}

#[derive(Debug)]
pub struct RpcResult<T>(T);

impl<T: Serialize> RpcResult<T> {
    pub fn value(&self) -> &T {
        &self.0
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

        #[cfg(feature = "typescript")]
        pub(crate) fn export_rpc_types(out: &mut crate::typescript::Bindings) -> String {
            $(out.add::<$params>(); out.add::<$result>();)*
            format!("export interface RpcContract {{\n{}\n}}",
                [$(format!("  {}: {{ params: {}; result: {} }}",
                    stringify!($wire),
                    <$params as ts_rs::TS>::name(out.config()),
                    <$result as ts_rs::TS>::name(out.config())
                )),*].join("\n"))
        }
    };
}
rpc_methods! {
    AppBootstrap => "app.bootstrap" (EmptyParams) -> AppBootstrap,
    AppSaveDraft => "app.saveDraft" (SaveDraftParams) -> (),
    AppRemoveDrafts => "app.removeDrafts" (RemoveDraftsParams) -> (),
    AppSavePrefs => "app.savePrefs" (SavePrefsParams) -> (),
    DirectoryPick => "directory.pick" (EmptyParams) -> DirectoryPickResult,
    FileRead => "file.read" (FileReadParams) -> TextDocument,
    SkillsList => "skills.list" (SkillsListParams) -> SkillCatalog,
    InstructionsRead => "instructions.read" (InstructionsReadParams) -> TextDocument,
    InstructionsSave => "instructions.save" (InstructionsSaveParams) -> TextDocument,
    WorkspaceAdd => "workspace.add" (WorkspaceAddParams) -> Workspace,
    WorkspaceRemove => "workspace.remove" (WorkspaceParams) -> (),
    ModelRead => "model.read" (EmptyParams) -> ModelCatalogResult,
    ModelSaveProvider => "model.saveProvider" (ProviderSaveParams) -> ModelCatalogResult,
    ModelDiscover => "model.discover" (DiscoverModelsParams) -> Vec<String>,
    ModelRemoveProvider => "model.removeProvider" (ProviderParams) -> ModelCatalogResult,
    ModelSaveWebSearch => "model.saveWebSearch" (WebSearchSaveParams) -> ModelCatalogResult,
    McpList => "mcp.list" (McpListParams) -> Vec<McpServerState>,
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
    BackgroundTaskStop => "session.stopBackgroundTask" (BackgroundTaskParams) -> (),
    SessionUpdateSettings => "session.updateSettings" (UpdateSettingsParams) -> (),
    SessionChangedFiles => "session.changedFiles" (SessionChangedFilesParams) -> Vec<ChangedFile>,
    SessionFileDiff => "session.fileDiff" (SessionFileDiffParams) -> SessionFileDiffResult,
    SessionSearch => "session.search" (SessionSearchParams) -> Vec<SessionSearchHit>,
    SessionSwitchBranch => "session.switchBranch" (SessionSwitchBranchParams) -> SessionReadResult,
    SessionRewind => "session.rewind" (SessionRewindParams) -> SessionReadResult,
}
