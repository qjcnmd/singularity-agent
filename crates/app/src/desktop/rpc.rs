#![deny(clippy::indexing_slicing, clippy::string_slice)]

use super::app_server::{AppServer, blocking as run_blocking, conversation_error};
use protocol::{RpcError, RpcRequest};
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use std::sync::Arc;

pub(crate) async fn handle(
    app: &Arc<AppServer>,
    request: RpcRequest,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<Box<RawValue>, RpcError> {
    dispatch(Arc::clone(app), request, shutdown)
        .await
        .inspect_err(|error| tracing::warn!(error = %error.message, "RPC request failed"))
}

#[expect(
    clippy::cognitive_complexity,
    reason = "central RPC dispatch table maps every RpcRequest variant in one flat match"
)]
async fn dispatch(
    app: Arc<AppServer>,
    request: RpcRequest,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<Box<RawValue>, RpcError> {
    match request {
        RpcRequest::McpReconnect(p) => {
            Ok(value(app.mcp_reconnect(p.workspace_root, &p.server_id, shutdown).await?))
        }
        RpcRequest::ModelDiscover(p) => Ok(value(
            app.discover_models(&p.provider_id, p.api_protocol, &p.base_url, p.api_key.as_deref(), shutdown)
                .await?,
        )),
        RpcRequest::BackgroundTaskStop(p) => {
            let s = app.open_conversation(&p.session_id, false).await?;
            Ok(value(s.bash_tasks().stop(&p.task_id).await.map_err(RpcError::new)?))
        }
        RpcRequest::WorkspaceRemove(p) => Ok(value(app.remove_workspace(&p.workspace_root).await?)),
        RpcRequest::SessionDelete(p) => Ok(value(app.delete_session(&p.session_id).await?)),
        RpcRequest::SessionContext(p) => {
            if !shutdown.is_cancelled() {
                app.open_conversation(&p.session_id, true)
                    .await?
                    .inspect_context(shutdown)
                    .await
                    .map_err(conversation_error)?;
            }
            Ok(value(()))
        }
        RpcRequest::DirectoryPick(_) => Err(RpcError::new("目录选择仅在桌面窗口中可用。")),
        RpcRequest::AppBootstrap(_) => Ok(value(app.bootstrap().await?)),
        RpcRequest::AppSaveDraft(p) => blocking(move || app.save_draft(&p)).await,
        RpcRequest::AppRemoveDrafts(p) => blocking(move || app.remove_drafts(&p)).await,
        RpcRequest::AppSavePrefs(p) => blocking(move || app.save_prefs(&p)).await,
        RpcRequest::SkillsList(p) => {
            if p.refresh {
                app.invalidate_session_prefixes().await?;
            }
            blocking(move || app.skills(&p.workspace_root)).await
        }
        RpcRequest::InstructionsRead(p) => {
            blocking(move || app.read_instructions(p.workspace_root.as_deref())).await
        }
        RpcRequest::InstructionsSave(p) => {
            let saver = Arc::clone(&app);
            let doc = run_blocking(move || saver.save_instructions(p.workspace_root.as_deref(), &p.content))
                .await?;
            app.invalidate_session_prefixes().await?;
            Ok(value(doc))
        }
        RpcRequest::FileRead(p) => blocking(move || app.read_text_file(&p.cwd, &p.path)).await,
        RpcRequest::WorkspaceAdd(p) => Ok(value(app.add_workspace(p.root).await?)),
        RpcRequest::ModelRead(_) => Ok(value(app.read_models().await?)),
        RpcRequest::ModelSaveProvider(p) => Ok(value(app.save_provider(p.provider, p.api_key).await?)),
        RpcRequest::ModelRemoveProvider(p) => Ok(value(app.remove_provider(p.provider_id).await?)),
        RpcRequest::ModelSaveWebSearch(p) => Ok(value(app.save_web_search(p.base_url, p.api_key).await?)),
        RpcRequest::McpList(p) => Ok(value(app.mcp_list(p.workspace_root).await?)),
        RpcRequest::McpSave(p) => Ok(value(app.mcp_save(p.workspace_root, p.server).await?)),
        RpcRequest::McpRemove(p) => Ok(value(app.mcp_remove(p.workspace_root, &p.server_id).await?)),
        RpcRequest::ContextPreview(p) => Ok(value(app.context_preview(p.workspace_root).await?)),
        RpcRequest::SessionStart(p) => Ok(value(app.start_session(p).await?)),
        RpcRequest::SessionRead(p) => {
            let read = app.read_session(&p.session_id).await?;
            app.set_focused_session(Some(p.session_id), None, false);
            Ok(value(read))
        }
        RpcRequest::SessionFocus(p) => {
            app.set_focused_session(p.session_id, p.focus_seq, true);
            Ok(value(()))
        }
        RpcRequest::SessionImageRead(p) => Ok(value(app.image_data(&p.session_id, &p.image_id).await?)),
        RpcRequest::SessionRename(p) => Ok(value(
            app.open_conversation(&p.session_id, false)
                .await?
                .rename(&p.name)
                .await
                .map_err(conversation_error)?,
        )),
        RpcRequest::SessionSubmit(p) => Ok(value(app.submit(p).await?)),
        RpcRequest::SessionAnswerQuestion(p) => Ok(value(
            app.open_conversation(&p.session_id, false)
                .await?
                .answer_question(&p.item_id, p.answers)
                .await
                .map_err(conversation_error)?,
        )),
        RpcRequest::SessionAbort(p) => Ok(value(
            app.open_conversation(&p.session_id, false)
                .await?
                .abort()
                .await
                .map_err(conversation_error)?,
        )),
        RpcRequest::SessionCompact(p) => Ok(value(
            app.open_conversation(&p.session_id, true)
                .await?
                .compact()
                .await
                .map_err(conversation_error)?,
        )),
        RpcRequest::SessionUpdateSettings(p) => Ok(value(
            app.open_conversation(&p.session_id, false)
                .await?
                .update_settings(&p.selection)
                .await
                .map_err(conversation_error)?,
        )),
        RpcRequest::SessionChangedFiles(p) => Ok(value(app.changed_files(&p, shutdown).await?)),
        RpcRequest::SessionFileDiff(p) => Ok(value(app.file_diff(&p, shutdown).await?)),
        RpcRequest::SessionSearch(p) => blocking(move || app.search_sessions(&p)).await,
        RpcRequest::SessionSwitchBranch(p) => Ok(value(
            app.open_conversation(&p.session_id, false)
                .await?
                .switch_branch(&p.entry_id)
                .await
                .map_err(conversation_error)?,
        )),
        RpcRequest::SessionRewind(p) => Ok(value(app.rewind_session(p).await?)),
    }
}

async fn blocking<T: Serialize>(
    operation: impl FnOnce() -> Result<T, RpcError> + Send + 'static,
) -> Result<Box<RawValue>, RpcError> {
    run_blocking(move || operation().map(value)).await
}

fn value(output: impl Serialize) -> Box<RawValue> {
    to_raw_value(&output).expect("RPC output contains JSON-compatible protocol values")
}
