use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use protocol::{AppBootstrap, RpcError, StreamEvent, ThreadSummary, Workspace};

use super::{AppServer, AppServices, blocking, storage_error};
use crate::runtime::Conversation;

enum SnapshotKind {
    Update,
    Desktop,
    Full,
}

impl AppServer {
    pub async fn bootstrap(&self) -> Result<AppBootstrap, RpcError> {
        self.request_bootstrap(SnapshotKind::Full).await
    }

    pub async fn bootstrap_desktop(&self) -> Result<AppBootstrap, RpcError> {
        self.request_bootstrap(SnapshotKind::Desktop).await
    }

    async fn request_bootstrap(&self, kind: SnapshotKind) -> Result<AppBootstrap, RpcError> {
        self.services.hub.reset_focus();
        let app = Arc::clone(&self.services);
        self.request(move |actor, reply| {
            let sessions = actor.sessions();
            actor.publish(async move {
                let _ = reply.send(app.bootstrap_snapshot(sessions, kind).await);
            });
        })
        .await
    }

    pub async fn add_workspace(&self, root: String) -> Result<Workspace, RpcError> {
        let store = self.services.store.clone();
        let workspace =
            blocking(move || store.add_workspace(Path::new(&root))).await.map_err(storage_error)?;
        self.request(move |actor, reply| actor.publish_snapshot(workspace, reply)).await
    }

    pub async fn remove_workspace(&self, workspace_root: &str) -> Result<(), RpcError> {
        let app = Arc::clone(&self.services);
        let root = workspace_root.to_owned();
        let workspace = blocking(move || app.workspace(&root)).await?;
        self.request(move |actor, reply| actor.remove_workspace(workspace.root, reply)).await
    }

    pub async fn list_skills(
        &self,
        workspace_root: String,
        refresh: bool,
    ) -> Result<protocol::SkillCatalog, RpcError> {
        if refresh {
            self.invalidate_session_prefixes(None).await?;
        }
        let app = Arc::clone(&self.services);
        blocking(move || app.skills(&workspace_root)).await
    }

    pub async fn context_preview(
        &self,
        workspace_root: String,
    ) -> Result<Vec<protocol::ContextModule>, RpcError> {
        let app = Arc::clone(&self.services);
        let (root, instructions, skills, web, catalog) = blocking(move || {
            let root = app.workspace(&workspace_root)?.root;
            let cwd = Path::new(&root);
            let instructions = app_core::load_agent_instructions(cwd, &app.home).map_err(RpcError::new)?;
            let skills = app_core::skills::SkillCatalog::discover(cwd, &app.home);
            let web = app.models.web_search_access().map(Arc::new);
            let catalog = app.models.redacted_catalog();
            Ok::<_, RpcError>((root, instructions, skills, web, catalog))
        })
        .await?;
        let servers = self.services.mcp.list(Path::new(&root)).await.map_err(RpcError::new)?;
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
        let home = self.services.home.clone();
        let models = Arc::clone(&self.services.models);
        let interactive_ui = self.services.interactive_ui;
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
            agent::agent::modules::SubagentInput::Root { policy, active_agents: Vec::new() },
        ))
    }

    pub async fn read_instructions(
        &self,
        workspace_root: Option<String>,
    ) -> Result<protocol::TextDocument, RpcError> {
        let app = Arc::clone(&self.services);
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
        let app = Arc::clone(&self.services);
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

impl AppServices {
    pub(super) fn scope_directory(&self, workspace: Option<&str>) -> Result<PathBuf, RpcError> {
        workspace.map_or_else(
            || Ok(self.home.clone()),
            |id| self.workspace(id).map(|workspace| workspace.root.into()),
        )
    }

    pub(super) fn workspace(&self, workspace_root: &str) -> Result<Workspace, RpcError> {
        self.store
            .find_workspace(workspace_root)
            .map_err(storage_error)?
            .ok_or_else(|| RpcError::new("项目不存在或已移除。"))
    }

    fn skills(&self, workspace_root: &str) -> Result<protocol::SkillCatalog, RpcError> {
        let root = self.workspace(workspace_root)?.root;
        let cwd = Path::new(&root);
        let catalog = app_core::skills::SkillCatalog::discover(cwd, &self.home);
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

    async fn bootstrap_snapshot(
        self: &Arc<Self>,
        sessions: Vec<Arc<Conversation>>,
        kind: SnapshotKind,
    ) -> Result<AppBootstrap, RpcError> {
        let app = Arc::clone(self);
        let mut snapshot = blocking(move || {
            let revision = app.hub.revision();
            let model_catalog = app.models.redacted_catalog();
            let workspaces = app.store.list_workspaces().map_err(storage_error)?;
            let threads = app.store.list_threads().map_err(storage_error)?;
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
            if matches!(kind, SnapshotKind::Full) {
                snapshot.drafts = Some(app.store.list_drafts().unwrap_or_else(|error| {
                    tracing::warn!(%error, "failed to read drafts");
                    BTreeMap::new()
                }));
            }
            if !matches!(kind, SnapshotKind::Update) {
                snapshot.ui_prefs = app.store.read_prefs().unwrap_or_else(|error| {
                    tracing::warn!(%error, "failed to read preferences");
                    None
                });
            }
            Ok::<_, RpcError>(snapshot)
        })
        .await?;
        for session in sessions {
            if let Ok(status) = session.status().await {
                snapshot.session_states.insert(session.thread_id().to_owned(), status);
            }
        }
        Ok(snapshot)
    }

    pub(super) async fn publish_app_snapshot(self: &Arc<Self>, sessions: Vec<Arc<Conversation>>) {
        match self.bootstrap_snapshot(sessions, SnapshotKind::Update).await {
            Ok(payload) => self.hub.emit(StreamEvent::AppChanged { payload }),
            Err(error) => self.hub.emit(StreamEvent::AppReadFailed { error }),
        };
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
