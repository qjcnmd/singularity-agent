#![deny(clippy::indexing_slicing, clippy::string_slice)]

use super::app_server::{AppServer, blocking as run_blocking};
use protocol::{RpcEncoder, RpcError, RpcRequest, RpcResult, TypedRpcRequest};
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use std::sync::Arc;

pub(crate) async fn handle(
    app: &Arc<AppServer>,
    request: RpcRequest,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<Box<RawValue>, RpcError> {
    handle_typed(app, request.into_typed(), shutdown).await
}

pub(crate) async fn handle_typed(
    app: &Arc<AppServer>,
    request: TypedRpcRequest,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<Box<RawValue>, RpcError> {
    dispatch(Arc::clone(app), request, shutdown)
        .await
        .inspect_err(|error| tracing::warn!(error = %error.message, "RPC request failed"))
}

#[expect(
    clippy::cognitive_complexity,
    reason = "central RPC dispatch table maps every TypedRpcRequest variant in one flat match"
)]
async fn dispatch(
    app: Arc<AppServer>,
    request: TypedRpcRequest,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<Box<RawValue>, RpcError> {
    match request {
        TypedRpcRequest::McpReconnect(p, reply) => {
            ok(reply, app.mcp_reconnect(p.workspace_root, &p.server_id, shutdown).await?)
        }
        TypedRpcRequest::ModelDiscover(p, reply) => ok(
            reply,
            app.discover_models(&p.provider_id, p.api_protocol, &p.base_url, p.api_key.as_deref(), shutdown)
                .await?,
        ),
        TypedRpcRequest::BackgroundTaskStop(p, reply) => {
            app.stop_background_task(&p.session_id, &p.task_id).await?;
            ok(reply, ())
        }
        TypedRpcRequest::WorkspaceRemove(p, reply) => {
            app.remove_workspace(&p.workspace_root).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionDelete(p, reply) => {
            app.delete_session(&p.session_id).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionContext(p, reply) => {
            app.inspect_session_context(&p.session_id, shutdown).await?;
            ok(reply, ())
        }
        TypedRpcRequest::DirectoryPick(_, _) => Err(RpcError::new("目录选择仅在桌面窗口中可用。")),
        TypedRpcRequest::AppBootstrap(_, reply) => ok(reply, app.bootstrap().await?),
        TypedRpcRequest::AppSaveDraft(p, reply) => blocking(reply, move || app.save_draft(&p)).await,
        TypedRpcRequest::AppRemoveDrafts(p, reply) => blocking(reply, move || app.remove_drafts(&p)).await,
        TypedRpcRequest::AppSavePrefs(p, reply) => blocking(reply, move || app.save_prefs(&p)).await,
        TypedRpcRequest::SkillsList(p, reply) => {
            ok(reply, app.list_skills(p.workspace_root, p.refresh).await?)
        }
        TypedRpcRequest::InstructionsRead(p, reply) => {
            blocking(reply, move || app.read_instructions(p.workspace_root.as_deref())).await
        }
        TypedRpcRequest::InstructionsSave(p, reply) => {
            ok(reply, app.save_instructions(p.workspace_root, p.content).await?)
        }
        TypedRpcRequest::FileRead(p, reply) => {
            blocking(reply, move || app.read_text_file(&p.cwd, &p.path)).await
        }
        TypedRpcRequest::WorkspaceAdd(p, reply) => ok(reply, app.add_workspace(p.root).await?),
        TypedRpcRequest::ModelRead(_, reply) => ok(reply, app.read_models().await?),
        TypedRpcRequest::ModelSaveProvider(p, reply) => {
            ok(reply, app.save_provider(p.provider, p.api_key).await?)
        }
        TypedRpcRequest::ModelRemoveProvider(p, reply) => {
            ok(reply, app.remove_provider(p.provider_id).await?)
        }
        TypedRpcRequest::ModelSaveWebSearch(p, reply) => {
            ok(reply, app.save_web_search(p.base_url, p.api_key).await?)
        }
        TypedRpcRequest::McpList(p, reply) => ok(reply, app.mcp_list(p.workspace_root).await?),
        TypedRpcRequest::McpSave(p, reply) => ok(reply, app.mcp_save(p.workspace_root, p.server).await?),
        TypedRpcRequest::McpRemove(p, reply) => {
            ok(reply, app.mcp_remove(p.workspace_root, &p.server_id).await?)
        }
        TypedRpcRequest::ContextPreview(p, reply) => ok(reply, app.context_preview(p.workspace_root).await?),
        TypedRpcRequest::SessionStart(p, reply) => ok(reply, app.start_session(p).await?),
        TypedRpcRequest::SessionRead(p, reply) => {
            ok(reply, app.read_session(&p.session_id, p.focus_seq).await?)
        }
        TypedRpcRequest::SessionFocus(p, reply) => {
            app.set_focused_session(p.session_id, p.focus_seq);
            ok(reply, ())
        }
        TypedRpcRequest::SessionImageRead(p, reply) => {
            ok(reply, app.image_data(&p.session_id, &p.image_id).await?)
        }
        TypedRpcRequest::SessionRename(p, reply) => {
            app.rename_session(&p.session_id, &p.name).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionSubmit(p, reply) => {
            app.submit(p).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionAnswerQuestion(p, reply) => {
            app.answer_question(&p.session_id, &p.item_id, p.answers).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionAbort(p, reply) => {
            app.abort_session(&p.session_id).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionCompact(p, reply) => {
            app.compact_session(&p.session_id).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionUpdateSettings(p, reply) => {
            app.update_session_settings(&p.session_id, &p.selection).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SessionChangedFiles(p, reply) => ok(reply, app.changed_files(&p, shutdown).await?),
        TypedRpcRequest::SessionFileDiff(p, reply) => ok(reply, app.file_diff(&p, shutdown).await?),
        TypedRpcRequest::SessionSearch(p, reply) => blocking(reply, move || app.search_sessions(&p)).await,
        TypedRpcRequest::SessionSwitchBranch(p, reply) => {
            ok(reply, app.switch_branch(&p.session_id, &p.entry_id).await?)
        }
        TypedRpcRequest::SessionRewind(p, reply) => ok(reply, app.rewind_session(p).await?),
    }
}

async fn blocking<T: Serialize + Send + 'static>(
    reply: RpcEncoder<T>,
    operation: impl FnOnce() -> Result<T, RpcError> + Send + 'static,
) -> Result<Box<RawValue>, RpcError> {
    run_blocking(move || operation().map(|output| encode(&reply.encode(output)))).await
}

fn ok<T: Serialize>(reply: RpcEncoder<T>, output: T) -> Result<Box<RawValue>, RpcError> {
    Ok(encode(&reply.encode(output)))
}

pub(crate) fn encode<T: Serialize>(output: &RpcResult<T>) -> Box<RawValue> {
    to_raw_value(output.value()).expect("RPC output contains JSON-compatible protocol values")
}
