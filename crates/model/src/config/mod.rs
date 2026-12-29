mod discovery;
mod manager;
mod selection;
mod user;

pub(crate) use manager::ResolvedModel;
pub use manager::{ModelConfigManager, ModelConfigurationSnapshot};

use protocol::ProviderApiProtocol;
use reqwest::header::HeaderValue;

use crate::error::{ModelErrorKind, ProviderError};

pub(crate) fn configuration_error(message: impl Into<String>) -> ProviderError {
    ProviderError::new(ModelErrorKind::Other, message)
}

fn validate_identifier(value: &str, label: &str) -> Result<(), ProviderError> {
    if value.is_empty() || value.chars().any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(configuration_error(format!("模型配置无效：{label} 不能为空，也不能包含空白或控制字符")));
    }
    Ok(())
}

fn validate_reasoning_variants(
    protocol: ProviderApiProtocol,
    variants: &[String],
) -> Result<(), ProviderError> {
    for (index, variant) in variants.iter().enumerate() {
        validate_identifier(variant, "推理档位")?;
        if variants[..index].contains(variant) {
            return Err(configuration_error(format!("推理档位不能重复：{variant}")));
        }
        if protocol == ProviderApiProtocol::Responses && variant == "on" {
            return Err(configuration_error("Responses 须选择具体思考档位，不支持 on 开关"));
        }
    }
    Ok(())
}

fn validate_provider_value(value: &str, name: &str) -> Result<(), ProviderError> {
    if value.trim().len() != value.len() || value.contains(['\r', '\n', '\0']) {
        return Err(configuration_error(format!("模型配置无效：{name} 不能包含换行、空字符或首尾空白")));
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct ApiKey(HeaderValue);

impl ApiKey {
    fn parse(value: &str) -> Result<Self, ProviderError> {
        validate_provider_value(value, "api_key")?;
        let mut header = HeaderValue::from_str(value)
            .map_err(|_| configuration_error("模型配置无效：api_key 只能包含可见 ASCII 字符"))?;
        header.set_sensitive(true);
        Ok(Self(header))
    }

    pub(crate) fn as_str(&self) -> &str {
        std::str::from_utf8(self.0.as_bytes()).expect("API keys originate from UTF-8 configuration")
    }

    pub(crate) fn header(&self) -> HeaderValue {
        self.0.clone()
    }
}

fn validate_base_url(value: &str) -> Result<reqwest::Url, ProviderError> {
    validate_provider_value(value, "base_url")?;
    if value.is_empty() {
        return Err(configuration_error("模型配置无效：base_url 不能为空"));
    }
    let url = reqwest::Url::parse(value).map_err(|error| {
        configuration_error(format!("模型配置无效：base_url 须填写完整的网址（{error}）"))
    })?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(configuration_error(
            "模型配置无效：base_url 须使用 http/https 并包含主机，只能附带路径，不能包含用户名、密码、查询参数或片段",
        ));
    }
    Ok(url)
}
