#![deny(clippy::indexing_slicing, clippy::string_slice)]

use super::app_server::AppServer;
use protocol::{RpcEncoder, RpcError, RpcRequest, RpcResponse, TypedRpcRequest};
use serde::Serialize;

#[derive(Serialize)]
struct Response<T> {
    id: u64,
    response: RpcResponse<T>,
}

pub(super) async fn handle(app: &AppServer, id: u64, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
    dispatch(app, id, request.into_typed())
        .await
        .inspect_err(|error| tracing::warn!(error = %error.message, "RPC request failed"))
}

#[expect(
    clippy::cognitive_complexity,
    reason = "central RPC dispatch table maps every TypedRpcRequest variant in one flat match"
)]
async fn dispatch(app: &AppServer, id: u64, request: TypedRpcRequest) -> Result<Vec<u8>, RpcError> {
    match request {
        TypedRpcRequest::SubagentSettingsRead(_, reply) => ok(id, reply, app.subagent_settings(None).await?),
        TypedRpcRequest::SubagentSettingsSave(settings, reply) => {
            ok(id, reply, app.subagent_settings(Some(settings)).await?)
        }
        TypedRpcRequest::McpReconnect(p, reply) => {
            ok(id, reply, app.mcp_reconnect(p.workspace_root, &p.server_id).await?)
        }
        TypedRpcRequest::ModelDiscover(p, reply) => ok(
            id,
            reply,
            app.discover_models(&p.provider_id, p.api_protocol, &p.base_url, p.api_key.as_deref())
                .await?,
        ),
        TypedRpcRequest::SubagentRead(p, reply) => {
            ok(id, reply, app.read_subagent(&p.session_id, &p.agent_id).await?)
        }
        TypedRpcRequest::SubagentStop(p, reply) => {
            app.stop_subagent(&p.session_id, &p.agent_id).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::BackgroundTaskStop(p, reply) => {
            app.stop_background_task(&p.session_id, &p.task_id).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::WorkspaceRemove(p, reply) => {
            app.remove_workspace(&p.workspace_root).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionDelete(p, reply) => {
            app.delete_session(&p.session_id).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionContext(p, reply) => {
            app.inspect_session_context(&p.session_id).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::AppBootstrap(_, reply) => ok(id, reply, app.bootstrap().await?),
        TypedRpcRequest::AppSaveDraft(p, reply) => {
            app.save_draft(p.session_key, p.draft_json).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::AppRemoveDrafts(p, reply) => {
            app.remove_drafts(p.session_keys).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::AppSavePrefs(p, reply) => {
            app.save_prefs(p.prefs_json).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SkillsList(p, reply) => {
            ok(id, reply, app.list_skills(p.workspace_root, p.refresh).await?)
        }
        TypedRpcRequest::InstructionsRead(p, reply) => {
            ok(id, reply, app.read_instructions(p.workspace_root).await?)
        }
        TypedRpcRequest::InstructionsSave(p, reply) => {
            ok(id, reply, app.save_instructions(p.workspace_root, p.content).await?)
        }
        TypedRpcRequest::FileRead(p, reply) => ok(id, reply, app.read_text_file(p.cwd, p.path).await?),
        TypedRpcRequest::WorkspaceAdd(p, reply) => ok(id, reply, app.add_workspace(p.root).await?),
        TypedRpcRequest::ModelRead(_, reply) => ok(id, reply, app.read_models().await?),
        TypedRpcRequest::ModelSaveProvider(p, reply) => {
            ok(id, reply, app.save_provider(p.provider, p.api_key).await?)
        }
        TypedRpcRequest::ModelRemoveProvider(p, reply) => {
            ok(id, reply, app.remove_provider(p.provider_id).await?)
        }
        TypedRpcRequest::ModelSaveWebSearch(p, reply) => {
            ok(id, reply, app.save_web_search(p.base_url, p.api_key).await?)
        }
        TypedRpcRequest::McpList(p, reply) => ok(id, reply, app.mcp_list(p.workspace_root).await?),
        TypedRpcRequest::McpSave(p, reply) => ok(id, reply, app.mcp_save(p.workspace_root, p.server).await?),
        TypedRpcRequest::McpRemove(p, reply) => {
            ok(id, reply, app.mcp_remove(p.workspace_root, &p.server_id).await?)
        }
        TypedRpcRequest::ContextPreview(p, reply) => {
            ok(id, reply, app.context_preview(p.workspace_root).await?)
        }
        TypedRpcRequest::SessionStart(p, reply) => ok(id, reply, app.start_session(p).await?),
        TypedRpcRequest::SessionRead(p, reply) => {
            ok(id, reply, app.read_session(&p.session_id, p.focus_seq).await?)
        }
        TypedRpcRequest::SessionFocus(p, reply) => {
            app.set_focused_session(p.session_id, p.focus_seq);
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionImageRead(p, reply) => {
            ok(id, reply, app.image_data(&p.session_id, &p.image_id).await?)
        }
        TypedRpcRequest::SessionRename(p, reply) => {
            app.rename_session(&p.session_id, &p.name).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionSubmit(p, reply) => {
            app.submit(p).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionAnswerQuestion(p, reply) => {
            app.answer_question(&p.session_id, &p.item_id, p.answers).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionAbort(p, reply) => {
            app.abort_session(&p.session_id).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionCompact(p, reply) => {
            app.compact_session(&p.session_id).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionUpdateSettings(p, reply) => {
            app.update_session_settings(&p.session_id, &p.selection).await?;
            ok(id, reply, ())
        }
        TypedRpcRequest::SessionChangedFiles(p, reply) => {
            ok(id, reply, app.changed_files(p.workspace_root).await?)
        }
        TypedRpcRequest::SessionFileDiff(p, reply) => {
            ok(id, reply, app.file_diff(p.workspace_root, p.path).await?)
        }
        TypedRpcRequest::SessionSearch(p, reply) => {
            ok(id, reply, app.search_sessions(p.query, p.workspace_root).await?)
        }
        TypedRpcRequest::SessionSwitchBranch(p, reply) => {
            ok(id, reply, app.switch_branch(&p.session_id, &p.entry_id).await?)
        }
        TypedRpcRequest::SessionRewind(p, reply) => ok(id, reply, app.rewind_session(p).await?),
    }
}

fn ok<T: Serialize>(id: u64, reply: RpcEncoder<T>, output: T) -> Result<Vec<u8>, RpcError> {
    encode_line(&Response {
        id,
        response: RpcResponse::Success { result: reply.encode(output) },
    })
    .map_err(RpcError::new)
}

pub(super) fn encode_error(id: u64, error: RpcError) -> Result<Vec<u8>, String> {
    encode_line(&Response::<()> {
        id,
        response: RpcResponse::Error { error },
    })
}

pub(super) fn encode_line(value: &impl Serialize) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    Ok(bytes)
}
