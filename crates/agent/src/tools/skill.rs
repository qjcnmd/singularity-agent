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
        description: "Load the complete instructions of an available skill by name. The result includes the skill's base directory, from which its relative resources are resolved. Skip calling this if a <skill> block for the same skill is already present in this turn.".to_string(),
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
        Some(skill) => skill.load_instructions().map_or_else(error_result, ToolExecution::text),
        None => error_result(format!("Unknown skill: {}", args.name)),
    }
}
