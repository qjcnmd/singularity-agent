use protocol::ProviderApiProtocol;
use tokio_util::sync::CancellationToken;

use crate::config::selection::{ProviderConfig, SelectedModel};
use crate::config::{ModelConfigManager, ModelConfigurationSnapshot, configuration_error};
use crate::error::{ProviderError, provider_error_kind_for_http_status};
use crate::messages::{encode_messages_stream_request, read_messages_sse_stream};
use crate::provider::{ProviderStreamEvent, endpoint};
use crate::responses::{encode_openai_responses_stream_request, read_responses_sse_stream};
use crate::transport::http::{
    apply_provider_auth, provider_client, provider_future, provider_transport_error, read_http_error,
    retry_after_delay,
};
use crate::types::{ModelTurnOutcome, ModelTurnRequest};

#[derive(Debug)]
pub struct ModelClient {
    models: ModelConfigManager,
    selection: protocol::ModelSelection,
    limits: ModelConfigurationSnapshot,
    client: reqwest::Client,
}

struct ResolvedRequest<'a> {
    config: ProviderConfig,
    selected_model: SelectedModel,
    client: &'a reqwest::Client,
}

impl SelectedModel {
    fn limits(&self) -> ModelConfigurationSnapshot {
        ModelConfigurationSnapshot {
            max_context_tokens: self.max_context_tokens,
            max_output_tokens: self.max_output_tokens,
        }
    }
}

impl ModelClient {
    pub fn new(
        models: &ModelConfigManager,
        selection: &protocol::ModelSelection,
    ) -> Result<Self, ProviderError> {
        let (_, selected) = models.resolve(selection)?;
        Ok(Self {
            models: models.clone(),
            selection: selection.clone(),
            limits: selected.limits(),
            client: provider_client()?,
        })
    }

    async fn resolve(&self) -> Result<(ProviderConfig, SelectedModel), ProviderError> {
        let models = self.models.clone();
        let selection = self.selection.clone();
        tokio::task::spawn_blocking(move || models.resolve(&selection))
            .await
            .map_err(|error| configuration_error(error.to_string()))?
    }

    pub async fn refresh_limits(&mut self) -> Result<bool, ProviderError> {
        let (_, selected) = self.resolve().await?;
        let previous = std::mem::replace(&mut self.limits, selected.limits());
        Ok(previous != self.limits)
    }

    pub fn model_configuration(&self) -> ModelConfigurationSnapshot {
        self.limits
    }

    pub fn provider_name(&self) -> &str {
        &self.selection.provider
    }

    pub fn model_name(&self) -> &str {
        &self.selection.model
    }

    pub async fn complete_stream(
        &self,
        request: &ModelTurnRequest,
        cancellation: &CancellationToken,
        on_event: &mut (dyn FnMut(ProviderStreamEvent) + Send),
    ) -> ModelTurnOutcome {
        // Tool discovery and retry backoff may outlive the configuration used to budget this request.
        let (config, selected_model) = match self.resolve().await {
            Ok(resolved) => resolved,
            Err(error) => return failed(error),
        };
        if selected_model.limits() != self.limits {
            return failed(configuration_error("模型上下文或输出上限已更改，请重试"));
        }
        ResolvedRequest {
            config,
            selected_model,
            client: &self.client,
        }
        .send(request, cancellation, on_event)
        .await
    }
}

fn failed(error: ProviderError) -> ModelTurnOutcome {
    ModelTurnOutcome::failed(error, crate::Message::assistant(String::new(), String::new(), Vec::new(), None))
}

impl ResolvedRequest<'_> {
    async fn send(
        &self,
        request: &ModelTurnRequest,
        cancellation: &CancellationToken,
        on_event: &mut (dyn FnMut(ProviderStreamEvent) + Send),
    ) -> ModelTurnOutcome {
        let selection = &self.selected_model;
        let provider_name = &self.config.provider_name;
        let encoded = match selection.protocol {
            ProviderApiProtocol::Messages => {
                let endpoint = endpoint(&self.config.base_url, "/messages");
                encode_messages_stream_request(request, selection, provider_name, &endpoint)
                    .map(|payload| (endpoint, payload))
            }
            ProviderApiProtocol::Responses => {
                let endpoint = endpoint(&self.config.base_url, "/responses");
                encode_openai_responses_stream_request(request, selection, provider_name, &endpoint)
                    .map(|payload| (endpoint, payload))
            }
        };
        let (endpoint, payload) = match encoded {
            Ok(encoded) => encoded,
            Err(error) => return failed(error),
        };
        let response = match self.send_request(&endpoint, payload, cancellation).await {
            Ok(response) => response,
            Err(error) => return failed(error),
        };
        match selection.protocol {
            ProviderApiProtocol::Messages => {
                read_messages_sse_stream(cancellation, response, on_event, &self.config, selection, &endpoint)
                    .await
            }
            ProviderApiProtocol::Responses => {
                read_responses_sse_stream(
                    cancellation,
                    response,
                    on_event,
                    &self.config,
                    selection,
                    &endpoint,
                )
                .await
            }
        }
    }

    async fn send_request(
        &self,
        endpoint: &str,
        body: Vec<u8>,
        cancellation: &CancellationToken,
    ) -> Result<reqwest::Response, ProviderError> {
        let request = apply_provider_auth(
            self.client
                .post(endpoint)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body),
            self.selected_model.protocol,
            &self.config.api_key,
        )?;
        let response = provider_future(cancellation, request.send()).await?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(self.read_http_failure(response, cancellation).await)
        }
    }

    async fn read_http_failure(
        &self,
        response: reqwest::Response,
        cancellation: &CancellationToken,
    ) -> ProviderError {
        let status_code = response.status().as_u16();
        let mut error = ProviderError::new(
            provider_error_kind_for_http_status(status_code),
            format!("Provider returned HTTP {status_code}."),
        );
        error.retry_after = retry_after_delay(response.headers());
        read_http_error(error, response, &self.config.api_key, cancellation, |read_error| {
            format!(
                " Could not read provider error response: {}",
                provider_transport_error(read_error).message
            )
        })
        .await
    }
}
