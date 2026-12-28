use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Monotonic generation shared by every configuration consumer in one process.
///
/// Any persisted configuration change (models, web search, MCP, skills, instructions,
/// subagent settings) bumps this epoch so hot sessions and running subagents reload their
/// locked prefix without a separate notification channel.
#[derive(Clone, Debug, Default)]
pub struct ConfigEpoch(Arc<AtomicU64>);

impl ConfigEpoch {
    pub fn current(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    pub fn bump(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel) + 1
    }
}
