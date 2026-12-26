use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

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
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub fork_context: bool,
    pub instructions: Option<BTreeSet<String>>,
    pub tools: Option<BTreeSet<String>>,
    pub skills: Option<bool>,
    pub mcp: Option<BTreeSet<String>>,
    pub locked: BTreeSet<SubagentField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentOptions {
    pub settings: SubagentSettings,
    pub models: BTreeMap<String, Vec<String>>,
    pub tools: Vec<String>,
    pub instructions: Vec<String>,
    pub mcp: Vec<String>,
}
