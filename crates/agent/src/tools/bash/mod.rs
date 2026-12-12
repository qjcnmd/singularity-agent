mod exec;
mod pump;
mod result;
mod shell;
mod spec;
mod tasks;

#[cfg(test)]
pub(super) use result::output_text;
pub(crate) use spec::{BashArgs, TaskAction, spec};
pub use tasks::{BashTaskUpdate, BashTasks};
