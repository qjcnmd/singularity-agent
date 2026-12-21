#![deny(clippy::indexing_slicing, clippy::string_slice)]

use super::app_server::AppServer;
use protocol::{RpcEncoder, RpcError, RpcRequest, TypedRpcRequest};
use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};

pub(crate) async fn handle(app: &AppServer, request: RpcRequest) -> Result<Box<RawValue>, RpcError> {
    dispatch(app, request.into_typed())
        .await
        .inspect_err(|error| tracing::warn!(error = %error.message, "RPC request failed"))
}

#[expect(
    clippy::cognitive_complexity,
    reason = "central RPC dispatch table maps every TypedRpcRequest variant in one flat match"
)]
async fn dispatch(app: &AppServer, request: TypedRpcRequest) -> Result<Box<RawValue>, RpcError> {
    match request {
        TypedRpcRequest::McpReconnect(p, reply) => {
            ok(reply, app.mcp_reconnect(p.workspace_root, &p.server_id).await?)
        }
        TypedRpcRequest::ModelDiscover(p, reply) => ok(
            reply,
            app.discover_models(&p.provider_id, p.api_protocol, &p.base_url, p.api_key.as_deref())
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
            app.inspect_session_context(&p.session_id).await?;
            ok(reply, ())
        }
        TypedRpcRequest::AppBootstrap(_, reply) => ok(reply, app.bootstrap().await?),
        TypedRpcRequest::AppSaveDraft(p, reply) => {
            app.save_draft(p.session_key, p.draft_json).await?;
            ok(reply, ())
        }
        TypedRpcRequest::AppRemoveDrafts(p, reply) => {
            app.remove_drafts(p.session_keys).await?;
            ok(reply, ())
        }
        TypedRpcRequest::AppSavePrefs(p, reply) => {
            app.save_prefs(p.prefs_json).await?;
            ok(reply, ())
        }
        TypedRpcRequest::SkillsList(p, reply) => {
            ok(reply, app.list_skills(p.workspace_root, p.refresh).await?)
        }
        TypedRpcRequest::InstructionsRead(p, reply) => {
            ok(reply, app.read_instructions(p.workspace_root).await?)
        }
        TypedRpcRequest::InstructionsSave(p, reply) => {
            ok(reply, app.save_instructions(p.workspace_root, p.content).await?)
        }
        TypedRpcRequest::FileRead(p, reply) => ok(reply, app.read_text_file(p.cwd, p.path).await?),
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
        TypedRpcRequest::SessionChangedFiles(p, reply) => {
            ok(reply, app.changed_files(p.workspace_root).await?)
        }
        TypedRpcRequest::SessionFileDiff(p, reply) => {
            ok(reply, app.file_diff(p.workspace_root, p.path).await?)
        }
        TypedRpcRequest::SessionSearch(p, reply) => {
            ok(reply, app.search_sessions(p.query, p.workspace_root).await?)
        }
        TypedRpcRequest::SessionSwitchBranch(p, reply) => {
            ok(reply, app.switch_branch(&p.session_id, &p.entry_id).await?)
        }
        TypedRpcRequest::SessionRewind(p, reply) => ok(reply, app.rewind_session(p).await?),
    }
}

fn ok<T: Serialize>(reply: RpcEncoder<T>, output: T) -> Result<Box<RawValue>, RpcError> {
    Ok(to_raw_value(&reply.encode(output)).expect("RPC output contains JSON-compatible protocol values"))
}
