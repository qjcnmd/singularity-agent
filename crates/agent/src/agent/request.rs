use super::compaction::{CompactionMode, PreRequestOutcome};
use super::{Agent, AgentError, AgentEvent, RequestContext, Result, modules};
use crate::request_execution::{ExecutedRequest, execute_request};
use crate::session::{context, context::PreparedContext};
use crate::shared::{input_safety_margin, min_compaction_output_tokens, output_budget_tokens};
use crate::tools::ToolRegistrySnapshot;
use model::{Message, ModelTurnRequest};
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

pub(super) struct GeneratedResponse {
    pub(super) executed: ExecutedRequest,
    pub(super) loaded: std::sync::Arc<LoadedPrefix>,
}

#[derive(Debug, Clone)]
pub(crate) struct RequestDefinitions {
    pub(crate) messages: Vec<Message>,
    pub(crate) tools: Vec<model::ToolDefinition>,
    pub(crate) estimated_tokens: u64,
}

impl RequestDefinitions {
    fn new(messages: Vec<Message>, tools: Vec<model::ToolDefinition>) -> Self {
        let instructions = messages.iter().map(context::message_token_estimate).sum::<u64>();
        let tool_tokens = model::estimate_tool_tokens(&tools);
        Self {
            messages,
            tools,
            estimated_tokens: instructions + tool_tokens,
        }
    }
}

#[derive(Clone)]
pub(super) struct LoadedPrefix {
    pub(super) definitions: RequestDefinitions,
    pub(super) registry: ToolRegistrySnapshot,
}

#[derive(Clone)]
struct LockedPrefix {
    prefix: std::sync::Arc<LoadedPrefix>,
    context: Vec<protocol::ContextModule>,
}

pub struct PrefixCache {
    config_epoch: app_core::ConfigEpoch,
    state: Mutex<CacheState>,
}

struct CacheState {
    generation: u64,
    epoch: u64,
    locked: Option<LockedPrefix>,
}

impl Default for PrefixCache {
    fn default() -> Self {
        Self::new(app_core::ConfigEpoch::default())
    }
}

impl std::fmt::Debug for PrefixCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let locked = self.state.lock().ok().is_some_and(|guard| guard.locked.is_some());
        f.debug_struct("PrefixCache").field("locked", &locked).finish()
    }
}

struct CachedPrefix {
    prefix: std::sync::Arc<LoadedPrefix>,
    context: Option<Vec<protocol::ContextModule>>,
}

impl PrefixCache {
    pub fn new(config_epoch: app_core::ConfigEpoch) -> Self {
        let epoch = config_epoch.current();
        Self {
            config_epoch,
            state: Mutex::new(CacheState { generation: 0, epoch, locked: None }),
        }
    }

    pub fn config_epoch(&self) -> app_core::ConfigEpoch {
        self.config_epoch.clone()
    }

    fn sync_epoch(&self, state: &mut CacheState) -> bool {
        let current = self.config_epoch.current();
        if state.epoch == current {
            return false;
        }
        state.epoch = current;
        state.generation = state.generation.wrapping_add(1);
        state.locked = None;
        true
    }

    pub fn generation(&self) -> u64 {
        let state = self.state.lock().expect("prefix cache lock poisoned");
        let pending_epoch_bump = u64::from(self.config_epoch.current() != state.epoch);
        state.generation.wrapping_add(pending_epoch_bump)
    }

    pub fn invalidate(&self) {
        let mut state = self.state.lock().expect("prefix cache lock poisoned");
        state.epoch = self.config_epoch.current();
        state.generation = state.generation.wrapping_add(1);
        state.locked = None;
    }

    fn invalidate_if_locked_or_stale(&self) -> bool {
        let mut state = self.state.lock().expect("prefix cache lock poisoned");
        if self.sync_epoch(&mut state) {
            true
        } else if state.locked.take().is_some() {
            state.generation = state.generation.wrapping_add(1);
            true
        } else {
            false
        }
    }

    fn get_for_report(&self, last_reported: Option<u64>) -> (u64, Option<CachedPrefix>, bool) {
        let mut state = self.state.lock().expect("prefix cache lock poisoned");
        let epoch_invalidated = self.sync_epoch(&mut state);
        let cached = state.locked.as_ref().map(|locked| CachedPrefix {
            prefix: std::sync::Arc::clone(&locked.prefix),
            context: (last_reported != Some(state.generation)).then(|| locked.context.clone()),
        });
        (state.generation, cached, epoch_invalidated)
    }

    fn set(&self, expected_generation: u64, prefix: LockedPrefix) -> bool {
        let mut state = self.state.lock().expect("prefix cache lock poisoned");
        if self.sync_epoch(&mut state) || state.generation != expected_generation {
            false
        } else {
            state.locked = Some(prefix);
            true
        }
    }
}

impl RequestContext {
    pub fn preload_instructions(&mut self) -> std::result::Result<(), String> {
        let cache = &self.handles.prefix_cache;
        let generation = {
            let state = cache.state.lock().expect("prefix cache lock poisoned");
            if state.locked.is_some() || state.epoch != cache.config_epoch.current() {
                return Ok(());
            }
            state.generation
        };
        let cwd = self.handles.session.with_sync(|writer| writer.data().cwd().to_path_buf());
        let include_global =
            !self.config.disabled_modules.iter().any(|id| id == modules::GLOBAL_INSTRUCTIONS);
        let include_project =
            !self.config.disabled_modules.iter().any(|id| id == modules::PROJECT_INSTRUCTIONS);
        let files = app_core::load_agent_instructions_selected(
            &cwd,
            &self.config.instruction_home,
            include_global,
            include_project,
        )?;
        self.preloaded_instructions = Some((generation, files));
        Ok(())
    }

    fn clear_local_prefix_state(&mut self) {
        self.preloaded_instructions = None;
        self.last_reported_generation = None;
    }

    pub(super) fn invalidate_context(&mut self, on_event: &mut (dyn FnMut(AgentEvent) + Send)) {
        self.handles.prefix_cache.invalidate();
        self.clear_local_prefix_state();
        on_event(AgentEvent::ContextInvalidated);
    }

    async fn refresh_limits(&mut self, on_event: &mut (dyn FnMut(AgentEvent) + Send)) -> Result<bool> {
        let changed = self.provider.refresh_limits().await?;
        if changed {
            self.invalidate_context(on_event);
        }
        Ok(changed)
    }

    async fn check_idle_cold(&mut self, on_event: &mut (dyn FnMut(AgentEvent) + Send)) -> Result<()> {
        let (idle_cold, idle_cleared) = self
            .handles
            .session
            .write_async(|writer| {
                let cold = context::is_session_idle_cold(writer.data(), &app_core::now_iso());
                let cleared = if cold && context::clear_idle_tool_results(writer)? {
                    Some(writer.data().summary_snapshot())
                } else {
                    None
                };
                Ok((cold, cleared))
            })
            .await?;
        if let Some(summary) = idle_cleared {
            on_event(AgentEvent::ContextUsageReset { summary });
        }
        if idle_cold && self.handles.prefix_cache.invalidate_if_locked_or_stale() {
            self.clear_local_prefix_state();
            on_event(AgentEvent::ContextInvalidated);
        }
        Ok(())
    }

    pub(super) async fn clear_overflow_tail(
        &mut self,
        overflow_input_tokens: u64,
        definition_tokens: u64,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<bool> {
        let model = self.provider.model_configuration();
        let window = model.context_window();
        let min_out = min_compaction_output_tokens(model);
        let base_limit = window.saturating_sub(min_out);
        let margin = input_safety_margin(window, base_limit);
        let collaboration = self.handles.collaboration.clone();
        let identity = self.model_identity();
        let cleared_summary = self
            .handles
            .session
            .write_async(move |writer| {
                let data = writer.data();
                let transcript = context::ActiveTranscript::from_session(data);
                let (_, definition_tokens) = collaboration.checkpoint(data, &transcript, definition_tokens);
                let message_window = base_limit.saturating_sub(margin).saturating_sub(definition_tokens);
                if message_window == 0 {
                    return Ok(None);
                }
                let shrink = min_out.max(overflow_input_tokens / 5).max(1);
                let target_limit = message_window
                    .min(overflow_input_tokens.saturating_sub(shrink).saturating_sub(definition_tokens));
                let entry_ids = context::select_overflow_tail_clearable_entry_ids(
                    writer.data(),
                    (&identity.0, &identity.1),
                    target_limit,
                );
                if entry_ids.is_empty() {
                    return Ok(None);
                }
                writer.append_record(crate::session::LedgerRecord::ToolResultsCleared { entry_ids })?;
                Ok(Some(writer.data().summary_snapshot()))
            })
            .await?;
        if let Some(summary) = cleared_summary {
            on_event(AgentEvent::ContextUsageReset { summary });
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) async fn ensure_prefix(
        &mut self,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> Result<std::sync::Arc<LoadedPrefix>> {
        self.ensure_prefix_loop(on_event, cancellation, |_| {}).await
    }

    pub(super) async fn ensure_prefix_loop(
        &mut self,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
        mut after_load: impl FnMut(u64),
    ) -> Result<std::sync::Arc<LoadedPrefix>> {
        self.refresh_limits(on_event).await?;
        self.check_idle_cold(on_event).await?;
        loop {
            if cancellation.is_cancelled() {
                return Err(AgentError::Aborted);
            }
            let (generation, cached, epoch_invalidated) =
                self.handles.prefix_cache.get_for_report(self.last_reported_generation);
            if epoch_invalidated {
                self.clear_local_prefix_state();
                on_event(AgentEvent::ContextInvalidated);
            }
            if let Some(CachedPrefix { prefix, context }) = cached {
                if matches!(prefix.registry.collaboration, super::collaboration::Capabilities::Root(None))
                    && !self.handles.collaboration.busy()
                {
                    self.invalidate_context(on_event);
                    continue;
                }
                if let Some(context) = context {
                    on_event(AgentEvent::ContextLoaded { generation, context });
                    self.last_reported_generation = Some(generation);
                }
                return Ok(prefix);
            }
            let preloaded = self
                .preloaded_instructions
                .take()
                .and_then(|(pre_gen, files)| (pre_gen == generation).then_some(files));
            let (prefix, context) = self.load_prefix(preloaded, cancellation).await?;
            after_load(generation);
            let prefix = std::sync::Arc::new(prefix);
            if !self.handles.prefix_cache.set(
                generation,
                LockedPrefix {
                    prefix: std::sync::Arc::clone(&prefix),
                    context: context.clone(),
                },
            ) {
                self.clear_local_prefix_state();
                on_event(AgentEvent::ContextInvalidated);
                continue;
            }
            on_event(AgentEvent::ContextLoaded { generation, context });
            self.last_reported_generation = Some(generation);
            return Ok(prefix);
        }
    }

    async fn load_prefix(
        &self,
        preloaded_instructions: Option<Vec<app_core::InstructionFile>>,
        cancellation: &CancellationToken,
    ) -> Result<(LoadedPrefix, Vec<protocol::ContextModule>)> {
        let cwd = self.handles.session.read_async(|data| data.cwd().to_path_buf()).await;
        let parent = self.handles.session.read_async(|data| data.latest_selection().clone()).await;
        let (child, has_group, busy) = self.handles.collaboration.assembly_state();
        let collaboration = modules::CollaborationHint { child, has_group, busy, parent };
        let assembly = modules::load(
            &cwd,
            &self.config,
            preloaded_instructions,
            std::sync::Arc::clone(&self.handles.models),
            (&self.handles.mcp, self.handles.collaboration.allowed_mcp.as_deref()),
            collaboration,
            Some(self.context_window()),
            cancellation,
        )
        .await?;
        let tools = assembly.registry.provider_schemas();
        let definitions = RequestDefinitions::new(assembly.messages, tools);
        let prefix = LoadedPrefix { definitions, registry: assembly.registry };
        Ok((prefix, assembly.modules))
    }

    // A changed budget needs normal preparation again, not cleanup based on the old overflow.
    async fn recover_overflow(
        &mut self,
        overflow: model::ProviderError,
        overflow_input_tokens: u64,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> Result<bool> {
        tracing::warn!(error = %overflow, "provider reported context overflow; triggering forced compaction");
        let previous = self.provider.model_configuration();
        let loaded = self.ensure_prefix(on_event, cancellation).await?;
        if self.provider.model_configuration() != previous {
            return Ok(false);
        }
        let definition_tokens = loaded.definitions.estimated_tokens;
        let compacted = match self
            .compact_now(&loaded, on_event, cancellation, CompactionMode::Overflow { overflow_input_tokens })
            .await
        {
            Ok(compacted) => compacted,
            Err(AgentError::Aborted) => return Err(AgentError::Aborted),
            Err(error) if error.is_session_failure() => return Err(error),
            Err(error) => {
                tracing::warn!(error = %error, "overflow compaction failed; attempting tail tool-result fallback");
                false
            }
        };
        if self.refresh_limits(on_event).await? {
            return Ok(false);
        }
        // Compaction already reduced the prefix when it succeeded; clearing the tail is the
        // fallback only when the prefix could not be compacted or no earlier unit remains.
        let tail_cleared = if compacted {
            false
        } else {
            self.clear_overflow_tail(overflow_input_tokens, definition_tokens, on_event).await?
        };
        if !compacted && !tail_cleared {
            return Err(AgentError::Provider(overflow));
        }
        Ok(true)
    }

    async fn request_response(
        &mut self,
        loaded: &LoadedPrefix,
        prepared: PreparedContext,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> std::result::Result<ExecutedRequest, (AgentError, u64)> {
        let definition_tokens = prepared.definition_tokens;
        let (request, input_tokens) =
            build_turn_request(loaded, prepared, self.provider.model_configuration(), &mut self.image_cache)
                .await
                .map_err(|error| (AgentError::from(error), 0))?;
        execute_request(
            &self.provider,
            &self.handles.session,
            &request,
            definition_tokens,
            on_event,
            cancellation,
            crate::session::RequestPurpose::Generation,
        )
        .await
        .map_err(|error| (error, input_tokens))
    }
}

async fn build_turn_request(
    loaded: &LoadedPrefix,
    prepared: PreparedContext,
    model: model::ModelConfigurationSnapshot,
    image_cache: &mut std::collections::HashMap<String, std::sync::Arc<str>>,
) -> std::io::Result<(ModelTurnRequest, u64)> {
    let tools = loaded.definitions.tools.clone();
    let mut messages = Vec::with_capacity(loaded.definitions.messages.len() + prepared.messages.len());
    messages.extend(loaded.definitions.messages.iter().cloned());
    let input_tokens = prepared.input_tokens;
    let has_uncached_images = prepared
        .messages
        .iter()
        .flat_map(model::Message::images)
        .any(|image| !image_cache.contains_key(&image.id));
    if !has_uncached_images {
        messages.extend(prepared.messages);
        let images = context::load_images(&messages, &prepared.image_directory, image_cache)?;
        if !images.is_empty() {
            context::attach_image_captions(&mut messages, &prepared.image_directory);
        }
        image_cache.retain(|id, _| images.contains_key(id));
        return Ok((
            ModelTurnRequest {
                messages,
                images,
                tools,
                max_output_tokens: output_budget_tokens(model, input_tokens),
                prompt_cache_key: Some(prepared.session_id),
            },
            input_tokens,
        ));
    }
    let mut owned_cache = std::mem::take(image_cache);
    let (returned_cache, result) = tokio::task::spawn_blocking(move || {
        messages.extend(prepared.messages);
        let result =
            context::load_images(&messages, &prepared.image_directory, &mut owned_cache).map(|images| {
                if !images.is_empty() {
                    context::attach_image_captions(&mut messages, &prepared.image_directory);
                }
                owned_cache.retain(|id, _| images.contains_key(id));
                (
                    ModelTurnRequest {
                        messages,
                        images,
                        tools,
                        max_output_tokens: output_budget_tokens(model, input_tokens),
                        prompt_cache_key: Some(prepared.session_id),
                    },
                    input_tokens,
                )
            });
        (owned_cache, result)
    })
    .await
    .expect("context worker completes while the runtime is running");
    *image_cache = returned_cache;
    result
}

impl Agent {
    async fn drain_and_prepare(
        &mut self,
        auto_attempted: &mut bool,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> Result<(std::sync::Arc<LoadedPrefix>, PreparedContext)> {
        loop {
            self.drain_inputs(on_event, cancellation).await?;
            let (loaded, prepared) =
                match self.requests.prepare_before_request(!*auto_attempted, on_event, cancellation).await? {
                    PreRequestOutcome::Ready { loaded, context } => (loaded, context),
                    PreRequestOutcome::AutoAttempted => {
                        *auto_attempted = true;
                        continue;
                    }
                };
            if !self.has_pending_inputs() {
                return Ok((loaded, prepared));
            }
        }
    }

    pub(super) async fn generate_response(
        &mut self,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: &CancellationToken,
    ) -> Result<GeneratedResponse> {
        let mut auto_attempted = false;
        let (loaded, prepared) = self.drain_and_prepare(&mut auto_attempted, on_event, cancellation).await?;
        let (overflow, overflow_input_tokens) =
            match self.requests.request_response(&loaded, prepared, on_event, cancellation).await {
                Err((AgentError::Provider(error), input_tokens)) if error.is_context_overflow() => {
                    (error, input_tokens)
                }
                Ok(executed) => {
                    return Ok(GeneratedResponse { executed, loaded });
                }
                Err((error, _)) => return Err(error),
            };
        auto_attempted = self
            .requests
            .recover_overflow(overflow, overflow_input_tokens, on_event, cancellation)
            .await?;
        let (loaded, prepared) = self.drain_and_prepare(&mut auto_attempted, on_event, cancellation).await?;
        let executed = self
            .requests
            .request_response(&loaded, prepared, on_event, cancellation)
            .await
            .map_err(|(error, _)| error)?;
        Ok(GeneratedResponse { executed, loaded })
    }
}
