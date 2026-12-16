mod app_server;
pub(crate) mod file_view;
mod git_diff;
#[cfg(test)]
mod property_tests;
pub(crate) mod rpc;
pub(crate) mod stream_hub;
mod transport;

pub(crate) use app_server::AppServer;
pub(crate) use transport::run;
