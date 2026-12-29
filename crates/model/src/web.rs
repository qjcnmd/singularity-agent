use std::fmt;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use crate::error::{ModelErrorKind, ProviderError, bounded_redacted_diagnostic};
use crate::transport::http::{
    MAX_HTTP_ERROR_BODY_BYTES, cached_client, provider_future, provider_transport_error, read_bounded_body,
    transport_error_source,
};

pub(crate) const DEFAULT_WEB_SEARCH_BASE_URL: &str = "https://api.deepseek.com";

const MAX_FETCH_URL_CHARS: usize = 8192;
const WEB_CONNECT_TIMEOUT_SECONDS: u64 = 15;
const WEB_READ_TIMEOUT_SECONDS: u64 = 60;
const MAX_WEB_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub fn validate_fetch_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_FETCH_URL_CHARS {
        return Err(format!("url must be between 1 and {MAX_FETCH_URL_CHARS} characters"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("url must not contain control characters".into());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|error| format!("invalid url: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("url must be an http or https URL with a host".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("url must not contain a username or password".into());
    }
    Ok(trimmed.to_string())
}

#[derive(Clone)]
pub struct WebSearchAccess {
    base_url: String,
    api_key: crate::config::ApiKey,
}

impl fmt::Debug for WebSearchAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSearchAccess")
            .field("base_url", &self.base_url)
            .field("api_key", &"[redacted]")
            .finish()
    }
}

impl WebSearchAccess {
    pub(crate) fn new(base_url: String, api_key: crate::config::ApiKey) -> Self {
        Self { base_url, api_key }
    }

    pub async fn post_json<Req: Serialize, Res: DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
        cancellation: &CancellationToken,
    ) -> Result<Res, ProviderError> {
        let client = web_client()?;
        let url = crate::provider::endpoint(&self.base_url, path);
        let request = client
            .post(url)
            .bearer_auth(self.api_key.as_str())
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body);
        let response = provider_future(cancellation, request.send()).await?;
        let status = response.status();
        let limit = if status.is_success() {
            MAX_WEB_RESPONSE_BYTES + 1
        } else {
            MAX_HTTP_ERROR_BODY_BYTES
        };
        let bytes = read_bounded_body(response, limit, cancellation, provider_transport_error).await?;
        if !status.is_success() {
            let detail = String::from_utf8_lossy(&bytes);
            let message = bounded_redacted_diagnostic(detail.trim(), self.api_key.as_str());
            let suffix = if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            };
            return Err(ProviderError::new(
                ModelErrorKind::Other,
                format!("web tool request failed (HTTP {}){suffix}", status.as_u16()),
            ));
        }
        if bytes.len() > MAX_WEB_RESPONSE_BYTES {
            return Err(ProviderError::new(
                ModelErrorKind::Other,
                format!("web tool response exceeded {} MiB limit", MAX_WEB_RESPONSE_BYTES / (1024 * 1024)),
            ));
        }
        serde_json::from_slice(&bytes).map_err(|error| {
            ProviderError::new(ModelErrorKind::Other, format!("invalid web tool JSON response: {error}"))
        })
    }
}

fn web_client() -> Result<reqwest::Client, ProviderError> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    cached_client(
        &CLIENT,
        |builder| {
            builder
                .connect_timeout(Duration::from_secs(WEB_CONNECT_TIMEOUT_SECONDS))
                .read_timeout(Duration::from_secs(WEB_READ_TIMEOUT_SECONDS))
        },
        |error| {
            ProviderError::new(
                ModelErrorKind::Other,
                format!("web client initialization failed: {}", transport_error_source(error)),
            )
        },
    )
}
