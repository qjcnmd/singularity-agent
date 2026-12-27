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
                    if let Some(locked) = fields.get_mut("locked").and_then(Value::as_array_mut) {
                        locked.retain(|field| field != "fork_context");
                    }
                }
                serde_json::from_value(settings)
            })
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SubagentSettings::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn normalize_model(settings: &mut SubagentSettings) {
    if let Some(model) = &mut settings.model {
        model.reasoning = None;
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

fn validate_settings(settings: &SubagentSettings, options: &SubagentOptions) -> Result<(), String> {
    if let Some(model) = &settings.model {
        let variants = model_variants(options, model)
            .ok_or_else(|| format!("子代理模型不可用：{}", selection_label(model)))?;
        if let Some(effort) = &settings.reasoning_effort
            && effort != "default"
            && !variants.contains(effort)
        {
            return Err(format!("所选模型不支持思考档位 {effort}"));
        }
    } else if let Some(effort) = &settings.reasoning_effort
        && effort != "default"
        && !options.models.iter().any(|model| model.reasoning_variants.contains(effort))
    {
        return Err(format!("所选模型不支持思考档位 {effort}"));
    }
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
    field: Field,
    locked: &BTreeSet<Field>,
    selected: &mut Option<BTreeSet<String>>,
    available: &[String],
    label: &str,
    notices: &mut Vec<String>,
    unavailable: &mut Vec<String>,
) {
    let Some(set) = selected.as_mut() else {
        return;
    };
    let prefix = if field == Field::Mcp { MCP_PREFIX } else { "" };
    let invalid: Vec<String> = set
        .iter()
        .filter(|id| !available.contains(id))
        .map(|id| format!("{prefix}{id}"))
        .collect();
    if invalid.is_empty() {
        return;
    }
    if locked.contains(&field) {
        unavailable.push(format!("已锁定的子代理{label}包含不可用项：{}", invalid.join("、")));
    } else {
        let invalid_ids: BTreeSet<String> = invalid.iter().cloned().collect();
        set.retain(|id| !invalid_ids.contains(&format!("{prefix}{id}")));
        notices.push(format!("已忽略子代理{label}中不可用的项：{}", invalid.join("、")));
    }
}

/// Resolves saved references against the current catalog and enabled MCP servers.
///
/// Unlocked invalid fields fall back and produce a notice; locked invalid fields keep their
/// stored value and mark the subagent module unavailable with an explicit reason.
fn resolve_loaded(
    settings: &SubagentSettings,
    options: &SubagentOptions,
    parent: Option<&ModelSelection>,
) -> SubagentOptions {
    let mut resolved = settings.clone();
    let mut notices = Vec::new();
    let mut unavailable = Vec::new();
    let locked = &settings.locked;
    if let Some(model) = &resolved.model
        && model_variants(options, model).is_none()
    {
        let label = selection_label(model);
        if locked.contains(&Field::Model) {
            unavailable.push(format!("已锁定的子代理默认模型 {label} 已不可用。"));
        } else {
            resolved.model = None;
            notices.push(format!("子代理模型 {label} 已不可用，已回退为跟随主代理。"));
        }
    }
    let model_ok = resolved.model.as_ref().is_none_or(|model| model_variants(options, model).is_some());
    if model_ok && let Some(effort) = resolved.reasoning_effort.clone().filter(|effort| effort != "default") {
        let effective = resolved.model.clone().or_else(|| parent.cloned());
        let supported = match effective.as_ref() {
            Some(selection) => {
                model_variants(options, selection).is_some_and(|variants| variants.contains(&effort))
            }
            None => options.models.iter().any(|model| model.reasoning_variants.contains(&effort)),
        };
        if !supported {
            if locked.contains(&Field::ReasoningEffort) {
                unavailable.push(format!("已锁定的子代理思考档位 {effort} 已不可用。"));
            } else {
                resolved.reasoning_effort = None;
                notices.push(format!("子代理思考档位 {effort} 已不可用，已回退为跟随主代理。"));
            }
        }
    }
    resolve_list(
        Field::Instructions,
        locked,
        &mut resolved.instructions,
        &options.instructions,
        "指令",
        &mut notices,
        &mut unavailable,
    );
    resolve_list(
        Field::Tools,
        locked,
        &mut resolved.tools,
        &options.tools,
        "工具",
        &mut notices,
        &mut unavailable,
    );
    resolve_list(
        Field::Mcp,
        locked,
        &mut resolved.mcp,
        &options.mcp,
        " MCP ",
        &mut notices,
        &mut unavailable,
    );
    let mut result = options.clone();
    result.settings = resolved;
    result.notice = (!notices.is_empty()).then(|| notices.join(" "));
    result.unavailable = (!unavailable.is_empty()).then(|| unavailable.join(" "));
    result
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
            normalize_model(&mut settings);
            validate_settings(&settings, &options)?;
            app_core::write_json_atomic(&self.home.join(CONFIG_FILE), &settings)
                .map_err(|e| format!("{CONFIG_FILE}: {e}"))?;
            return Ok(SubagentOptions { settings: settings.clone(), ..options });
        }
        let settings = read_settings(&self.home)?;
        let mut settings = settings;
        normalize_model(&mut settings);
        Ok(resolve_loaded(&settings, &options, None))
    }

    pub fn load_delegation(
        &self,
        parent: &ModelSelection,
        disabled: &[String],
        models: &ModelConfigManager,
        servers: Vec<String>,
        interactive_ui: bool,
    ) -> Result<Delegation, String> {
        let mut options = build_options(models, servers);
        if !interactive_ui {
            let todo = BuiltinToolName::Todo.module_id().expect("todo module id");
            options.tools.retain(|name| name != todo);
        }
        let settings = {
            let _guard = self.lock();
            read_settings(&self.home)?
        };
        let mut settings = settings;
        normalize_model(&mut settings);
        if !interactive_ui && let Some(tools) = &mut settings.tools {
            tools.remove(BuiltinToolName::Todo.module_id().expect("todo module id"));
        }
        let resolved = resolve_loaded(&settings, &options, Some(parent));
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
        description: Option<String>,
        agent_id: String,
    },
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
    instructions: Option<BTreeSet<String>>,
    tools: Option<BTreeSet<String>>,
    skills: Option<bool>,
    mcp: Option<BTreeSet<String>>,
}

fn list_schema(options: &[String]) -> Value {
    json!({"type":"array", "items":{"type":"string","enum": options}, "uniqueItems":true})
}

fn override_field(name: &str) -> Option<Field> {
    match name {
        "model" => Some(Field::Model),
        "reasoning_effort" => Some(Field::ReasoningEffort),
        "instructions" => Some(Field::Instructions),
        "tools" => Some(Field::Tools),
        "skills" => Some(Field::Skills),
        "mcp" => Some(Field::Mcp),
        _ => None,
    }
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
        let supported = |effort: &String| {
            model_variants(&self.options, model).is_some_and(|variants| variants.contains(effort))
        };
        self.options
            .settings
            .reasoning_effort
            .as_ref()
            .or(self.parent.reasoning.as_ref())
            .filter(|effort| supported(effort))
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

    fn candidate_models(&self) -> Vec<&SubagentModelOption> {
        let locked = self.options.settings.locked.contains(&Field::Model);
        let default = self.default_model();
        self.options
            .models
            .iter()
            .filter(|option| {
                !locked
                    || (option.selection.provider == default.provider
                        && option.selection.model == default.model)
            })
            .collect()
    }

    fn effort_options(&self) -> BTreeSet<&str> {
        self.candidate_models()
            .iter()
            .flat_map(|option| option.reasoning_variants.iter().map(String::as_str))
            .chain(["default"])
            .collect()
    }

    fn field_available(&self, field: Field) -> bool {
        match field {
            Field::Model => !self.candidate_models().is_empty(),
            Field::ReasoningEffort => self.effort_options().len() > 1,
            Field::Mcp => !self.options.mcp.is_empty(),
            Field::Instructions | Field::Tools | Field::Skills => true,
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
            "description":{"type":"string","description":"Short title shown to the user."},
            "agent_id":{"type":"string","description":"Continue an existing subagent with its original settings. Omit overrides."}
        });
        let candidates = self.candidate_models();
        let models: Vec<String> = candidates.iter().map(|o| selection_label(&o.selection)).collect();
        let efforts = self.effort_options();
        let mut defaults = serde_json::Map::new();
        let mut overrides = serde_json::Map::new();
        let fields = [
            (
                Field::Model,
                json!(model_label),
                json!({"type":"string","enum":models}),
                self.field_available(Field::Model),
            ),
            (
                Field::ReasoningEffort,
                json!(effort),
                json!({"type":"string","enum":efforts}),
                self.field_available(Field::ReasoningEffort),
            ),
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
                self.field_available(Field::Mcp),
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
              "description":"Omit unless the user or an instruction explicitly specifies a setting. Include only those settings. Lists replace defaults."
            });
        }
        let defaults = Value::Object(defaults);
        let locked = json!(s.locked);
        ToolDefinition {
            name: "subagent".into(),
            description: format!(
                "Delegate a self-contained task in the shared workspace. New subagents start without the parent conversation. Returns an ID immediately. Results arrive automatically. Subagents always have Bash and cannot delegate or ask the user directly.\nDefaults: {defaults}\nLocked: {locked}"
            ),
            parameters_schema: json!({"type":"object","properties":properties,"required":["prompt"],"additionalProperties":false}),
        }
    }

    pub fn resolve(&self, args: &Value) -> Result<DelegationRequest, String> {
        let input: Input = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        if input.prompt.trim().is_empty() || input.agent_id.as_ref().is_some_and(|id| id.trim().is_empty()) {
            return Err("prompt and any supplied agent_id must be nonempty.".into());
        }
        if let Some(agent_id) = input.agent_id {
            if args.get("overrides").is_some() {
                return Err("Omit overrides when using agent_id.".into());
            }
            return Ok(DelegationRequest::Resume {
                prompt: input.prompt,
                description: input.description,
                agent_id,
            });
        }
        let s = &self.options.settings;
        if let Some(values) = args.get("overrides") {
            let values = values.as_object().ok_or("Expected overrides object")?;
            for (name, value) in values {
                let available = override_field(name)
                    .filter(|field| !s.locked.contains(field) && self.field_available(*field));
                if available.is_none() || value.is_null() {
                    return Err(format!("Subagent setting '{name}' is locked or unavailable."));
                }
            }
        }
        let overrides = input.overrides;
        let selection = self.selection(overrides.model.as_deref(), overrides.reasoning_effort.as_deref())?;
        let options = &self.options;
        let mut disabled_modules = vec![
            BuiltinToolName::AskUserQuestion.module_id().expect("ask-user-question module id").into(),
            BuiltinToolName::Subagent.module_id().expect("subagent module id").into(),
        ];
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
            if prefix == MCP_PREFIX && !pin_mcp {
                // A missing server can reappear when the child reloads its own catalog.
                disabled_modules
                    .extend(self.disabled.iter().filter(|id| id.starts_with(MCP_PREFIX)).cloned());
                continue;
            }
            let selected = override_set.unwrap_or_else(|| self.enabled(default, choices, prefix));
            if let Some(unknown) = selected.iter().find(|id| !choices.contains(id)) {
                return Err(format!("Unavailable subagent option: {unknown}"));
            }
            disabled_modules.extend(
                choices.iter().filter(|id| !selected.contains(*id)).map(|id| format!("{prefix}{id}")),
            );
            if prefix == MCP_PREFIX {
                allowed_mcp = Some(selected.into_iter().collect());
            }
        }
        if !overrides.skills.unwrap_or_else(|| self.skills()) {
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
                .candidate_models()
                .into_iter()
                .find(|option| selection_label(&option.selection) == label)
                .map(|option| option.selection.clone())
                .or_else(|| {
                    self.options
                        .models
                        .iter()
                        .find(|option| selection_label(&option.selection) == label)
                        .map(|option| option.selection.clone())
                })
                .ok_or_else(|| format!("Unavailable model: {label}"))?,
            None => default,
        };
        let variants = model_variants(&self.options, &selected)
            .ok_or_else(|| format!("Unavailable model: {}", selection_label(&selected)))?;
        let effort = match effort {
            Some(effort) => effort,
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
