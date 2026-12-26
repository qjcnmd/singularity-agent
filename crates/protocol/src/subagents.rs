use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::ModelSelection;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentField {
    Model,
    ReasoningEffort,
    ForkContext,
    Instructions,
    Tools,
    Skills,
    Mcp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct SubagentSettings {
    pub model: Option<ModelSelection>,
    pub reasoning_effort: Option<String>,
    pub fork_context: bool,
    pub instructions: Option<BTreeSet<String>>,
    pub tools: Option<BTreeSet<String>>,
    pub skills: Option<bool>,
    pub mcp: Option<BTreeSet<String>>,
    pub locked: BTreeSet<SubagentField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubagentModelOption {
    pub selection: ModelSelection,
    pub reasoning_variants: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentOptions {
    pub settings: SubagentSettings,
    pub models: Vec<SubagentModelOption>,
    pub tools: Vec<String>,
    pub instructions: Vec<String>,
    pub mcp: Vec<String>,
    /// Hint shown when an unlocked saved reference became invalid and fell back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Reason the subagent module is unavailable because a locked reference is invalid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}
