/// Shared safe defaults for every outbound HTTP client in the workspace.
///
/// Callers add only their own timeouts and transport options; TLS provider installation,
/// redirect policy and user agent stay identical for model, web and MCP traffic.
#[expect(
    clippy::disallowed_methods,
    reason = "canonical HTTP builder enforcing ring TLS, Policy::none(), and USER_AGENT"
)]
pub fn secure_client_builder() -> reqwest::ClientBuilder {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        // reqwest 跨源重定向时只移除预定义的鉴权头。
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(crate::identity::USER_AGENT)
}
