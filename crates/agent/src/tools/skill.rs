use app_core::skills::SkillCatalog;
use serde::Deserialize;
use serde_json::json;

use super::registry::{ToolExecution, error_result};
use protocol::BuiltinToolName;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillArgs {
    pub(crate) name: String,
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::Skill.as_str().to_string(),
        description: "Load the full instructions for an available skill by name, including its base directory for resolving relative resources.".to_string(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Skill name from the available skills list" },
            },
            "required": ["name"],
            "additionalProperties": false,
        }),
    }
}

pub(crate) fn execute(args: &SkillArgs, catalog: &SkillCatalog) -> ToolExecution {
    match catalog.model_skills().find(|skill| skill.name == args.name) {
        Some(skill) => match skill.load_instructions() {
            Ok(text) => ToolExecution::text(text).with_injected(model::InjectedBlock::skill(
                skill.name.clone(),
                Some(app_core::display_path(&skill.path)),
            )),
            Err(error) => error_result(error),
        },
        None => error_result(format!("Unknown skill: {}", args.name)),
    }
}
