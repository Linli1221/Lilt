//! Windows proxy-aware HTTP networking for Lilt.

pub mod client;
pub mod proxy;
#[cfg(target_os = "windows")]
pub mod windows_proxy;

pub use client::{
    build_client, build_client_with_resolver, default_client, no_redirect_client, NetworkError,
};
pub use proxy::{
    default_resolver, proxy_for, EnvProxyConfig, ProxyError, ProxyResolver, SystemProxyConfig,
};
