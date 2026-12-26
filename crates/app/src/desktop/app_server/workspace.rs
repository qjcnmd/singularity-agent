use std::{collections::BTreeMap, path::Path, sync::Arc};

use protocol::{AppBootstrap, RpcError, ThreadSummary, Workspace};

use super::{AppServer, blocking, storage_error};
use crate::runtime::Conversation;

enum DraftLoadMode {
    None,
    All,
    ActiveOnly,
}

impl AppServer {
    pub async fn bootstrap(&self) -> Result<AppBootstrap, RpcError> {
        self.reset_focus();
        let app = self.clone_handle();
        self.request(move |actor, reply| {
            let sessions = actor.sessions();
            actor.publish(async move {
                let _ = reply.send(app.bootstrap_snapshot(sessions, true).await);
            });
        })
        .await
    }

    pub async fn bootstrap_desktop(&self) -> Result<(AppBootstrap, Vec<String>), RpcError> {
        self.reset_focus();
        let app = self.clone_handle();
        self.request(move |actor, reply| {
            let sessions = actor.sessions();
            actor.publish(async move {
                let _ = reply.send(app.bootstrap_snapshot_inner(sessions, DraftLoadMode::ActiveOnly).await);
            });
        })
        .await
    }

    pub(super) async fn bootstrap_snapshot(
        &self,
        sessions: Vec<Arc<Conversation>>,
        include_preferences: bool,
    ) -> Result<AppBootstrap, RpcError> {
        let mode = if include_preferences {
            DraftLoadMode::All
        } else {
            DraftLoadMode::None
        };
        let (snapshot, _) = self.bootstrap_snapshot_inner(sessions, mode).await?;
        Ok(snapshot)
    }

    async fn bootstrap_snapshot_inner(
        &self,
        sessions: Vec<Arc<Conversation>>,
        mode: DraftLoadMode,
    ) -> Result<(AppBootstrap, Vec<String>), RpcError> {
        let app = self.clone_handle();
        let (mut snapshot, draft_keys) = blocking(move || {
            let revision = app.revision();
            let model_catalog = app.inner.models.redacted_catalog();
            let workspaces = app.inner.store.list_workspaces().map_err(storage_error)?;
            let threads = app.inner.store.list_threads().map_err(storage_error)?;
            let sessions_by_workspace = group_threads(&workspaces, threads);
            #[expect(
                clippy::disallowed_methods,
                reason = "AppBootstrap exposes the OS home path for UI ~ display shortening"
            )]
            let user_home = std::env::home_dir().and_then(|home| home.into_os_string().into_string().ok());
            let mut snapshot = AppBootstrap {
                drafts: None,
                ui_prefs: None,
                user_home,
                session_states: BTreeMap::new(),
                revision,
                workspaces,
                sessions_by_workspace,
                model_catalog,
            };
            let mut draft_keys = Vec::new();
            match mode {
                DraftLoadMode::None => {}
                DraftLoadMode::All => {
                    snapshot.drafts = Some(app.inner.store.list_drafts().unwrap_or_else(|error| {
                        tracing::warn!(%error, "failed to read drafts");
                        BTreeMap::new()
                    }));
                    snapshot.ui_prefs = app.inner.store.read_prefs().unwrap_or_else(|error| {
                        tracing::warn!(%error, "failed to read preferences");
                        None
                    });
                }
                DraftLoadMode::ActiveOnly => {
                    let ui_prefs = app.inner.store.read_prefs().unwrap_or_else(|error| {
                        tracing::warn!(%error, "failed to read preferences");
                        None
                    });
                    draft_keys = app.inner.store.list_draft_keys().unwrap_or_else(|error| {
                        tracing::warn!(%error, "failed to read draft keys");
                        Vec::new()
                    });
                    let active_draft_key = ui_prefs
                        .as_ref()
                        .and_then(|v| v.get("selectedSessionId"))
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("new-task");
                    let mut drafts = BTreeMap::new();
                    if draft_keys.iter().any(|k| k == active_draft_key) {
                        match app.inner.store.read_draft(active_draft_key) {
                            Ok(Some(value)) => {
                                drafts.insert(active_draft_key.to_owned(), value);
                            }
                            Ok(None) => {}
                            Err(error) => {
                                tracing::warn!(%error, key = active_draft_key, "failed to read active draft");
                            }
                        }
                    }
                    snapshot.drafts = Some(drafts);
                    snapshot.ui_prefs = ui_prefs;
                }
            }
            Ok::<_, RpcError>((snapshot, draft_keys))
        })
        .await?;
        for session in sessions {
            if let Ok(status) = session.status().await {
                snapshot.session_states.insert(session.thread_id.clone(), status);
            }
        }
        Ok((snapshot, draft_keys))
    }

    pub async fn add_workspace(&self, root: String) -> Result<Workspace, RpcError> {
        let store = self.inner.store.clone();
        let workspace =
            blocking(move || store.add_workspace(Path::new(&root))).await.map_err(storage_error)?;
        let app = self.clone_handle();
        self.request(move |actor, reply| actor.publish_snapshot(app, workspace, reply)).await
    }

    pub async fn remove_workspace(&self, workspace_root: &str) -> Result<(), RpcError> {
        let app = self.clone_handle();
        let root = workspace_root.to_owned();
        let workspace = blocking(move || app.workspace(&root)).await?;
        let app = self.clone_handle();
        self.request(move |actor, reply| actor.remove_workspace(app, workspace.root, reply)).await
    }

    pub(super) fn workspace(&self, workspace_root: &str) -> Result<Workspace, RpcError> {
        self.inner
            .store
            .find_workspace(workspace_root)
            .map_err(storage_error)?
            .ok_or_else(|| RpcError::new("项目不存在或已移除。"))
    }

    pub async fn list_skills(
        &self,
        workspace_root: String,
        refresh: bool,
    ) -> Result<protocol::SkillCatalog, RpcError> {
        if refresh {
            self.invalidate_session_prefixes(None).await?;
        }
        let app = self.clone_handle();
        blocking(move || app.skills(&workspace_root)).await
    }

    fn skills(&self, workspace_root: &str) -> Result<protocol::SkillCatalog, RpcError> {
        let root = self.workspace(workspace_root)?.root;
        let cwd = Path::new(&root);
        let catalog = app_core::skills::SkillCatalog::discover(cwd, &self.inner.home);
        Ok(protocol::SkillCatalog {
            skills: catalog
                .skills
                .into_iter()
                .map(|skill| protocol::SkillMetadata {
                    name: skill.name,
                    description: skill.description,
                    path: app_core::display_path(&skill.path),
                    user_invocable: skill.user_invocable,
                    disable_model_invocation: skill.disable_model_invocation,
                })
                .collect(),
            diagnostics: catalog.diagnostics,
        })
    }

    pub async fn context_preview(
        &self,
        workspace_root: String,
    ) -> Result<Vec<protocol::ContextModule>, RpcError> {
        let app = self.clone_handle();
        let (root, instructions, skills, web) = blocking(move || {
            let root = app.workspace(&workspace_root)?.root;
            let cwd = Path::new(&root);
            let instructions =
                app_core::load_agent_instructions(cwd, &app.inner.home).map_err(RpcError::new)?;
            let skills = app_core::skills::SkillCatalog::discover(cwd, &app.inner.home);
            let web = app.inner.models.web_search_access().map(Arc::new);
            Ok::<_, RpcError>((root, instructions, skills, web))
        })
        .await?;
        let servers = self.inner.mcp.list(Path::new(&root)).await.map_err(RpcError::new)?;
        let catalog = self.inner.models.redacted_catalog();
        let parent = catalog.default_selection.clone().or_else(|| {
            catalog.providers.first().and_then(|provider| {
                provider.models.first().map(|model| protocol::ModelSelection {
                    provider: provider.provider_id.clone(),
                    model: model.model_id.clone(),
                    reasoning: None,
                })
            })
        });
        let parent = parent.unwrap_or(protocol::ModelSelection {
            provider: String::new(),
            model: String::new(),
            reasoning: None,
        });
        let server_ids = servers.iter().map(|state| state.server.server_id.clone()).collect();
        let home = self.inner.home.clone();
        let models = Arc::clone(&self.inner.models);
        let interactive_ui = self.inner.interactive_ui;
        let policy = blocking(move || {
            agent::agent::subagent_config::SubagentConfig::open(&home).load_delegation(
                &parent,
                &[],
                &models,
                server_ids,
                interactive_ui,
            )
        })
        .await
        .map(Arc::new);
        Ok(agent::agent::modules::preview(
            &root,
            instructions,
            skills,
            servers,
            web,
            interactive_ui,
            agent::agent::modules::SubagentInput::Root { policy, busy: false },
        ))
    }

    pub async fn read_instructions(
        &self,
        workspace_root: Option<String>,
    ) -> Result<protocol::TextDocument, RpcError> {
        let app = self.clone_handle();
        blocking(move || {
            let dir = app.scope_directory(workspace_root.as_deref())?;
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
        })
        .await
    }

    pub async fn save_instructions(
        &self,
        workspace_root: Option<String>,
        content: String,
    ) -> Result<protocol::TextDocument, RpcError> {
        let app = self.clone_handle();
        let doc = blocking(move || {
            let dir = app.scope_directory(workspace_root.as_deref())?;
            let path = dir.join(app_core::PROJECT_INSTRUCTIONS_FILE_NAME);
            app_core::write_bytes_atomic(&path, content.as_bytes())
                .map_err(|error| RpcError::new(format!("{}: {error}", path.display())))?;
            Ok::<_, RpcError>(protocol::TextDocument {
                path: app_core::display_path(&path),
                content,
            })
        })
        .await?;
        self.invalidate_session_prefixes(None).await?;
        Ok(doc)
    }

    pub async fn read_text_file(
        &self,
        cwd: String,
        path: String,
    ) -> Result<protocol::TextDocument, RpcError> {
        blocking(move || {
            let resolved =
                crate::desktop::file_view::resolve_safe_path(&cwd, &path).map_err(RpcError::new)?;
            crate::desktop::file_view::read_text_file(&resolved)
        })
        .await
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
