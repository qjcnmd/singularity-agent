use protocol::UserQuestion;
use serde::Deserialize;
use serde_json::json;

use super::registry::{ToolExecution, error_result};
use protocol::BuiltinToolName;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QuestionArgs {
    pub questions: Vec<UserQuestion>,
}

impl QuestionArgs {
    pub(crate) fn validate(self) -> Result<Self, ToolExecution> {
        let mut ids = std::collections::HashSet::new();
        if self.questions.is_empty() {
            return Err(error_result("questions must not be empty"));
        }
        for question in &self.questions {
            if question.id.trim().is_empty()
                || question.question.trim().is_empty()
                || !ids.insert(&question.id)
            {
                return Err(error_result("Each question needs a unique, nonempty id and question text"));
            }
            let mut labels = std::collections::HashSet::new();
            if question
                .options
                .iter()
                .any(|option| option.label.trim().is_empty() || !labels.insert(&option.label))
            {
                return Err(error_result("Option labels must be nonempty and unique within each question"));
            }
        }
        Ok(self)
    }
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::AskUserQuestion.as_str().to_string(),
        description: "Ask the user for missing information or a decision that genuinely requires their input. Execution pauses until the user submits answers or stops the task. Ask concise, self-contained questions; options are optional and users can always enter custom text (do not add a manual \"Other\" option). Put a recommended option first and label it when useful. Use multiSelect for choices that can coexist. Do not use this tool for facts you can inspect yourself or routine implementation decisions. An answer with skipped: true means the user skipped that question: continue without it, do not ask it again, and do not treat the skip as permission or agreement.".to_string(),
        parameters_schema: json!({
            "type": "object", "additionalProperties": false, "required": ["questions"],
            "properties": { "questions": { "type": "array", "minItems": 1, "items": {
                "type": "object", "additionalProperties": false, "required": ["id", "question"],
                "properties": {
                    "id": {"type": "string", "description": "Unique identifier within this request"},
                    "question": {"type": "string", "description": "Concise, self-contained question for the user"},
                    "multiSelect": {"type": "boolean", "default": false, "description": "Allow selecting multiple options when choices can coexist"},
                    "options": {"type": "array", "description": "Optional choices (users can always enter custom text)", "items": {
                        "type": "object", "additionalProperties": false, "required": ["label"],
                        "properties": {"label": {"type": "string"}, "description": {"type": "string"}}
                    }}
                }
            }}}
        }),
    }
}
