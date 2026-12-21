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
        description: "Pause and ask the user for missing information or a decision. Options are optional (the UI always allows custom text); use multiSelect when choices can coexist. A skipped: true answer means the user skipped that question.".to_string(),
        parameters_schema: json!({
            "type": "object", "additionalProperties": false, "required": ["questions"],
            "properties": { "questions": { "type": "array", "minItems": 1, "items": {
                "type": "object", "additionalProperties": false, "required": ["id", "question"],
                "properties": {
                    "id": {"type": "string", "description": "Unique ID in this request"},
                    "question": {"type": "string", "description": "Question text"},
                    "multiSelect": {"type": "boolean", "default": false, "description": "Allow multiple selections"},
                    "options": {"type": "array", "description": "Optional choices", "items": {
                        "type": "object", "additionalProperties": false, "required": ["label"],
                        "properties": {"label": {"type": "string"}, "description": {"type": "string"}}
                    }}
                }
            }}}
        }),
    }
}
