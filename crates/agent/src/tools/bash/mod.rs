mod exec;
mod pump;
mod result;
mod shell;
mod spec;
mod tasks;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) use pump::strip_stream_bytes;
pub(crate) use spec::{BashArgs, BashCommand, spec};
pub use tasks::{BashTaskUpdate, BashTasks};
