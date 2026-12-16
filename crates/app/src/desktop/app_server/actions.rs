use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use agent::agent::UserInput;
use protocol::{ChangedFile, RpcError, SessionFileDiffResult, SessionReadResult};

use super::{AppServer, WorkspaceAccess, blocking, conversation_error, storage_error};
use crate::desktop::git_diff;

impl AppServer {
    pub(crate) async fn image_data(&self, session_id: &str, image_id: &str) -> Result<String, RpcError> {
        let id = session_id.to_owned();
        let conversation = self
            .request(move |actor, reply| {
                let _ = reply.send(actor.cached(&id));
            })
            .await?;
        if let Some(conversation) = &conversation
            && let Some(image) = conversation.pending_image_data(image_id).await
        {
            return Ok(image);
        }
        let store = self.store.clone();
        let id = session_id.to_owned();
        let image_id = image_id.to_owned();
        blocking(move || store.image_data(&id, &image_id)).await.map_err(storage_error)
    }

    pub(crate) async fn submit(
        self: &Arc<Self>,
        params: protocol::SessionTextParams,
    ) -> Result<(), RpcError> {
        let conversation =
            self.open_conversation(&params.session_id, WorkspaceAccess::RequireRegistered).await?;
        let message = params.message;
        let app = Arc::clone(self);
        let (conversation, input) = blocking(move || {
            let input = UserInput::from_uploads(
                message.text,
                message.images,
                message.files,
                message.annotations,
                Path::new(&conversation.cwd),
                &app.home,
            )
            .map_err(RpcError::new)?;
            Ok::<_, RpcError>((conversation, input))
        })
        .await?;
        conversation.start(input).await.map_err(conversation_error)
    }

    pub(crate) async fn delete_session(self: &Arc<Self>, session_id: &str) -> Result<(), RpcError> {
        let app = Arc::clone(self);
        let id = session_id.to_owned();
        self.request(move |actor, reply| actor.delete(app, id, reply)).await
    }

    pub(crate) async fn changed_files(
        self: &Arc<Self>,
        params: &protocol::SessionChangedFilesParams,
        shutdown: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<ChangedFile>, RpcError> {
        let app = Arc::clone(self);
        let workspace_root = params.workspace_root.clone();
        let workspace = blocking(move || app.workspace(&workspace_root)).await?;
        git_diff::changed_files(Path::new(&workspace.root), shutdown).await.map_err(RpcError::new)
    }

    pub(crate) async fn file_diff(
        self: &Arc<Self>,
        params: &protocol::SessionFileDiffParams,
        shutdown: &tokio_util::sync::CancellationToken,
    ) -> Result<SessionFileDiffResult, RpcError> {
        let app = Arc::clone(self);
        let workspace_root = params.workspace_root.clone();
        let requested_path = params.path.clone();
        let (cwd, rel_path) = blocking(move || {
            let workspace = app.workspace(&workspace_root)?;
            let cwd = PathBuf::from(workspace.root);
            let rel_path = workspace_relative_path(&cwd, &requested_path)?;
            Ok::<_, RpcError>((cwd, rel_path))
        })
        .await?;
        let output = git_diff::file_diff(&cwd, &rel_path, shutdown).await.map_err(RpcError::new)?;
        Ok(SessionFileDiffResult { path: rel_path, output })
    }

    pub(crate) async fn stop_background_task(
        self: &Arc<Self>,
        session_id: &str,
        task_id: &str,
    ) -> Result<(), RpcError> {
        self.open_conversation(session_id, WorkspaceAccess::AllowDetached)
            .await?
            .stop_background_task(task_id)
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn inspect_session_context(
        self: &Arc<Self>,
        session_id: &str,
        shutdown: &tokio_util::sync::CancellationToken,
    ) -> Result<(), RpcError> {
        if shutdown.is_cancelled() {
            return Ok(());
        }
        self.open_conversation(session_id, WorkspaceAccess::RequireRegistered)
            .await?
            .inspect_context(shutdown)
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn rename_session(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
    ) -> Result<(), RpcError> {
        self.open_conversation(session_id, WorkspaceAccess::RequireRegistered)
            .await?
            .rename(name)
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn answer_question(
        self: &Arc<Self>,
        session_id: &str,
        item_id: &str,
        answers: Vec<protocol::UserQuestionAnswer>,
    ) -> Result<(), RpcError> {
        self.open_conversation(session_id, WorkspaceAccess::AllowDetached)
            .await?
            .answer_question(item_id, answers)
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn abort_session(self: &Arc<Self>, session_id: &str) -> Result<(), RpcError> {
        self.open_conversation(session_id, WorkspaceAccess::AllowDetached)
            .await?
            .abort()
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn compact_session(self: &Arc<Self>, session_id: &str) -> Result<(), RpcError> {
        self.open_conversation(session_id, WorkspaceAccess::RequireRegistered)
            .await?
            .compact()
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn update_session_settings(
        self: &Arc<Self>,
        session_id: &str,
        selection: &protocol::ModelSelection,
    ) -> Result<(), RpcError> {
        self.open_conversation(session_id, WorkspaceAccess::RequireRegistered)
            .await?
            .update_settings(selection)
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn switch_branch(
        self: &Arc<Self>,
        session_id: &str,
        entry_id: &str,
    ) -> Result<SessionReadResult, RpcError> {
        self.open_conversation(session_id, WorkspaceAccess::RequireRegistered)
            .await?
            .switch_branch(entry_id)
            .await
            .map_err(conversation_error)
    }

    pub(crate) async fn rewind_session(
        self: &Arc<Self>,
        params: protocol::SessionRewindParams,
    ) -> Result<SessionReadResult, RpcError> {
        let conversation =
            self.open_conversation(&params.session_id, WorkspaceAccess::RequireRegistered).await?;
        conversation
            .rewind(params.message_id, params.message, params.keep_image_ids)
            .await
            .map(|read| *read)
            .map_err(conversation_error)
    }

    pub(crate) fn search_sessions(
        &self,
        params: &protocol::SessionSearchParams,
    ) -> Result<Vec<protocol::SessionSearchHit>, RpcError> {
        self.store.search(&params.query, params.workspace_root.as_deref()).map_err(storage_error)
    }

    pub(crate) fn save_draft(&self, params: &protocol::SaveDraftParams) -> Result<(), RpcError> {
        if !params.draft_json.is_object() {
            return Err(RpcError::new("草稿必须是 JSON 对象。"));
        }
        self.store.save_draft(&params.session_key, &params.draft_json).map_err(storage_error)
    }

    pub(crate) fn remove_drafts(&self, params: &protocol::RemoveDraftsParams) -> Result<(), RpcError> {
        self.store.remove_drafts(&params.session_keys).map_err(storage_error)
    }

    pub(crate) fn save_prefs(&self, params: &protocol::SavePrefsParams) -> Result<(), RpcError> {
        if !params.prefs_json.is_object() {
            return Err(RpcError::new("界面设置必须是 JSON 对象。"));
        }
        self.store.save_prefs(&params.prefs_json).map_err(storage_error)
    }
}

pub(crate) fn workspace_relative_path(cwd: &Path, requested: &str) -> Result<String, RpcError> {
    let trimmed = requested.trim();
    let target_path = Path::new(trimmed);
    let relative = if target_path.is_absolute() {
        let base_display = app_core::display_path(cwd);
        let target_display = app_core::display_path(target_path);
        let mut base_iter = Path::new(&base_display).components();
        let mut target_iter = Path::new(&target_display).components();
        loop {
            match (base_iter.next(), target_iter.next()) {
                (None, Some(first)) => {
                    let mut rel = PathBuf::from(first.as_os_str());
                    for rest in target_iter {
                        rel.push(rest.as_os_str());
                    }
                    break rel;
                }
                (Some(b), Some(t)) if same_component(b, t) => {}
                _ => return Err(RpcError::new(format!("文件不在当前项目目录内：{trimmed}"))),
            }
        }
    } else {
        target_path.to_path_buf()
    };
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return Err(RpcError::new(format!("无效的项目内相对路径：{trimmed}"))),
        }
    }
    if parts.is_empty() {
        return Err(RpcError::new("文件路径不能为空。"));
    }
    Ok(parts.join("/"))
}

fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    match (left, right) {
        (Component::RootDir, Component::RootDir) => true,
        (Component::Prefix(a), Component::Prefix(b)) => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        (Component::Normal(a), Component::Normal(b)) => {
            #[cfg(windows)]
            {
                a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
            }
            #[cfg(not(windows))]
            {
                a == b
            }
        }
        _ => false,
    }
}
