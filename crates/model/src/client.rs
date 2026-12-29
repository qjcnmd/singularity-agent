use protocol::ProviderApiProtocol;
use tokio_util::sync::CancellationToken;

use crate::config::{ModelConfigManager, ModelConfigurationSnapshot, ResolvedModel, configuration_error};
use crate::error::{ProviderError, provider_error_kind_for_http_status};
use crate::messages::{encode_messages_stream_request, read_messages_sse_stream};
use crate::provider::ProviderStreamEvent;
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

impl ModelClient {
    pub fn new(
        models: &ModelConfigManager,
        selection: &protocol::ModelSelection,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            limits: models.resolve(selection)?.limits,
            models: models.clone(),
            selection: selection.clone(),
            client: provider_client()?,
        })
    }

    async fn resolve(&self) -> Result<ResolvedModel, ProviderError> {
        let models = self.models.clone();
        let selection = self.selection.clone();
        tokio::task::spawn_blocking(move || models.resolve(&selection))
            .await
            .map_err(|error| configuration_error(error.to_string()))?
    }

    pub async fn refresh_limits(&mut self) -> Result<bool, ProviderError> {
        let limits = self.resolve().await?.limits;
        let previous = std::mem::replace(&mut self.limits, limits);
        Ok(previous != limits)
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
        let model = match self.resolve().await {
            Ok(resolved) => resolved,
            Err(error) => return failed(error),
        };
        if model.limits != self.limits {
            return failed(configuration_error("模型上下文或输出上限已更改，请重试"));
        }
        let response = match self.send_request(&model, request, cancellation).await {
            Ok(response) => response,
            Err(error) => return failed(error),
        };
        let api_key = model.api_key.as_str();
        match model.target.protocol {
            ProviderApiProtocol::Messages => {
                read_messages_sse_stream(cancellation, response, on_event, model.target, api_key).await
            }
            ProviderApiProtocol::Responses => {
                read_responses_sse_stream(cancellation, response, on_event, model.target, api_key).await
            }
        }
    }

    async fn send_request(
        &self,
        model: &ResolvedModel,
        request: &ModelTurnRequest,
        cancellation: &CancellationToken,
    ) -> Result<reqwest::Response, ProviderError> {
        let target = &model.target;
        let reasoning = self.selection.reasoning.as_deref();
        let body = match target.protocol {
            ProviderApiProtocol::Messages => encode_messages_stream_request(request, target, reasoning)?,
            ProviderApiProtocol::Responses => {
                encode_openai_responses_stream_request(request, target, reasoning)?
            }
        };
        let request = apply_provider_auth(
            self.client
                .post(&target.endpoint)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body),
            target.protocol,
            &model.api_key,
        );
        let response = provider_future(cancellation, request.send()).await?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(Self::read_http_failure(response, model.api_key.as_str(), cancellation).await)
        }
    }

    async fn read_http_failure(
        response: reqwest::Response,
        api_key: &str,
        cancellation: &CancellationToken,
    ) -> ProviderError {
        let status_code = response.status().as_u16();
        let mut error = ProviderError::new(
            provider_error_kind_for_http_status(status_code),
            format!("Provider returned HTTP {status_code}."),
        );
        error.retry_after = retry_after_delay(response.headers());
        read_http_error(error, response, api_key, cancellation, |read_error| {
            format!(
                " Could not read provider error response: {}",
                provider_transport_error(read_error).message
            )
        })
        .await
    }
}

fn failed(error: ProviderError) -> ModelTurnOutcome {
    ModelTurnOutcome::failed(error, crate::Message::assistant(String::new(), String::new(), Vec::new(), None))
}
