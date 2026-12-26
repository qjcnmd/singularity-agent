use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use model::{ModelConfigManager, ToolDefinition};
use protocol::{BuiltinToolName, ModelSelection, SubagentField as Field, SubagentOptions, SubagentSettings};
use serde::Deserialize;
use serde_json::{Value, json};

use super::modules::{
    GLOBAL_INSTRUCTIONS, MCP_PREFIX, PROJECT_INSTRUCTIONS, SKILLS_MODULE_ID, WEB_MODULE_ID,
};
use crate::tools::{BuiltinToolGroup, tool_policy};

const CONFIG_FILE: &str = "subagents.json";

fn model_key(provider: &str, model: &str) -> String {
    let provider = provider.replace('%', "%25").replace('/', "%2F");
    format!("{provider}/{model}")
}

fn read_settings(home: &Path) -> Result<SubagentSettings, String> {
    let path = home.join(CONFIG_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(app_core::strip_utf8_bom(&text))
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SubagentSettings::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn settings(
    home: &Path,
    models: &ModelConfigManager,
    servers: Vec<String>,
    change: Option<SubagentSettings>,
) -> Result<SubagentOptions, String> {
    let save = change.is_some();
    let settings = match change {
        Some(value) => value,
        None => read_settings(home)?,
    };
    let catalog = models.redacted_catalog();
    let mut choices = BTreeMap::new();
    for provider in catalog.providers {
        for model in provider.models {
            choices.insert(
                model_key(&provider.provider_id, &model.model_id),
                model.reasoning_variants.unwrap_or_default(),
            );
        }
    }
    let mut tools = Vec::new();
    for &tool in BuiltinToolName::ALL {
        if let BuiltinToolGroup::Static(meta) = tool_policy(tool).group
            && !meta.locked
            && tool != BuiltinToolName::AskUserQuestion
        {
            tools.push(meta.module_id.to_owned());
        }
    }
    if catalog.web_search.credential_configured {
        tools.push(WEB_MODULE_ID.to_owned());
    }
    let options = SubagentOptions {
        settings,
        models: choices,
        tools,
        instructions: vec![GLOBAL_INSTRUCTIONS.into(), PROJECT_INSTRUCTIONS.into()],
        mcp: servers,
    };
    if save {
        validate_settings(&options)?;
        app_core::write_json_atomic(&home.join(CONFIG_FILE), &options.settings)
            .map_err(|e| format!("{CONFIG_FILE}: {e}"))?;
    }
    Ok(options)
}

fn validate_settings(options: &SubagentOptions) -> Result<(), String> {
    let s = &options.settings;
    if let Some(name) = &s.model
        && !options.models.contains_key(name)
    {
        return Err(format!("子代理模型不可用：{name}"));
    }
    if let Some(effort) = &s.reasoning_effort
        && effort != "default"
        && !options
            .models
            .iter()
            .any(|(key, tiers)| s.model.as_ref().is_none_or(|m| m == key) && tiers.contains(effort))
    {
        return Err(format!("所选模型不支持思考档位 {effort}"));
    }
    for (selected, available) in [
        (&s.tools, &options.tools),
        (&s.instructions, &options.instructions),
        (&s.mcp, &options.mcp),
    ] {
        if let Some(unknown) = selected.iter().flatten().find(|id| !available.contains(id)) {
            return Err(format!("子代理配置项不可用：{unknown}"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Delegation {
    options: SubagentOptions,
    parent: ModelSelection,
    disabled: Vec<String>,
}

#[derive(Debug)]
pub struct DelegationRequest {
    pub prompt: String,
    pub description: Option<String>,
    pub agent_id: Option<String>,
    pub selection: ModelSelection,
    pub disabled_modules: Vec<String>,
    pub allowed_mcp: Option<Vec<String>>,
    pub fork_context: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    prompt: String,
    description: Option<String>,
    agent_id: Option<String>,
    #[serde(default)]
    overrides: Overrides,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Overrides {
    model: Option<String>,
    reasoning_effort: Option<String>,
    fork_context: Option<bool>,
    instructions: Option<BTreeSet<String>>,
    tools: Option<BTreeSet<String>>,
    skills: Option<bool>,
    mcp: Option<BTreeSet<String>>,
}

fn list_schema(options: &[String]) -> Value {
    json!({"type":"array", "items":{"type":"string","enum": options}, "uniqueItems":true})
}

impl Delegation {
    pub fn load(
        home: &Path,
        parent: &ModelSelection,
        disabled: &[String],
        models: &ModelConfigManager,
        servers: Vec<String>,
        interactive_ui: bool,
    ) -> Result<Self, String> {
        let mut options = settings(home, models, servers, None)?;
        if !interactive_ui {
            options.tools.retain(|name| name != "todo");
            if let Some(tools) = &mut options.settings.tools {
                tools.remove("todo");
            }
        }
        Ok(Self {
            options,
            parent: parent.clone(),
            disabled: disabled.to_vec(),
        })
    }

    fn default_model(&self) -> String {
        self.options
            .settings
            .model
            .clone()
            .unwrap_or_else(|| model_key(&self.parent.provider, &self.parent.model))
    }

    fn default_effort(&self, model: &str) -> &str {
        if let Some(v) = &self.options.settings.reasoning_effort {
            return v;
        }
        self.parent
            .reasoning
            .as_ref()
            .filter(|r| self.options.models.get(model).is_some_and(|tiers| tiers.contains(r)))
            .map_or("default", String::as_str)
    }

    fn enabled(
        &self,
        selected: &Option<BTreeSet<String>>,
        choices: &[String],
        prefix: &str,
    ) -> BTreeSet<String> {
        selected.clone().unwrap_or_else(|| {
            choices
                .iter()
                .filter(|id| !self.disabled.contains(&format!("{prefix}{id}")))
                .cloned()
                .collect()
        })
    }

    fn skills(&self) -> bool {
        self.options
            .settings
            .skills
            .unwrap_or_else(|| !self.disabled.iter().any(|id| id == SKILLS_MODULE_ID))
    }

    pub fn schema(&self) -> ToolDefinition {
        let options = &self.options;
        let s = &options.settings;
        let model = self.default_model();
        let effort = self.default_effort(&model);
        let mut properties = json!({
            "prompt":{"type":"string","minLength":1},
            "description":{"type":"string","description":"Short task title"},
            "agent_id":{"type":"string","description":"Continue a finished child with its original configuration. No overrides."}
        });
        let candidates = options
            .models
            .iter()
            .filter(|(name, tiers)| {
                (!s.locked.contains(&Field::Model) || **name == model)
                    && (!s.locked.contains(&Field::ReasoningEffort)
                        || effort == "default"
                        || tiers.iter().any(|v| v == effort))
            })
            .collect::<Vec<_>>();
        let models = candidates.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>();
        let efforts = candidates
            .iter()
            .flat_map(|(_, values)| values.iter().map(String::as_str))
            .chain(["default"])
            .collect::<BTreeSet<_>>();
        let mut defaults = serde_json::Map::new();
        let mut overrides = serde_json::Map::new();
        let fields = [
            (Field::Model, json!(model), json!({"type":"string","enum":models}), !models.is_empty()),
            (
                Field::ReasoningEffort,
                json!(effort),
                json!({"type":"string","enum":efforts}),
                efforts.len() > 1,
            ),
            (Field::ForkContext, json!(s.fork_context), json!({"type":"boolean"}), true),
            (
                Field::Instructions,
                json!(self.enabled(&s.instructions, &options.instructions, "")),
                list_schema(&options.instructions),
                true,
            ),
            (
                Field::Tools,
                json!(self.enabled(&s.tools, &options.tools, "")),
                list_schema(&options.tools),
                true,
            ),
            (Field::Skills, json!(self.skills()), json!({"type":"boolean"}), true),
            (
                Field::Mcp,
                json!(self.enabled(&s.mcp, &options.mcp, MCP_PREFIX)),
                list_schema(&options.mcp),
                !options.mcp.is_empty(),
            ),
        ];
        for (field, default, schema, available) in fields {
            let name = json!(field);
            let name = name.as_str().expect("field names serialize as strings");
            defaults.insert(name.to_owned(), default);
            if !s.locked.contains(&field) && available {
                overrides.insert(name.to_owned(), schema);
            }
        }
        if !overrides.is_empty() {
            properties["overrides"] = json!({
              "type":"object", "properties":overrides, "additionalProperties":false,
              "description":"Omit unless the user or an applicable instruction explicitly specifies a child setting. Only include those settings. Lists replace the entire selection."
            });
        }
        let defaults = Value::Object(defaults);
        let locked = json!(s.locked);
        ToolDefinition {
            name: "subagent".into(),
            description: format!(
                "Delegate asynchronously. Send a self-contained task. Results arrive automatically; do not poll. Use send_message for a running child. Normally pass only prompt and description. A request to use agents does not request any settings changes. Bash is always enabled. Children cannot delegate or ask the user directly. Defaults: {defaults}. Locked: {locked}."
            ),
            parameters_schema: json!({"type":"object","properties":properties,"required":["prompt"],"additionalProperties":false}),
        }
    }

    pub fn resolve(&self, args: &Value) -> Result<DelegationRequest, String> {
        let input: Input = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        if input.prompt.trim().is_empty() || input.agent_id.as_ref().is_some_and(|id| id.trim().is_empty()) {
            return Err("Expected a non-empty prompt and agent ID if provided.".into());
        }
        if let Some(values) = args.get("overrides") {
            if input.agent_id.is_some() {
                return Err("Existing subagents keep their original settings.".into());
            }
            let schema = self.schema();
            let fields = &schema.parameters_schema["properties"]["overrides"]["properties"];
            for (name, value) in values.as_object().ok_or("Expected overrides object")? {
                if fields.get(name).is_none() || value.is_null() {
                    return Err(format!("Subagent setting '{name}' is locked or unavailable."));
                }
            }
        }
        if input.agent_id.is_some() {
            return Ok(DelegationRequest {
                prompt: input.prompt,
                description: input.description,
                agent_id: input.agent_id,
                selection: self.parent.clone(),
                disabled_modules: Vec::new(),
                allowed_mcp: None,
                fork_context: false,
            });
        }
        let overrides = input.overrides;
        let selection = self.selection(overrides.model, overrides.reasoning_effort.as_deref())?;
        let options = &self.options;
        let s = &options.settings;
        let mut disabled_modules = vec!["ask-user-question".into(), "subagent".into()];
        let pin_mcp = overrides.mcp.is_some() || s.mcp.is_some() || s.locked.contains(&Field::Mcp);
        let mut allowed_mcp = None;
        // Preserve exclusions even if web credentials or new servers appear after launch.
        if !options.tools.iter().any(|id| id == WEB_MODULE_ID)
            && (overrides.tools.is_some()
                || s.tools.is_some()
                || s.locked.contains(&Field::Tools)
                || self.disabled.iter().any(|id| id == WEB_MODULE_ID))
        {
            disabled_modules.push(WEB_MODULE_ID.to_owned());
        }
        for (override_set, default, choices, prefix) in [
            (overrides.instructions, &s.instructions, &options.instructions, ""),
            (overrides.tools, &s.tools, &options.tools, ""),
            (overrides.mcp, &s.mcp, &options.mcp, MCP_PREFIX),
        ] {
            let selected = override_set.unwrap_or_else(|| self.enabled(default, choices, prefix));
            if let Some(unknown) = selected.iter().find(|id| !choices.contains(id)) {
                return Err(format!("Unavailable subagent option: {unknown}"));
            }
            disabled_modules.extend(
                choices.iter().filter(|id| !selected.contains(*id)).map(|id| format!("{prefix}{id}")),
            );
            if prefix == MCP_PREFIX && pin_mcp {
                allowed_mcp = Some(selected.into_iter().collect());
            }
        }
        if !overrides.skills.unwrap_or_else(|| self.skills()) {
            disabled_modules.push(SKILLS_MODULE_ID.into());
        }
        Ok(DelegationRequest {
            prompt: input.prompt,
            description: input.description,
            agent_id: None,
            selection,
            disabled_modules,
            allowed_mcp,
            fork_context: overrides.fork_context.unwrap_or(s.fork_context),
        })
    }

    fn selection(&self, model: Option<String>, effort: Option<&str>) -> Result<ModelSelection, String> {
        let model = model.unwrap_or_else(|| self.default_model());
        let tiers = self.options.models.get(&model).ok_or_else(|| format!("Unavailable model: {model}"))?;
        let effort = effort.unwrap_or_else(|| self.default_effort(&model));
        if effort != "default" && !tiers.iter().any(|tier| tier == effort) {
            return Err(format!("{model} does not support {effort}. Available: {tiers:?} or default."));
        }
        let (provider, model) = model.split_once('/').ok_or("Expected provider/model")?;
        Ok(ModelSelection {
            provider: provider.replace("%2F", "/").replace("%25", "%"),
            model: model.into(),
            reasoning: (effort != "default").then(|| effort.into()),
        })
    }
}
