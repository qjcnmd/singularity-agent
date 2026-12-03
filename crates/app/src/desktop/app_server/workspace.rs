use std::collections::BTreeMap;
use std::path::Path;

use protocol::{AppBootstrap, RedactedModelCatalog, RpcError, ThreadSummary, Workspace};

use super::{AppServer, storage_error};

impl AppServer {
    pub(crate) fn bootstrap(&self) -> Result<AppBootstrap, RpcError> {
        let _publication = self.lock_app_publication();
        let catalog = self.models.redacted_catalog();
        let mut snapshot = self.bootstrap_with_catalog(catalog)?;
        snapshot.drafts = Some(self.store.list_drafts().unwrap_or_else(|error| {
            tracing::warn!(%error, "failed to read drafts");
            BTreeMap::new()
        }));
        snapshot.ui_prefs = self.store.read_prefs().unwrap_or_else(|error| {
            tracing::warn!(%error, "failed to read preferences");
            None
        });
        Ok(snapshot)
    }

    pub(super) fn bootstrap_with_catalog(
        &self,
        model_catalog: RedactedModelCatalog,
    ) -> Result<AppBootstrap, RpcError> {
        let revision = self.revision();
        let workspaces = self.store.list_workspaces().map_err(storage_error)?;
        let threads = self.store.list_threads().map_err(storage_error)?;
        let session_states: BTreeMap<_, _> = self
            .lock_sessions()
            .conversations()
            .map(|(id, conversation)| (id.to_owned(), conversation.status()))
            .collect();
        let sessions_by_workspace = group_threads(&workspaces, threads);
        #[expect(
            clippy::disallowed_methods,
            reason = "AppBootstrap exposes the OS home path for UI ~ display shortening"
        )]
        let user_home = std::env::home_dir().and_then(|home| home.into_os_string().into_string().ok());
        Ok(AppBootstrap {
            drafts: None,
            ui_prefs: None,
            user_home,
            session_states,
            revision,
            workspaces,
            sessions_by_workspace,
            model_catalog,
        })
    }

    pub(crate) fn add_workspace(&self, root: &str) -> Result<Workspace, RpcError> {
        let workspace = self.store.add_workspace(Path::new(root)).map_err(storage_error)?;
        self.publish_app_snapshot();
        Ok(workspace)
    }

    pub(crate) async fn remove_workspace(
        self: &std::sync::Arc<Self>,
        workspace_root: &str,
    ) -> Result<(), RpcError> {
        let app = std::sync::Arc::clone(self);
        let workspace_root = workspace_root.to_owned();
        let close = tokio::task::spawn_blocking(move || {
            let mut sessions = app.lock_sessions();
            let workspace = app.workspace(&workspace_root)?;
            let belongs = |conversation: &std::sync::Arc<crate::runtime::Conversation>| {
                app_core::same_saved_path(&conversation.cwd, &workspace.root)
            };
            let mut marked: Vec<std::sync::Arc<crate::runtime::Conversation>> = Vec::new();
            for (_, conversation) in sessions.conversations() {
                if !belongs(conversation) {
                    continue;
                }
                if !conversation.try_mark_closing_if_idle() {
                    for conversation in marked {
                        conversation.clear_closing();
                    }
                    return Err(RpcError::new(format!(
                        "项目 {} 仍有运行中的任务、后台命令或待处理输入。",
                        workspace.root
                    )));
                }
                marked.push(std::sync::Arc::clone(conversation));
            }
            if let Err(error) = app.store.remove_workspace(&workspace.root) {
                for conversation in marked {
                    conversation.clear_closing();
                }
                return Err(RpcError::new(error));
            }
            for conversation in &marked {
                conversation.mark_closing();
            }
            sessions.retain(|_, conversation| !belongs(conversation));
            let close = app.mcp.disconnect_directory(Path::new(&workspace.root));
            drop(sessions);
            app.publish_app_snapshot();
            Ok(close)
        })
        .await
        .expect("workspace removal worker completes")?;
        close.await;
        Ok(())
    }

    pub(crate) fn workspace(&self, workspace_root: &str) -> Result<Workspace, RpcError> {
        self.store
            .find_workspace(workspace_root)
            .map_err(storage_error)?
            .ok_or_else(|| RpcError::new("项目不存在或已移除。"))
    }

    pub(crate) fn skills(&self, workspace_root: &str) -> Result<protocol::SkillCatalog, RpcError> {
        let root = self.workspace(workspace_root)?.root;
        let cwd = Path::new(&root);
        let catalog = app_core::skills::SkillCatalog::discover(cwd, &self.home);
        Ok(protocol::SkillCatalog {
            skills: catalog
                .skills
                .into_iter()
                .filter(|skill| skill.user_invocable)
                .map(|skill| protocol::SkillMetadata {
                    name: skill.name,
                    description: skill.description,
                    path: app_core::display_path(&skill.path),
                })
                .collect(),
            diagnostics: catalog.diagnostics,
        })
    }

    pub(crate) fn context_preview(
        &self,
        workspace_root: &str,
    ) -> Result<Vec<protocol::ContextModule>, RpcError> {
        let root = self.workspace(workspace_root)?.root;
        let cwd = Path::new(&root);
        let instructions = app_core::load_agent_instructions(cwd, &self.home).map_err(RpcError::new)?;
        let skills = app_core::skills::SkillCatalog::discover(cwd, &self.home);
        let servers = self.mcp.list(cwd).map_err(RpcError::new)?;
        let web = self.models.web_search_access().map(std::sync::Arc::new);
        Ok(agent::agent::modules::preview(&root, instructions, skills, servers, web))
    }

    pub(crate) fn read_instructions(
        &self,
        workspace_root: Option<&str>,
    ) -> Result<protocol::TextDocument, RpcError> {
        let dir = self.scope_directory(workspace_root)?;
        let path = dir.join(app_core::PROJECT_INSTRUCTIONS_FILE_NAME);
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => app_core::strip_utf8_bom(&content).to_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(RpcError::new(format!("{}: {error}", path.display()))),
        };
        Ok(protocol::TextDocument {
            path: app_core::display_path(&path),
            content,
        })
    }

    pub(crate) fn save_instructions(
        &self,
        workspace_root: Option<&str>,
        content: &str,
    ) -> Result<protocol::TextDocument, RpcError> {
        let dir = self.scope_directory(workspace_root)?;
        let path = dir.join(app_core::PROJECT_INSTRUCTIONS_FILE_NAME);
        app_core::write_bytes_atomic(&path, content.as_bytes())
            .map_err(|error| RpcError::new(format!("{}: {error}", path.display())))?;
        Ok(protocol::TextDocument {
            path: app_core::display_path(&path),
            content: content.to_owned(),
        })
    }

    pub(crate) fn read_text_file(&self, cwd: &str, path: &str) -> Result<protocol::TextDocument, RpcError> {
        let resolved = crate::desktop::file_view::resolve_path(cwd, path);
        crate::desktop::file_view::read_text_file(&resolved)
    }
}

fn group_threads(
    workspaces: &[Workspace],
    threads: Vec<ThreadSummary>,
) -> BTreeMap<String, Vec<ThreadSummary>> {
    let mut grouped: BTreeMap<String, Vec<ThreadSummary>> = workspaces
        .iter()
        .map(|workspace| (app_core::workspace_key(Path::new(&workspace.root)), Vec::new()))
        .collect();
    for thread in threads {
        if let Some(bucket) = grouped.get_mut(&app_core::workspace_key(Path::new(&thread.cwd))) {
            bucket.push(thread);
        }
    }
    grouped
}
