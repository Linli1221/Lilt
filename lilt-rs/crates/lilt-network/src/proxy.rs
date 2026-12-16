use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::RwLock;
use thiserror::Error;
use url::Url;

pub const SYSTEM_PROXY_TTL: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("invalid proxy URL `{raw}`: {source}")]
    InvalidProxyUrl {
        raw: String,
        #[source]
        source: url::ParseError,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvProxyConfig {
    pub http_proxy: String,
    pub https_proxy: String,
    pub no_proxy: String,
    pub cgi: bool,
}

impl EnvProxyConfig {
    pub fn from_environment() -> Self {
        let cgi = std::env::var_os("REQUEST_METHOD")
            .is_some_and(|v| !v.is_empty());
        let http_proxy = get_env_any(&["HTTP_PROXY"], if cgi { &[] } else { &["http_proxy"] });
        let https_proxy = get_env_any(&["HTTPS_PROXY", "https_proxy"], &[]);
        let no_proxy = get_env_any(&["NO_PROXY", "no_proxy"], &[]);
        Self {
            http_proxy,
            https_proxy,
            no_proxy,
            cgi,
        }
    }
}

fn get_env_any(primary: &[&str], fallback: &[&str]) -> String {
    for key in primary.iter().chain(fallback.iter()) {
        if let Ok(val) = std::env::var(key) {
            if !val.is_empty() {
                return val;
            }
        }
    }
    String::new()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxyConfig {
    pub server: String,
    pub bypass: String,
}

type SystemReaderFn = Arc<dyn Fn() -> SystemProxyConfig + Send + Sync>;
type EnvReaderFn = Arc<dyn Fn() -> EnvProxyConfig + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct SysProxyCacheEntry {
    config: SystemProxyConfig,
    expires: Instant,
}

#[derive(Debug, Clone)]
struct EnvProxyCacheEntry {
    key: EnvProxyConfig,
    compiled: Arc<CompiledEnvProxy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SysProxyResolvedKey {
    no_proxy: String,
    server: String,
    bypass: String,
    cgi: bool,
}

#[derive(Debug, Clone)]
struct ResolvedProxyCacheEntry {
    key: SysProxyResolvedKey,
    compiled: Arc<CompiledSystemProxy>,
}

#[derive(Debug)]
struct CompiledEnvProxy {
    http_proxy: Option<Url>,
    https_proxy: Option<Url>,
    no_proxy: Vec<NoProxyRule>,
}

impl CompiledEnvProxy {
    fn compile(env: &EnvProxyConfig) -> Result<Self, ProxyError> {
        let http_proxy = parse_optional_proxy(&env.http_proxy)?;
        let https_proxy = parse_optional_proxy(&env.https_proxy)?;
        let no_proxy = parse_no_proxy_rules(&env.no_proxy);
        Ok(Self {
            http_proxy,
            https_proxy,
            no_proxy,
        })
    }

    fn resolve(&self, target: &Url) -> Option<Url> {
        if match_no_proxy(target, &self.no_proxy) {
            return None;
        }
        match target.scheme() {
            "https" => self.https_proxy.clone(),
            "http" => self.http_proxy.clone(),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct CompiledSystemProxy {
    http_proxy: Option<Url>,
    https_proxy: Option<Url>,
    no_proxy: Vec<NoProxyRule>,
    bypass_rules: Vec<String>,
}

impl CompiledSystemProxy {
    fn compile(env: &EnvProxyConfig, sys: &SystemProxyConfig) -> Result<Self, ProxyError> {
        let bypass_rules = parse_bypass_rules(&sys.bypass);
        let no_proxy = parse_no_proxy_rules(&env.no_proxy);
        let (http_proxy, https_proxy) = if sys.server.is_empty() {
            (None, None)
        } else {
            let http_sel = proxy_server(&sys.server, "http");
            let https_sel = proxy_server(&sys.server, "https");
            let http_url = parse_optional_proxy(&http_sel)?;
            let https_url = if https_sel == http_sel {
                http_url.clone()
            } else {
                parse_optional_proxy(&https_sel)?
            };
            (http_url, https_url)
        };
        Ok(Self {
            http_proxy,
            https_proxy,
            no_proxy,
            bypass_rules,
        })
    }

    fn resolve(&self, target: &Url) -> Option<Url> {
        let proxy = match target.scheme() {
            "https" => self.https_proxy.as_ref(),
            "http" => self.http_proxy.as_ref(),
            _ => return None,
        }?;
        if match_bypass_rules(target, &self.bypass_rules)
            || match_no_proxy(target, &self.no_proxy)
        {
            return None;
        }
        Some(proxy.clone())
    }
}

/// Thread-safe proxy resolver honoring environment proxy priority, Windows WinHTTP/Registry
/// proxy settings with a 3-second TTL cache, semicolon bypass rules, and CONNECT scheme normalization.
pub struct ProxyResolver {
    read_system: SystemReaderFn,
    read_env: EnvReaderFn,
    use_ttl_cache: bool,
    sys_cache: RwLock<Option<SysProxyCacheEntry>>,
    env_cache: RwLock<Option<EnvProxyCacheEntry>>,
    resolved_cache: RwLock<Option<ResolvedProxyCacheEntry>>,
}

impl std::fmt::Debug for ProxyResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyResolver")
            .field("use_ttl_cache", &self.use_ttl_cache)
            .finish()
    }
}

impl ProxyResolver {
    /// Creates the default process-wide resolver backed by Windows system proxy & process env.
    pub fn new_system() -> Self {
        Self {
            read_system: Arc::new(platform_system_proxy),
            read_env: Arc::new(EnvProxyConfig::from_environment),
            use_ttl_cache: true,
            sys_cache: RwLock::new(None),
            env_cache: RwLock::new(None),
            resolved_cache: RwLock::new(None),
        }
    }

    /// Creates a resolver with injectable system & environment readers (useful for tests).
    pub fn with_readers(
        read_system: impl Fn() -> SystemProxyConfig + Send + Sync + 'static,
        read_env: impl Fn() -> EnvProxyConfig + Send + Sync + 'static,
        use_ttl_cache: bool,
    ) -> Self {
        Self {
            read_system: Arc::new(read_system),
            read_env: Arc::new(read_env),
            use_ttl_cache,
            sys_cache: RwLock::new(None),
            env_cache: RwLock::new(None),
            resolved_cache: RwLock::new(None),
        }
    }

    pub fn resolve_url(&self, target: &Url) -> Result<Option<Url>, ProxyError> {
        let env = (self.read_env)();
        if has_environment_proxy(target.scheme(), &env) {
            let compiled = self.env_proxy_for(&env)?;
            return Ok(compiled.resolve(target));
        }
        let sys = self.cached_system_proxy();
        let compiled = self.compiled_system_proxy_for(&env, &sys)?;
        Ok(compiled.resolve(target))
    }

    fn cached_system_proxy(&self) -> SystemProxyConfig {
        if !self.use_ttl_cache {
            return (self.read_system)();
        }
        let now = Instant::now();
        {
            let guard = self.sys_cache.read();
            if let Some(entry) = guard.as_ref() {
                if now < entry.expires {
                    return entry.config.clone();
                }
            }
        }
        let config = (self.read_system)();
        let mut guard = self.sys_cache.write();
        *guard = Some(SysProxyCacheEntry {
            config: config.clone(),
            expires: Instant::now() + SYSTEM_PROXY_TTL,
        });
        config
    }

    fn env_proxy_for(&self, env: &EnvProxyConfig) -> Result<Arc<CompiledEnvProxy>, ProxyError> {
        {
            let guard = self.env_cache.read();
            if let Some(entry) = guard.as_ref() {
                if &entry.key == env {
                    return Ok(Arc::clone(&entry.compiled));
                }
            }
        }
        let compiled = Arc::new(CompiledEnvProxy::compile(env)?);
        let mut guard = self.env_cache.write();
        *guard = Some(EnvProxyCacheEntry {
            key: env.clone(),
            compiled: Arc::clone(&compiled),
        });
        Ok(compiled)
    }

    fn compiled_system_proxy_for(
        &self,
        env: &EnvProxyConfig,
        sys: &SystemProxyConfig,
    ) -> Result<Arc<CompiledSystemProxy>, ProxyError> {
        let key = SysProxyResolvedKey {
            no_proxy: env.no_proxy.clone(),
            server: sys.server.clone(),
            bypass: sys.bypass.clone(),
            cgi: env.cgi,
        };
        {
            let guard = self.resolved_cache.read();
            if let Some(entry) = guard.as_ref() {
                if entry.key == key {
                    return Ok(Arc::clone(&entry.compiled));
                }
            }
        }
        let compiled = Arc::new(CompiledSystemProxy::compile(env, sys)?);
        let mut guard = self.resolved_cache.write();
        *guard = Some(ResolvedProxyCacheEntry {
            key,
            compiled: Arc::clone(&compiled),
        });
        Ok(compiled)
    }

    #[cfg(test)]
    pub(crate) fn cached_system_compiled(&self) -> Option<Arc<CompiledSystemProxy>> {
        self.resolved_cache
            .read()
            .as_ref()
            .map(|e| Arc::clone(&e.compiled))
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn compiled_system_cache_survives_env_https_lookup() {
        let resolver = ProxyResolver::with_readers(
            || SystemProxyConfig {
                server: "sys-http.test:8080".to_string(),
                bypass: "*.local".to_string(),
            },
            || EnvProxyConfig {
                https_proxy: "http://env-https.test:8443".to_string(),
                ..Default::default()
            },
            true,
        );
        let http_url = Url::parse("http://qq.invalid/a").unwrap();
        let https_url = Url::parse("https://qq.invalid/b").unwrap();

        assert_eq!(
            resolver.resolve_url(&http_url).unwrap().unwrap().as_str(),
            "http://sys-http.test:8080/"
        );
        let first = resolver.cached_system_compiled().unwrap();
        assert_eq!(
            resolver.resolve_url(&https_url).unwrap().unwrap().as_str(),
            "http://env-https.test:8443/"
        );
        assert_eq!(
            resolver.resolve_url(&http_url).unwrap().unwrap().as_str(),
            "http://sys-http.test:8080/"
        );
        let second = resolver.cached_system_compiled().unwrap();
        assert!(Arc::ptr_eq(&first, &second));
    }
}

static DEFAULT_RESOLVER: OnceLock<Arc<ProxyResolver>> = OnceLock::new();

pub fn default_resolver() -> Arc<ProxyResolver> {
    Arc::clone(DEFAULT_RESOLVER.get_or_init(|| Arc::new(ProxyResolver::new_system())))
}

#[cfg(target_os = "windows")]
fn platform_system_proxy() -> SystemProxyConfig {
    let (server, bypass) = crate::windows_proxy::read_system_proxy();
    SystemProxyConfig { server, bypass }
}

#[cfg(not(target_os = "windows"))]
fn platform_system_proxy() -> SystemProxyConfig {
    SystemProxyConfig::default()
}

pub fn has_environment_proxy(scheme: &str, env: &EnvProxyConfig) -> bool {
    (scheme == "https" && !env.https_proxy.is_empty())
        || (scheme == "http" && !env.http_proxy.is_empty())
}

/// Pure function mirroring Go's `proxyFor` for deterministic proxy selection.
pub fn proxy_for(
    target: &Url,
    server: &str,
    bypass: &str,
    env: &EnvProxyConfig,
) -> Result<Option<Url>, ProxyError> {
    if has_environment_proxy(target.scheme(), env) {
        return Ok(CompiledEnvProxy::compile(env)?.resolve(target));
    }
    let sys = SystemProxyConfig {
        server: server.to_string(),
        bypass: bypass.to_string(),
    };
    Ok(CompiledSystemProxy::compile(env, &sys)?.resolve(target))
}

fn parse_optional_proxy(raw: &str) -> Result<Option<Url>, ProxyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    // A Windows HTTPS mapping is normally an HTTP CONNECT proxy, not an
    // HTTPS connection to the proxy itself. Preserve an explicitly given scheme.
    let normalized = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&normalized).map_err(|source| ProxyError::InvalidProxyUrl {
        raw: trimmed.to_string(),
        source,
    })?;
    Ok(Some(parsed))
}

pub fn proxy_server(servers: &str, scheme: &str) -> String {
    let mut fallback = String::new();
    for entry in servers.split([';', ' ', '\t']).filter(|s| !s.is_empty()) {
        if let Some((key, value)) = entry.split_once('=') {
            if key.eq_ignore_ascii_case(scheme) {
                return value.to_string();
            }
        } else if fallback.is_empty() {
            fallback = entry.to_string();
        }
    }
    fallback
}

pub fn parse_bypass_rules(bypass: &str) -> Vec<String> {
    if bypass.is_empty() {
        return Vec::new();
    }
    bypass
        .split(';')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn match_bypass_rules(target: &Url, rules: &[String]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let host = target
        .host_str()
        .map(|h| h.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase())
        .unwrap_or_default();
    let host_port = match target.port() {
        Some(port) => {
            let raw_host = target.host_str().unwrap_or_default().to_ascii_lowercase();
            format!("{raw_host}:{port}")
        }
        None => target.host_str().unwrap_or_default().to_ascii_lowercase(),
    };
    for pattern in rules {
        if pattern == "<local>" {
            if host.parse::<IpAddr>().is_err() && !host.contains('.') && !host.contains(':') {
                return true;
            }
            continue;
        }
        if glob_match(pattern, &host) || glob_match(pattern, &host_port) {
            return true;
        }
    }
    false
}

/// Glob matching mirroring Go's `path.Match` semantics.
fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = name.chars().collect();
    glob_match_chars(&p, &s)
}

fn glob_match_chars(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_si = 0usize;

    while si < s.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star_pi = Some(pi);
                    star_si = si;
                    pi += 1;
                    continue;
                }
                '?' if s[si] != '/' => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                '[' if s[si] != '/' => {
                    if let Some((matched, next_pi)) = match_char_class(&p[pi + 1..], s[si]) {
                        if matched {
                            pi = pi + 1 + next_pi;
                            si += 1;
                            continue;
                        }
                    } else {
                        return false;
                    }
                }
                '\\' if pi + 1 < p.len() => {
                    if p[pi + 1] == s[si] {
                        pi += 2;
                        si += 1;
                        continue;
                    }
                }
                c if c == s[si] => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(sp) = star_pi {
            if s[star_si] == '/' {
                return false;
            }
            star_si += 1;
            si = star_si;
            pi = sp + 1;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn match_char_class(p: &[char], c: char) -> Option<(bool, usize)> {
    let mut idx = 0usize;
    let negated = if idx < p.len() && p[idx] == '^' {
        idx += 1;
        true
    } else {
        false
    };
    let mut matched = false;
    let mut first = true;
    while idx < p.len() {
        if p[idx] == ']' && !first {
            return Some((if negated { !matched } else { matched }, idx + 1));
        }
        first = false;
        let lo = if p[idx] == '\\' && idx + 1 < p.len() {
            idx += 1;
            p[idx]
        } else {
            p[idx]
        };
        idx += 1;
        if idx + 1 < p.len() && p[idx] == '-' && p[idx + 1] != ']' {
            idx += 1;
            let hi = if p[idx] == '\\' && idx + 1 < p.len() {
                idx += 1;
                p[idx]
            } else {
                p[idx]
            };
            idx += 1;
            if lo <= c && c <= hi {
                matched = true;
            }
        } else if lo == c {
            matched = true;
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NoProxyRule {
    All,
    Cidr(IpAddr, u8),
    DomainOrIp {
        host: String,
        port: Option<String>,
        leading_dot: bool,
    },
}

fn parse_no_proxy_rules(no_proxy: &str) -> Vec<NoProxyRule> {
    if no_proxy.trim().is_empty() {
        return Vec::new();
    }
    let mut rules = Vec::new();
    for raw in no_proxy.split(',') {
        let entry = raw.trim().to_ascii_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            rules.push(NoProxyRule::All);
            continue;
        }
        if let Some((ip_s, prefix_s)) = entry.split_once('/') {
            if let (Ok(ip), Ok(prefix)) = (ip_s.parse::<IpAddr>(), prefix_s.parse::<u8>()) {
                let max_prefix = match ip {
                    IpAddr::V4(_) => 32,
                    IpAddr::V6(_) => 128,
                };
                if prefix <= max_prefix {
                    rules.push(NoProxyRule::Cidr(ip, prefix));
                    continue;
                }
            }
        }
        let (host_part, port) = split_host_port(&entry);
        let leading_dot = host_part.starts_with('.');
        let host = host_part.trim_start_matches('.').to_string();
        if !host.is_empty() {
            rules.push(NoProxyRule::DomainOrIp {
                host,
                port,
                leading_dot,
            });
        }
    }
    rules
}

fn split_host_port(entry: &str) -> (&str, Option<String>) {
    if let Some(rest) = entry.strip_prefix('[') {
        if let Some((ip, tail)) = rest.split_once(']') {
            if let Some(port) = tail.strip_prefix(':') {
                return (ip, Some(port.to_string()));
            }
            return (ip, None);
        }
    }
    if entry.matches(':').count() == 1 {
        if let Some((h, p)) = entry.split_once(':') {
            return (h, Some(p.to_string()));
        }
    }
    (entry, None)
}

fn match_no_proxy(target: &Url, rules: &[NoProxyRule]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let host = target
        .host_str()
        .map(|h| h.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase())
        .unwrap_or_default();
    if host.is_empty() {
        return false;
    }
    let target_port = target.port_or_known_default().map(|p| p.to_string());
    let target_ip = host.parse::<IpAddr>().ok();

    for rule in rules {
        match rule {
            NoProxyRule::All => return true,
            NoProxyRule::Cidr(net_ip, prefix) => {
                if let Some(ip) = target_ip {
                    if ip_in_cidr(ip, *net_ip, *prefix) {
                        return true;
                    }
                }
            }
            NoProxyRule::DomainOrIp {
                host: rule_host,
                port,
                leading_dot: _,
            } => {
                if let Some(p) = port {
                    if target_port.as_deref() != Some(p.as_str()) {
                        continue;
                    }
                }
                if let (Some(tip), Ok(rip)) = (target_ip, rule_host.parse::<IpAddr>()) {
                    if tip == rip {
                        return true;
                    }
                    continue;
                }
                if host == *rule_host
                    || (host.len() > rule_host.len()
                        && host.ends_with(rule_host)
                        && host.as_bytes()[host.len() - rule_host.len() - 1] == b'.')
                {
                    return true;
                }
            }
        }
    }
    false
}

fn ip_in_cidr(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => cidr_v4(a, b, prefix),
        (IpAddr::V6(a), IpAddr::V6(b)) => cidr_v6(a, b, prefix),
        _ => false,
    }
}

fn cidr_v4(a: Ipv4Addr, b: Ipv4Addr, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
    (u32::from(a) & mask) == (u32::from(b) & mask)
}

fn cidr_v6(a: Ipv6Addr, b: Ipv6Addr, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
    (u128::from(a) & mask) == (u128::from(b) & mask)
}
