use protocol::{ModelSelection, ProviderApiProtocol};

use super::user::{UserConfigFile, UserConfigModel, UserConfigProvider};
use super::{
    ModelConfigurationSnapshot, api_key_header, configuration_error, validate_base_url, validate_identifier,
    validate_reasoning_variants,
};
use crate::error::ProviderError;

pub(super) fn resolve_model_selection<'a>(
    data: &'a UserConfigFile,
    selected: &ModelSelection,
) -> Result<(&'a UserConfigProvider, ModelConfigurationSnapshot), ProviderError> {
    let provider = data
        .providers
        .get(&selected.provider)
        .ok_or_else(|| configuration_error(format!("模型选择器指定的提供方不存在：{}", selected.provider)))?;
    let model = provider.models.get(&selected.model).ok_or_else(|| {
        configuration_error(format!(
            "模型选择器指定的模型未在提供方 {} 配置中声明：{}",
            selected.provider, selected.model
        ))
    })?;
    validate_identifier(&selected.provider, "提供方标识")?;
    validate_identifier(&selected.model, "模型标识")?;
    validate_base_url(&provider.base_url)?;
    api_key_header(&provider.api_key)?;
    let limits = resolve_model_definition(
        model,
        provider.api_protocol,
        &selected.model,
        selected.reasoning.as_deref(),
    )?;
    Ok((provider, limits))
}

pub(super) fn resolve_model_definition(
    model_file: &UserConfigModel,
    protocol: ProviderApiProtocol,
    model_name: &str,
    requested_variant: Option<&str>,
) -> Result<ModelConfigurationSnapshot, ProviderError> {
    let max_context_tokens = model_file.max_context_tokens;
    let max_output_tokens = model_file.max_output_tokens;
    let reasoning_variants = model_file.reasoning_variants.as_deref().unwrap_or_default();
    validate_reasoning_variants(protocol, reasoning_variants)?;
    if max_context_tokens == 0 || max_output_tokens == 0 {
        return Err(configuration_error(format!("模型 {model_name} 的上下文窗口和最大输出 Token 须大于 0")));
    }
    match protocol {
        ProviderApiProtocol::Responses if max_output_tokens < 16 => {
            return Err(configuration_error(format!(
                "Responses 模型 {model_name} 的最大输出 Token（{max_output_tokens}）须至少为 16"
            )));
        }
        ProviderApiProtocol::Messages | ProviderApiProtocol::Responses => {}
    }
    if max_output_tokens >= max_context_tokens {
        return Err(configuration_error(format!(
            "模型 {model_name} 的最大输出 Token（{max_output_tokens}）须小于上下文窗口（{max_context_tokens}）"
        )));
    }
    if let Some(value) = requested_variant
        && !reasoning_variants.iter().any(|variant| variant == value)
    {
        return Err(configuration_error(format!(
            "模型选择器指定的推理档位未在模型 {model_name} 配置中声明：{value}"
        )));
    }
    Ok(ModelConfigurationSnapshot { max_context_tokens, max_output_tokens })
}
