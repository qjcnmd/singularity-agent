use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::configuration_error;
use crate::USER_CONFIG_FILE_NAME;
use crate::error::ProviderError;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UserConfigFile<Web = UserConfigWebSearch> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) default_model: Option<protocol::ModelSelection>,
    #[serde(default)]
    pub(super) providers: BTreeMap<String, UserConfigProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) web_search: Option<Web>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UserConfigWebSearch {
    #[serde(default)]
    pub(super) base_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) api_key: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UserConfigProvider {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) api_key: String,
    pub(super) api_protocol: protocol::ProviderApiProtocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) display_name: Option<String>,
    pub(super) base_url: String,
    #[serde(default)]
    pub(super) models: BTreeMap<String, UserConfigModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UserConfigModel {
    pub(super) max_context_tokens: u32,
    pub(super) max_output_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) reasoning_variants: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) icon: Option<String>,
}

pub(super) fn read_user_config_file(directory: &Path) -> Result<Option<UserConfigFile>, ProviderError> {
    read_config(directory, false)
}

pub(super) fn read_model_config(directory: &Path) -> Result<Option<UserConfigFile>, ProviderError> {
    read_config(directory, true)
}

fn read_config(directory: &Path, models_only: bool) -> Result<Option<UserConfigFile>, ProviderError> {
    let path = directory.join(USER_CONFIG_FILE_NAME);
    let config_text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(configuration_error(format!("无法读取模型配置 {}：{error}", path.display())));
        }
    };
    let config_text = app_core::strip_utf8_bom(&config_text);
    let parsed = serde_json::from_str(config_text);
    // Never use the partial view for read-modify-write operations.
    if models_only
        && parsed.is_err()
        && let Ok(models) = serde_json::from_str::<UserConfigFile<serde::de::IgnoredAny>>(config_text)
    {
        tracing::warn!("ignoring malformed web_search section while reading models");
        return Ok(Some(UserConfigFile {
            default_model: models.default_model,
            providers: models.providers,
            web_search: None,
        }));
    }
    let config: UserConfigFile = parsed.map_err(|error| {
        let reason = match error.classify() {
            serde_json::error::Category::Io => "读取失败",
            serde_json::error::Category::Syntax => "JSON 语法错误",
            serde_json::error::Category::Data => "配置字段无效",
            serde_json::error::Category::Eof => "内容不完整",
        };
        configuration_error(format!(
            "模型配置无效（{reason}）：{}，第 {} 行，第 {} 列",
            path.display(),
            error.line(),
            error.column()
        ))
    })?;
    Ok(Some(config))
}

pub(super) fn write_user_config_file(directory: &Path, config: &UserConfigFile) -> Result<(), ProviderError> {
    let path = directory.join(USER_CONFIG_FILE_NAME);
    app_core::write_json_atomic(&path, config)
        .map_err(|error| configuration_error(format!("无法保存模型配置 {}：{error}", path.display())))
}
