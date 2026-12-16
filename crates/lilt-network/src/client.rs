use std::sync::{Arc, OnceLock};
use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest::{Client, Proxy};
use thiserror::Error;

use crate::proxy::{default_resolver, ProxyResolver};

#[derive(Debug, Error)]
pub enum NetworkError {
    #[error("failed to build HTTP client: {0}")]
    ClientBuild(#[from] reqwest::Error),
}

/// Builds a `reqwest::Client` configured with `rustls-tls`, connection pooling,
/// and dynamic Windows proxy awareness via the supplied `ProxyResolver`.
pub fn build_client_with_resolver(
    timeout: Duration,
    redirect_policy: Policy,
    resolver: Arc<ProxyResolver>,
) -> Result<Client, NetworkError> {
    let proxy = Proxy::custom(move |url| match resolver.resolve_url(url) {
        Ok(found) => found,
        Err(err) => {
            tracing::warn!(error = %err, "ignoring invalid proxy configuration");
            None
        }
    });
    Ok(Client::builder()
        .timeout(timeout)
        .redirect(redirect_policy)
        .pool_max_idle_per_host(16)
        .proxy(proxy)
        .build()?)
}

/// Builds a `reqwest::Client` backed by the shared system `ProxyResolver`.
pub fn build_client(timeout: Duration, redirect_policy: Policy) -> Result<Client, NetworkError> {
    build_client_with_resolver(timeout, redirect_policy, default_resolver())
}

static DEFAULT_CLIENT: OnceLock<Client> = OnceLock::new();
static NO_REDIRECT_CLIENT: OnceLock<Client> = OnceLock::new();

/// Returns a process-wide shared HTTP client (25s timeout, follows redirects)
/// matching Go's `network.DefaultTransport()`.
pub fn default_client() -> &'static Client {
    DEFAULT_CLIENT.get_or_init(|| {
        build_client(Duration::from_secs(25), Policy::limited(10))
            .expect("default rustls HTTP client must build")
    })
}

/// Returns a process-wide shared HTTP client (15s timeout, no redirects)
/// matching Go's `newAuthHTTPClient()`.
pub fn no_redirect_client() -> &'static Client {
    NO_REDIRECT_CLIENT.get_or_init(|| {
        build_client(Duration::from_secs(15), Policy::none())
            .expect("no-redirect rustls HTTP client must build")
    })
}
