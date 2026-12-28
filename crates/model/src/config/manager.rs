use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use protocol::{
    ModelConfigurationInput, ModelSelection, ProviderApiProtocol, ProviderConfigurationInput, RedactedModel,
    RedactedModelCatalog, RedactedProvider, RedactedWebSearchConfig,
};

use super::selection::{resolve_model_definition, resolve_model_selection};
use super::user::{
    UserConfigFile, UserConfigModel, UserConfigProvider, UserConfigWebSearch, read_model_config,
    read_user_config_file, write_user_config_file,
};
use super::{api_key_header, configuration_error, validate_base_url, validate_identifier};
use crate::error::ProviderError;
use crate::types::ProviderMessageMetadata;
use crate::web::{DEFAULT_WEB_SEARCH_BASE_URL, WebSearchAccess};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelConfigurationSnapshot {
    pub max_context_tokens: u32,
    pub max_output_tokens: u32,
}

impl ModelConfigurationSnapshot {
    pub fn context_window(&self) -> u64 {
        u64::from(self.max_context_tokens)
    }
}

pub(crate) struct ResolvedModel {
    pub(crate) target: ProviderMessageMetadata,
    pub(crate) limits: ModelConfigurationSnapshot,
    pub(crate) api_key: String,
}

#[derive(Debug, Clone)]
pub struct ModelConfigManager {
    directory: PathBuf,
    write_lock: Arc<Mutex<()>>,
}

impl ModelConfigManager {
    pub(crate) fn resolve(&self, selection: &ModelSelection) -> Result<ResolvedModel, ProviderError> {
        let config = read_model_config(&self.directory)?.ok_or_else(|| {
            configuration_error(format!("缺少提供方配置：{}", crate::USER_CONFIG_FILE_NAME))
        })?;
        let (provider, limits) = resolve_model_selection(&config, selection)?;
        let path = match provider.api_protocol {
            ProviderApiProtocol::Messages => "/messages",
            ProviderApiProtocol::Responses => "/responses",
        };
        Ok(ResolvedModel {
            target: ProviderMessageMetadata {
                protocol: provider.api_protocol,
                provider_name: selection.provider.clone(),
                model_name: selection.model.clone(),
                endpoint: crate::provider::endpoint(&provider.base_url, path),
            },
            limits,
            api_key: provider.api_key.clone(),
        })
    }

    pub fn validate_selection(&self, selection: &ModelSelection) -> Result<u64, ProviderError> {
        self.resolve(selection).map(|model| model.limits.context_window())
    }

    pub fn context_window(&self, selection: &ModelSelection) -> Option<u64> {
        let config = read_model_config(&self.directory).ok()??;
        let model = config.providers.get(&selection.provider)?.models.get(&selection.model)?;
        (model.max_context_tokens > 0).then(|| u64::from(model.max_context_tokens))
    }

    pub fn remove_provider(&self, provider_id: &str) -> Result<RedactedModelCatalog, ProviderError> {
        let _write = self.lock_write();
        let mut data = read_user_config_file(&self.directory)?
            .ok_or_else(|| configuration_error("尚未配置模型提供方"))?;
        if data.providers.remove(provider_id).is_none() {
            return Err(configuration_error(format!("模型提供方不存在：{provider_id}")));
        }
        self.write_providers(data)
    }

    pub async fn discover_models(
        self: &Arc<Self>,
        provider_id: &str,
        api_protocol: ProviderApiProtocol,
        base_url: &str,
        api_key: Option<&str>,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<String>, ProviderError> {
        if cancellation.is_cancelled() {
            return Err(crate::transport::http::provider_cancelled_error());
        }
        let normalized_url = crate::provider::canonical_base_url(base_url);
        let target_url = validate_base_url(normalized_url)?;
        let api_key = match api_key {
            Some(key) => resolve_api_key(Some(key), None, &target_url, PROVIDER_ORIGIN_CHANGE_ERROR)?,
            None => {
                let manager = Arc::clone(self);
                let provider_id = provider_id.to_owned();
                tokio::task::spawn_blocking(move || {
                    let existing = read_model_config(&manager.directory)?
                        .and_then(|mut config| config.providers.remove(&provider_id));
                    resolve_api_key(
                        None,
                        existing.as_ref().map(|p| (p.base_url.as_str(), p.api_key.as_str())),
                        &target_url,
                        PROVIDER_ORIGIN_CHANGE_ERROR,
                    )
                })
                .await
                .expect("model credential lookup completes while the backend is running")?
            }
        };
        super::discovery::discover(normalized_url, &api_key, api_protocol, cancellation).await
    }

    pub fn open(directory: PathBuf) -> Self {
        Self { directory, write_lock: Arc::default() }
    }

    pub fn redacted_catalog(&self) -> RedactedModelCatalog {
        match read_model_config(&self.directory) {
            Ok(Some(data)) => {
                warn_if_malformed_web_search(data.web_search.as_ref());
                catalog_from_data(data)
            }
            Ok(None) => catalog_from_data(UserConfigFile::default()),
            Err(error) => RedactedModelCatalog {
                error: Some(error.to_string()),
                ..catalog_from_data(UserConfigFile::default())
            },
        }
    }

    pub fn save_provider(
        &self,
        input: ProviderConfigurationInput,
        api_key: Option<&str>,
    ) -> Result<RedactedModelCatalog, ProviderError> {
        let _write = self.lock_write();
        validate_identifier(&input.provider_id, "提供方标识")?;
        let base_url = crate::provider::canonical_base_url(&input.base_url).to_string();
        let target_url = validate_base_url(&base_url)?;
        let mut config = read_user_config_file(&self.directory)?.unwrap_or_default();
        let models = model_definitions(input.models, input.api_protocol)?;
        let key = resolve_api_key(
            api_key,
            config
                .providers
                .get(&input.provider_id)
                .map(|p| (p.base_url.as_str(), p.api_key.as_str())),
            &target_url,
            PROVIDER_ORIGIN_CHANGE_ERROR,
        )?;
        config.providers.insert(
            input.provider_id,
            UserConfigProvider {
                api_key: key,
                api_protocol: input.api_protocol,
                display_name: input.display_name.filter(|name| !name.trim().is_empty()),
                base_url,
                models,
            },
        );
        self.write_providers(config)
    }

    fn write_providers(&self, mut config: UserConfigFile) -> Result<RedactedModelCatalog, ProviderError> {
        if default_selection_error(&config).is_some() {
            config.default_model = None;
        }
        write_user_config_file(&self.directory, &config)?;
        Ok(catalog_from_data(config))
    }

    pub fn save_web_search(
        &self,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<RedactedModelCatalog, ProviderError> {
        let _write = self.lock_write();
        let normalized_url = crate::provider::canonical_base_url(web_search_base_url(base_url)).to_string();
        let target_url = validate_base_url(&normalized_url)?;
        let mut config = read_user_config_file(&self.directory)?.unwrap_or_default();
        let key = resolve_api_key(
            api_key,
            config.web_search.as_ref().map(|w| (web_search_base_url(&w.base_url), w.api_key.as_str())),
            &target_url,
            "更改联网搜索 API 地址时，请重新填写或清除 API 密钥。",
        )?;
        config.web_search = Some(UserConfigWebSearch { base_url: normalized_url, api_key: key });
        write_user_config_file(&self.directory, &config)?;
        Ok(catalog_from_data(config))
    }

    pub fn web_search_access(&self) -> Option<WebSearchAccess> {
        let web = read_user_config_file(&self.directory).ok()??.web_search?;
        let base_url = validate_web_search(&web)?.to_string();
        Some(WebSearchAccess::new(base_url, web.api_key))
    }

    fn lock_write(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write_lock.lock().expect("model configuration lock poisoned")
    }
}

fn model_definitions(
    models: Vec<ModelConfigurationInput>,
    provider_protocol: ProviderApiProtocol,
) -> Result<BTreeMap<String, UserConfigModel>, ProviderError> {
    let mut definitions = BTreeMap::new();
    for model in models {
        validate_identifier(&model.model_id, "模型标识")?;
        if definitions.contains_key(&model.model_id) {
            return Err(configuration_error(format!("同一提供方的模型标识不能重复：{}", model.model_id)));
        }
        let model_id = model.model_id;
        let configured = UserConfigModel {
            max_context_tokens: model
                .max_context_tokens
                .ok_or_else(|| configuration_error(format!("模型 {model_id} 请填写上下文窗口。")))?,
            max_output_tokens: model
                .max_output_tokens
                .ok_or_else(|| configuration_error(format!("模型 {model_id} 请填写最大输出 Token。")))?,
            reasoning_variants: model.reasoning_variants,
            icon: model.icon.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        };
        resolve_model_definition(&configured, provider_protocol, &model_id, None)?;
        definitions.insert(model_id, configured);
    }
    Ok(definitions)
}

const PROVIDER_ORIGIN_CHANGE_ERROR: &str = "更改提供方 API 地址时，请重新填写 API 密钥。";

fn resolve_api_key(
    api_key: Option<&str>,
    existing: Option<(&str, &str)>,
    target_url: &reqwest::Url,
    origin_change_error: &str,
) -> Result<String, ProviderError> {
    let key = match (api_key, existing) {
        (Some(value), _) => value,
        (None, Some((existing_url, existing_key))) if !existing_key.is_empty() => {
            if !same_url_origin(existing_url, target_url) {
                return Err(configuration_error(origin_change_error));
            }
            existing_key
        }
        _ => "",
    };
    api_key_header(key)?;
    Ok(key.to_owned())
}

fn web_search_base_url(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        DEFAULT_WEB_SEARCH_BASE_URL
    } else {
        trimmed
    }
}

fn same_url_origin(existing_url: &str, target_url: &reqwest::Url) -> bool {
    reqwest::Url::parse(existing_url).is_ok_and(|existing| existing.origin() == target_url.origin())
}

fn warn_if_malformed_web_search(web: Option<&UserConfigWebSearch>) {
    let Some(web) = web else {
        return;
    };
    if let Err(error) = api_key_header(&web.api_key) {
        tracing::warn!(reason = %error, "ignoring malformed web_search api_key in config");
    }
    let base_url = crate::provider::canonical_base_url(web_search_base_url(&web.base_url));
    if let Err(error) = validate_base_url(base_url) {
        tracing::warn!(reason = %error, "ignoring malformed web_search base_url in config");
    }
}

fn validate_web_search(web: &UserConfigWebSearch) -> Option<&str> {
    if web.api_key.is_empty() || api_key_header(&web.api_key).is_err() {
        return None;
    }
    let base_url = crate::provider::canonical_base_url(web_search_base_url(&web.base_url));
    validate_base_url(base_url).ok()?;
    Some(base_url)
}

fn redacted_web_search(web: Option<&UserConfigWebSearch>) -> RedactedWebSearchConfig {
    RedactedWebSearchConfig {
        base_url: web_search_base_url(web.map_or("", |w| w.base_url.as_str())).to_string(),
        credential_configured: web.and_then(validate_web_search).is_some(),
    }
}

fn default_selection_error(config: &UserConfigFile) -> Option<ProviderError> {
    resolve_model_selection(config, config.default_model.as_ref()?).err()
}

fn catalog_from_data(mut data: UserConfigFile) -> RedactedModelCatalog {
    let web_search = redacted_web_search(data.web_search.as_ref());
    if data.providers.values().all(|provider| provider.models.is_empty()) {
        data.default_model = None;
    }
    let error = default_selection_error(&data).map(|error| error.to_string());
    let providers = data
        .providers
        .into_iter()
        .map(|(provider_id, provider)| RedactedProvider {
            api_protocol: provider.api_protocol,
            provider_id,
            display_name: provider.display_name,
            base_url: provider.base_url,
            credential_configured: !provider.api_key.is_empty(),
            models: provider
                .models
                .into_iter()
                .map(|(model_id, model)| RedactedModel {
                    model_id,
                    max_context_tokens: model.max_context_tokens,
                    max_output_tokens: model.max_output_tokens,
                    reasoning_variants: model.reasoning_variants,
                    icon: model.icon,
                })
                .collect(),
        })
        .collect();
    RedactedModelCatalog {
        error,
        default_selection: data.default_model,
        providers,
        web_search,
    }
}
