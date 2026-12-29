use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use model::{ModelConfigManager, ToolDefinition};
use protocol::{
    BuiltinToolName, ModelSelection, SubagentField as Field, SubagentModelOption, SubagentOptions,
    SubagentSettings,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::modules::{
    GLOBAL_INSTRUCTIONS, MCP_PREFIX, PROJECT_INSTRUCTIONS, SKILLS_MODULE_ID, WEB_MODULE_ID,
};
use crate::tools::{BuiltinToolGroup, tool_policy};

const CONFIG_FILE: &str = "subagents.json";

fn config_lock(home: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = locks.lock().expect("subagent config lock registry poisoned");
    Arc::clone(guard.entry(home.to_path_buf()).or_default())
}

fn read_settings(home: &Path) -> Result<SubagentSettings, String> {
    let path = home.join(CONFIG_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<Value>(app_core::strip_utf8_bom(&text))
            .and_then(|mut settings| {
                if let Some(fields) = settings.as_object_mut() {
                    fields.remove("forkContext");
                    fields.remove("locked");
                }
                serde_json::from_value(settings)
            })
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SubagentSettings::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn normalize_settings(settings: &mut SubagentSettings) {
    if let Some(model) = &mut settings.model {
        model.reasoning = None;
    } else {
        settings.reasoning_effort = None;
    }
}

fn selection_label(selection: &ModelSelection) -> String {
    format!("{}/{}", selection.provider, selection.model)
}

fn model_variants<'a>(options: &'a SubagentOptions, selection: &ModelSelection) -> Option<&'a [String]> {
    options
        .models
        .iter()
        .find(|option| {
            option.selection.provider == selection.provider && option.selection.model == selection.model
        })
        .map(|option| option.reasoning_variants.as_slice())
}

fn build_options(models: &ModelConfigManager, servers: Vec<String>) -> SubagentOptions {
    let catalog = models.redacted_catalog();
    let models = catalog
        .providers
        .into_iter()
        .flat_map(|provider| {
            provider.models.into_iter().map(move |model| SubagentModelOption {
                selection: ModelSelection {
                    provider: provider.provider_id.clone(),
                    model: model.model_id,
                    reasoning: None,
                },
                reasoning_variants: model.reasoning_variants.unwrap_or_default(),
            })
        })
        .collect();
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
    SubagentOptions {
        settings: SubagentSettings::default(),
        models,
        tools,
        instructions: vec![GLOBAL_INSTRUCTIONS.into(), PROJECT_INSTRUCTIONS.into()],
        mcp: servers,
        notice: None,
        unavailable: None,
    }
}

fn validate_model(settings: &SubagentSettings, options: &SubagentOptions) -> Result<(), String> {
    if let Some(model) = &settings.model {
        let variants = model_variants(options, model)
            .ok_or_else(|| format!("子代理模型不可用：{}", selection_label(model)))?;
        if let Some(effort) = &settings.reasoning_effort
            && effort != "default"
            && !variants.contains(effort)
        {
            return Err(format!("所选模型不支持思考档位 {effort}"));
        }
    }
    Ok(())
}

fn validate_settings(settings: &SubagentSettings, options: &SubagentOptions) -> Result<(), String> {
    validate_model(settings, options)?;
    for (selected, available) in [
        (&settings.tools, &options.tools),
        (&settings.instructions, &options.instructions),
        (&settings.mcp, &options.mcp),
    ] {
        if let Some(unknown) = selected.iter().flatten().find(|id| !available.contains(id)) {
            return Err(format!("子代理配置项不可用：{unknown}"));
        }
    }
    Ok(())
}

fn resolve_list(
    selected: &mut Option<BTreeSet<String>>,
    available: &[String],
    label: &str,
    notices: &mut Vec<String>,
) {
    let Some(set) = selected.as_mut() else {
        return;
    };
    let mut invalid = Vec::new();
    set.retain(|id| {
        if available.contains(id) {
            true
        } else {
            invalid.push(id.clone());
            false
        }
    });
    if !invalid.is_empty() {
        notices.push(format!("已忽略子代理{label}中不可用的项：{}", invalid.join("、")));
    }
}

/// Ignore missing modules without silently changing a user-selected model or effort.
fn resolve_loaded(mut settings: SubagentSettings, mut options: SubagentOptions) -> SubagentOptions {
    let mut notices = Vec::new();
    options.unavailable = validate_model(&settings, &options).err();
    resolve_list(&mut settings.instructions, &options.instructions, "指令", &mut notices);
    resolve_list(&mut settings.tools, &options.tools, "工具", &mut notices);
    resolve_list(&mut settings.mcp, &options.mcp, " MCP ", &mut notices);
    options.settings = settings;
    options.notice = (!notices.is_empty()).then(|| notices.join(" "));
    options
}

/// Handle to the single locked `subagents.json` manager for one data directory.
#[derive(Clone, Debug)]
pub struct SubagentConfig {
    home: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl SubagentConfig {
    pub fn open(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            lock: config_lock(home),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().expect("subagent config lock poisoned")
    }

    pub fn settings(
        &self,
        models: &ModelConfigManager,
        servers: Vec<String>,
        change: Option<SubagentSettings>,
    ) -> Result<SubagentOptions, String> {
        let _guard = self.lock();
        let options = build_options(models, servers);
        if let Some(mut settings) = change {
            normalize_settings(&mut settings);
            validate_settings(&settings, &options)?;
            app_core::write_json_atomic(&self.home.join(CONFIG_FILE), &settings)
                .map_err(|e| format!("{CONFIG_FILE}: {e}"))?;
            return Ok(SubagentOptions { settings, ..options });
        }
        let mut settings = read_settings(&self.home)?;
        normalize_settings(&mut settings);
        Ok(resolve_loaded(settings, options))
    }

    pub fn load_delegation(
        &self,
        parent: &ModelSelection,
        disabled: &[String],
        models: &ModelConfigManager,
        mut servers: Vec<String>,
        interactive_ui: bool,
    ) -> Result<Delegation, String> {
        // The editor keeps malformed IDs for repair. Only server names may enter a tool schema.
        servers.retain(|id| mcp::is_server_id(id));
        let mut options = build_options(models, servers);
        if !interactive_ui {
            let todo = BuiltinToolName::Todo.module_id().expect("todo module id");
            options.tools.retain(|name| name != todo);
        }
        let mut settings = {
            let _guard = self.lock();
            read_settings(&self.home)?
        };
        normalize_settings(&mut settings);
        if !interactive_ui && let Some(tools) = &mut settings.tools {
            tools.remove(BuiltinToolName::Todo.module_id().expect("todo module id"));
        }
        let resolved = resolve_loaded(settings, options);
        if let Some(reason) = &resolved.unavailable {
            return Err(reason.clone());
        }
        Ok(Delegation {
            options: resolved,
            parent: parent.clone(),
            disabled: disabled.to_vec(),
        })
    }
}

pub fn settings(
    home: &Path,
    models: &ModelConfigManager,
    servers: Vec<String>,
    change: Option<SubagentSettings>,
) -> Result<SubagentOptions, String> {
    SubagentConfig::open(home).settings(models, servers, change)
}

#[derive(Debug, Clone)]
pub struct Delegation {
    options: SubagentOptions,
    parent: ModelSelection,
    disabled: Vec<String>,
}

#[derive(Debug)]
pub enum DelegationRequest {
    New {
        prompt: String,
        description: Option<String>,
        selection: ModelSelection,
        disabled_modules: Vec<String>,
        allowed_mcp: Option<Vec<String>>,
    },
    Resume {
        prompt: String,
        agent_id: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    prompt: String,
    description: Option<String>,
    #[serde(default)]
    overrides: BTreeMap<Field, String>,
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
        SubagentConfig::open(home).load_delegation(parent, disabled, models, servers, interactive_ui)
    }

    fn default_model(&self) -> ModelSelection {
        self.options.settings.model.clone().unwrap_or_else(|| self.parent.clone())
    }

    fn default_effort(&self, model: &ModelSelection) -> &str {
        let settings = &self.options.settings;
        if settings.model.is_some() {
            return settings.reasoning_effort.as_deref().unwrap_or("default");
        }
        self.parent
            .reasoning
            .as_ref()
            .filter(|effort| {
                model_variants(&self.options, model).is_some_and(|variants| variants.contains(effort))
            })
            .map_or("default", String::as_str)
    }

    fn default_selection(&self) -> ModelSelection {
        let model = self.default_model();
        let effort = self.default_effort(&model);
        let mut selection = ModelSelection {
            provider: model.provider,
            model: model.model,
            reasoning: None,
        };
        if effort != "default" {
            selection.reasoning = Some(effort.to_owned());
        }
        selection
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

    fn effort_options(&self) -> BTreeSet<&str> {
        self.options
            .models
            .iter()
            .flat_map(|option| option.reasoning_variants.iter().map(String::as_str))
            .chain(["default"])
            .collect()
    }

    fn can_override(&self, field: Field) -> bool {
        self.options.settings.model.is_none()
            && match field {
                Field::Model => !self.options.models.is_empty(),
                Field::ReasoningEffort => self.effort_options().len() > 1,
                _ => false,
            }
    }

    pub fn schema(&self) -> ToolDefinition {
        let options = &self.options;
        let s = &options.settings;
        let default = self.default_selection();
        let model_label = selection_label(&default);
        let effort = default.reasoning.as_deref().unwrap_or("default");
        let mut properties = json!({
            "prompt":{"type":"string","minLength":1},
            "description":{"type":"string","description":"Title for the new subagent."}
        });
        let defaults = json!({
            "model": model_label,
            "reasoning_effort": effort,
            "instructions": self.enabled(&s.instructions, &options.instructions, ""),
            "tools": self.enabled(&s.tools, &options.tools, ""),
            "skills": self.skills(),
            "mcp": self.enabled(&s.mcp, &options.mcp, MCP_PREFIX),
        });
        let mut overrides = serde_json::Map::new();
        if self.can_override(Field::Model) {
            let models: Vec<_> = options.models.iter().map(|o| selection_label(&o.selection)).collect();
            overrides.insert("model".into(), json!({"type":"string","enum":models}));
        }
        if self.can_override(Field::ReasoningEffort) {
            overrides
                .insert("reasoning_effort".into(), json!({"type":"string","enum":self.effort_options()}));
        }
        if !overrides.is_empty() {
            properties["overrides"] = json!({
              "type":"object", "properties":overrides, "additionalProperties":false,
              "description":"Omit unless the user or an instruction explicitly specifies a setting. Include only those settings."
            });
        }
        ToolDefinition {
            name: "subagent".into(),
            description: format!(
                "Delegate a self-contained task in the shared workspace. New subagents start without the parent conversation. Returns an ID immediately. Results arrive automatically. Subagents always have Bash and cannot delegate or ask the user directly.\nDefaults: {defaults}"
            ),
            parameters_schema: json!({"type":"object","properties":properties,"required":["prompt"],"additionalProperties":false}),
        }
    }

    pub fn resolve(&self, args: &Value) -> Result<DelegationRequest, String> {
        let input: Input = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        if input.prompt.trim().is_empty() {
            return Err("prompt must be nonempty.".into());
        }
        let s = &self.options.settings;
        for &field in input.overrides.keys() {
            if !self.can_override(field) {
                return Err(format!("Subagent setting {} is locked or unavailable.", json!(field)));
            }
        }
        let selection = self.selection(
            input.overrides.get(&Field::Model).map(String::as_str),
            input.overrides.get(&Field::ReasoningEffort).map(String::as_str),
        )?;
        let options = &self.options;
        let mut disabled_modules = vec![
            BuiltinToolName::AskUserQuestion.module_id().expect("ask-user-question module id").into(),
            BuiltinToolName::Subagent.module_id().expect("subagent module id").into(),
        ];
        let mut allowed_mcp = None;
        if !options.tools.iter().any(|id| id == WEB_MODULE_ID)
            && (s.tools.is_some() || self.disabled.iter().any(|id| id == WEB_MODULE_ID))
        {
            disabled_modules.push(WEB_MODULE_ID.to_owned());
        }
        for (default, choices, prefix) in [
            (&s.instructions, &options.instructions, ""),
            (&s.tools, &options.tools, ""),
            (&s.mcp, &options.mcp, MCP_PREFIX),
        ] {
            if prefix == MCP_PREFIX && default.is_none() {
                // A missing server can reappear when the child reloads its own catalog.
                disabled_modules
                    .extend(self.disabled.iter().filter(|id| id.starts_with(MCP_PREFIX)).cloned());
                continue;
            }
            let selected = self.enabled(default, choices, prefix);
            disabled_modules.extend(
                choices.iter().filter(|id| !selected.contains(*id)).map(|id| format!("{prefix}{id}")),
            );
            if prefix == MCP_PREFIX {
                allowed_mcp = Some(selected.into_iter().collect());
            }
        }
        if !self.skills() {
            disabled_modules.push(SKILLS_MODULE_ID.into());
        }
        Ok(DelegationRequest::New {
            prompt: input.prompt,
            description: input.description,
            selection,
            disabled_modules,
            allowed_mcp,
        })
    }

    fn selection(&self, model: Option<&str>, effort: Option<&str>) -> Result<ModelSelection, String> {
        let default = self.default_model();
        let selected = match model {
            Some(label) => self
                .options
                .models
                .iter()
                .find(|option| selection_label(&option.selection) == label)
                .map(|option| option.selection.clone())
                .ok_or_else(|| format!("Unavailable model: {label}"))?,
            None => default,
        };
        let variants = model_variants(&self.options, &selected)
            .ok_or_else(|| format!("Unavailable model: {}", selection_label(&selected)))?;
        let effort = match effort {
            Some(effort) => effort,
            None if model.is_some() => "default",
            None => self.default_effort(&selected),
        };
        if effort != "default" && !variants.iter().any(|tier| tier == effort) {
            return Err(format!(
                "{} does not support {effort}. Available: {variants:?} or default.",
                selection_label(&selected)
            ));
        }
        Ok(ModelSelection {
            provider: selected.provider,
            model: selected.model,
            reasoning: (effort != "default").then(|| effort.to_owned()),
        })
    }
}
