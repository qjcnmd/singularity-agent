#[expect(
    clippy::panic,
    clippy::cognitive_complexity,
    reason = "integration test harness helpers panic on assertion/timeout failures and host the mock HTTP server"
)]
#[path = "invariants/harness/mod.rs"]
mod harness;
#[path = "invariants/scenarios_compaction.rs"]
mod scenarios_compaction;
#[path = "invariants/scenarios_core.rs"]
mod scenarios_core;
#[path = "invariants/scenarios_history.rs"]
mod scenarios_history;
#[path = "invariants/scenarios_resilience.rs"]
mod scenarios_resilience;
#[path = "invariants/scenarios_runtime.rs"]
mod scenarios_runtime;
#[path = "invariants/scenarios_tools.rs"]
mod scenarios_tools;
