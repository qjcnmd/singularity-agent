mod app_server;
pub(crate) mod file_view;
mod git_diff;
pub(crate) mod rpc;
pub(crate) mod stream_hub;
#[cfg(test)]
mod tests;
mod transport;

pub(crate) use app_server::AppServer;
pub(crate) use transport::run;
