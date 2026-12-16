use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use lilt_core::{HotSearchItem, Suggestions, Track};
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use tokio::sync::Notify;

use crate::error::{
    login_step_for_url, LoginError, LoginHttpError, ProtocolError, QqError,
};
use crate::loudness::LoudnessCache;
use crate::models::{
    Session, WechatDevice, DEFAULT_CGI_BASE, DEFAULT_MUSICU_URL, USER_AGENT,
};
use crate::qrc::decode_gbk_or_utf8;
use crate::registry::MediaRegistry;
use crate::search_gate::SearchGate;
use crate::secret::{
    default_secret_dir, default_secret_store, read_session_secret, write_session_secret,
    delete_session_secret, SecretError, SessionSecrets,
};
use crate::singleflight::RequestGroup;

pub const DEFAULT_QQ_AUTH_BASE: &str = "https://xui.ptlogin2.qq.com";
pub const DEFAULT_QQ_GRAPH_BASE: &str = "https://graph.qq.com";
pub const DEFAULT_QQ_CHECK_SIG_BASE: &str = "https://ssl.ptlogin2.graph.qq.com";
pub const DEFAULT_TME_BASE: &str = "https://api.tencentmusic.com";
pub const DEFAULT_WX_OPEN_BASE: &str = "https://open.weixin.qq.com";
pub const DEFAULT_WX_LP_BASE: &str = "https://lp.open.weixin.qq.com";

static JSONP_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\w+\((.*)\);?\s*$").unwrap());

#[derive(Debug, Clone)]
pub struct RawHttpResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

/// Optional transport override for unit tests that simulate pre-connect EOF or inspect redirects.
#[async_trait]
pub trait HttpTransport: Send + Sync {
    async fn send(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Option<Vec<u8>>,
        follow_redirects: bool,
        timeout: Option<Duration>,
    ) -> Result<RawHttpResponse, QqError>;
}

#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    pub client: reqwest::Client,
    pub no_redirect_client: reqwest::Client,
}

impl Default for ReqwestTransport {
    fn default() -> Self {
        Self {
            client: lilt_network::default_client().clone(),
            no_redirect_client: lilt_network::no_redirect_client().clone(),
        }
    }
}

#[async_trait]
impl HttpTransport for ReqwestTransport {
    async fn send(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Option<Vec<u8>>,
        follow_redirects: bool,
        timeout: Option<Duration>,
    ) -> Result<RawHttpResponse, QqError> {
        let client = if follow_redirects {
            &self.client
        } else {
            &self.no_redirect_client
        };
        let mut req = client.request(method, url).headers(headers);
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let res = req.send().await?;
        let status = res.status().as_u16();
        let resp_headers = res.headers().clone();
        let bytes = res.bytes().await?;
        Ok(RawHttpResponse {
            status,
            headers: resp_headers,
            body: bytes.to_vec(),
        })
    }
}

#[derive(Clone)]
pub struct ClientConfig {
    pub musicu_url: String,
    pub cgi_base: String,
    pub qq_auth_base: String,
    pub qq_graph_base: String,
    pub qq_check_sig_base: String,
    pub tme_base: String,
    pub wx_open_base: String,
    pub wx_lp_base: String,
    pub search_gate_interval: Duration,
    pub secrets: Arc<dyn SessionSecrets>,
    pub secret_dir: Arc<dyn Fn() -> Result<PathBuf, SecretError> + Send + Sync>,
    pub loudness_cache_path: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    pub transport: Arc<dyn HttpTransport>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            musicu_url: DEFAULT_MUSICU_URL.to_string(),
            cgi_base: DEFAULT_CGI_BASE.to_string(),
            qq_auth_base: DEFAULT_QQ_AUTH_BASE.to_string(),
            qq_graph_base: DEFAULT_QQ_GRAPH_BASE.to_string(),
            qq_check_sig_base: DEFAULT_QQ_CHECK_SIG_BASE.to_string(),
            tme_base: DEFAULT_TME_BASE.to_string(),
            wx_open_base: DEFAULT_WX_OPEN_BASE.to_string(),
            wx_lp_base: DEFAULT_WX_LP_BASE.to_string(),
            search_gate_interval: Duration::from_secs(1),
            secrets: default_secret_store(),
            secret_dir: Arc::new(default_secret_dir),
            loudness_cache_path: Arc::new(|| {
                lilt_core::AppPaths::resolve()
                    .ok()
                    .map(|p| p.user_data_dir.join("qqmusic-loudness.json"))
            }),
            transport: Arc::new(ReqwestTransport::default()),
        }
    }
}

impl ClientConfig {
    /// Creates an isolated test configuration pointing all endpoints to a single `wiremock` base URL.
    pub fn for_mock_server(base_url: &str, temp_dir: PathBuf) -> Self {
        let base = base_url.trim_end_matches('/').to_string();
        let secret_dir = temp_dir.join("qqmusic-session.d");
        let loudness_path = temp_dir.join("qqmusic-loudness.json");
        Self {
            musicu_url: format!("{base}/cgi-bin/musicu.fcg"),
            cgi_base: base.clone(),
            qq_auth_base: base.clone(),
            qq_graph_base: base.clone(),
            qq_check_sig_base: base.clone(),
            tme_base: base.clone(),
            wx_open_base: base.clone(),
            wx_lp_base: base,
            search_gate_interval: Duration::ZERO,
            secrets: Arc::new(crate::secret::MemorySecrets::new()),
            secret_dir: Arc::new(move || Ok(secret_dir.clone())),
            loudness_cache_path: Arc::new(move || Some(loudness_path.clone())),
            transport: Arc::new(ReqwestTransport {
                client: reqwest::Client::builder()
                    .timeout(Duration::from_secs(25))
                    .build()
                    .unwrap(),
                no_redirect_client: reqwest::Client::builder()
                    .timeout(Duration::from_secs(15))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap(),
            }),
        }
    }
}

#[derive(Clone)]
pub struct WechatQrState {
    pub uuid: String,
    pub cookies: Arc<Mutex<HashMap<String, String>>>,
    pub scanned: Arc<Mutex<bool>>,
    pub device: WechatDevice,
    pub cancelled: Arc<Notify>,
    pub is_cancelled: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone)]
pub struct QrLoginEntry {
    pub image: Vec<u8>,
    pub expires: Instant,
    pub wechat: Option<WechatQrState>,
}

pub struct AuthState {
    pub session: Session,
    pub pending: bool,
    pub version: u64,
    pub refresh_failed: bool,
    pub refresh_err: Option<String>,
    pub qr: HashMap<String, QrLoginEntry>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            session: Session::default(),
            pending: false,
            version: 0,
            refresh_failed: false,
            refresh_err: None,
            qr: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CommentCursor {
    pub sequence: String,
    pub page: usize,
    pub total: i32,
    pub version: Value,
}

#[derive(Debug, Clone)]
pub struct HotSearchCache {
    pub items: Vec<HotSearchItem>,
    pub at: Instant,
}

#[derive(Debug, Clone)]
pub struct SuggestionCacheEntry {
    pub result: Suggestions,
    pub at: Instant,
}

pub struct QqMusicClient {
    pub config: ClientConfig,
    pub registry: MediaRegistry,
    pub auth_state: RwLock<AuthState>,
    pub session_refresh_gate: tokio::sync::Mutex<()>,
    pub auth_persist_gate: tokio::sync::Mutex<()>,
    pub song_detail_requests: RequestGroup<Track>,
    pub search_requests: RequestGroup<lilt_core::SearchResult, Arc<crate::error::QqError>>,
    pub search_gates: Mutex<HashMap<String, Arc<SearchGate>>>,
    pub hot_search_requests: RequestGroup<Vec<HotSearchItem>>,
    pub hot_search_cache: Mutex<Option<HotSearchCache>>,
    pub suggest_requests: RequestGroup<Suggestions>,
    pub suggest_cache: Mutex<HashMap<String, SuggestionCacheEntry>>,
    pub loudness_cache: Arc<LoudnessCache>,
    pub comment_cursors: Mutex<HashMap<String, HashMap<usize, CommentCursor>>>,
}

impl Default for QqMusicClient {
    fn default() -> Self {
        Self::new()
    }
}

impl QqMusicClient {
    pub fn new() -> Self {
        Self::with_config(ClientConfig::default())
    }

    pub fn with_config(config: ClientConfig) -> Self {
        let loudness_cache = Arc::new(LoudnessCache::new(Arc::clone(&config.loudness_cache_path)));
        Self {
            config,
            registry: MediaRegistry::new(),
            auth_state: RwLock::new(AuthState::default()),
            session_refresh_gate: tokio::sync::Mutex::new(()),
            auth_persist_gate: tokio::sync::Mutex::new(()),
            song_detail_requests: RequestGroup::new(),
            search_requests: RequestGroup::new(),
            search_gates: Mutex::new(HashMap::new()),
            hot_search_requests: RequestGroup::new(),
            hot_search_cache: Mutex::new(None),
            suggest_requests: RequestGroup::new(),
            suggest_cache: Mutex::new(HashMap::new()),
            loudness_cache,
            comment_cursors: Mutex::new(HashMap::new()),
        }
    }

    pub fn session_snapshot(&self) -> Session {
        self.auth_state.read().session.clone()
    }

    pub fn set_session(&self, s: Session) {
        let mut st = self.auth_state.write();
        st.session = s;
        st.pending = false;
        st.refresh_failed = false;
        st.refresh_err = None;
        st.version += 1;
    }

    pub fn read_persisted_session_bytes(&self) -> Result<Vec<u8>, SecretError> {
        read_session_secret(&*self.config.secrets, &*self.config.secret_dir)
    }

    pub fn write_persisted_session_bytes(&self, bytes: &[u8]) -> Result<(), SecretError> {
        write_session_secret(&*self.config.secrets, &*self.config.secret_dir, bytes)
    }

    pub fn delete_persisted_session_bytes(&self) -> Result<(), SecretError> {
        delete_session_secret(&*self.config.secrets, &*self.config.secret_dir)
    }

    pub async fn read_http(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Option<Vec<u8>>,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, QqError> {
        let res = self
            .config
            .transport
            .send(method, url, headers, body, true, timeout)
            .await?;
        if res.status < 200 || res.status >= 300 {
            return Err(QqError::Message(format!("qqmusic: HTTP {}", res.status)));
        }
        const MAX_BODY: usize = 32 << 20;
        if res.body.len() > MAX_BODY {
            return Err(QqError::Message("qqmusic: response too large".into()));
        }
        Ok(res.body)
    }

    pub async fn auth_send(
        &self,
        method: Method,
        url: &str,
        body: Option<Vec<u8>>,
        mut headers: HeaderMap,
    ) -> Result<RawHttpResponse, QqError> {
        let step = login_step_for_url(url).to_string();
        if !headers.contains_key(reqwest::header::USER_AGENT) {
            headers.insert(
                reqwest::header::USER_AGENT,
                HeaderValue::from_static("Mozilla/5.0"),
            );
        }

        // Reconnect once only for GET when connection was interrupted before sending HTTP request.
        let mut attempt = 0;
        let res = loop {
            match self
                .config
                .transport
                .send(
                    method.clone(),
                    url,
                    headers.clone(),
                    body.clone(),
                    false,
                    None,
                )
                .await
            {
                Ok(r) => break r,
                Err(err) => {
                    let retryable = attempt == 0
                        && method == Method::GET
                        && is_preconnect_eof(&err);
                    if retryable {
                        attempt += 1;
                        continue;
                    }
                    return Err(QqError::Login(LoginError {
                        step,
                        cause: Box::new(err),
                    }));
                }
            }
        };

        if res.status < 200 || res.status >= 400 {
            return Err(QqError::Login(LoginError {
                step,
                cause: Box::new(LoginHttpError(res.status)),
            }));
        }
        Ok(res)
    }

    pub async fn rpc_value(
        &self,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<Value, QqError> {
        self.rpc_with_comm(module, method, param, None, None).await
    }

    pub async fn rpc<T: DeserializeOwned>(
        &self,
        module: &str,
        method: &str,
        param: Value,
    ) -> Result<T, QqError> {
        let val = self.rpc_value(module, method, param).await?;
        Ok(serde_json::from_value(val)?)
    }

    pub async fn rpc_with_comm(
        &self,
        module: &str,
        method: &str,
        param: Value,
        comm: Option<Map<String, Value>>,
        extra_headers: Option<&HashMap<String, String>>,
    ) -> Result<Value, QqError> {
        let session = if comm.is_none() {
            self.active_session().await?
        } else {
            self.session_snapshot()
        };
        self.rpc_with_session(&session, module, method, param, comm, extra_headers)
            .await
    }

    pub async fn rpc_with_session(
        &self,
        session: &Session,
        module: &str,
        method: &str,
        param: Value,
        comm: Option<Map<String, Value>>,
        extra_headers: Option<&HashMap<String, String>>,
    ) -> Result<Value, QqError> {
        let comm_obj = match comm {
            Some(c) => c,
            None => {
                if !session.music_key.is_empty() {
                    session.authenticated_comm()
                } else {
                    let mut m = Map::new();
                    m.insert("ct".into(), Value::from(24));
                    m.insert("cv".into(), Value::from(0));
                    m
                }
            }
        };

        let payload = serde_json::to_vec(&json!({
            "comm": Value::Object(comm_obj),
            "req_0": {
                "module": module,
                "method": method,
                "param": param,
            }
        }))?;

        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        headers.insert(
            reqwest::header::REFERER,
            HeaderValue::from_static("https://y.qq.com/"),
        );
        if !session.music_key.is_empty() {
            if let Ok(hv) = HeaderValue::from_str(&session.cookie_header()) {
                headers.insert(reqwest::header::COOKIE, hv);
            }
        }
        if let Some(extra) = extra_headers {
            for (k, v) in extra {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(v),
                ) {
                    if v.is_empty() {
                        headers.remove(&name);
                    } else {
                        headers.insert(name, val);
                    }
                }
            }
        }

        let body_bytes = self
            .read_http(
                Method::POST,
                &self.config.musicu_url,
                headers,
                Some(payload),
                None,
            )
            .await?;

        #[derive(serde::Deserialize)]
        struct ReqReply {
            code: Option<i64>,
            #[serde(default)]
            subcode: i64,
            data: Option<Value>,
        }
        #[derive(serde::Deserialize)]
        struct RpcEnvelope {
            code: Option<i64>,
            req_0: Option<ReqReply>,
        }

        let env: RpcEnvelope = serde_json::from_slice(&body_bytes)
            .map_err(|e| QqError::Message(format!("qqmusic: malformed RPC response: {e}")))?;
        let (Some(global_code), Some(req0)) = (env.code, env.req_0) else {
            return Err(QqError::Message("qqmusic: missing RPC status".into()));
        };
        let Some(req_code) = req0.code else {
            return Err(QqError::Message("qqmusic: missing RPC status".into()));
        };
        if global_code != 0 || req_code != 0 || req0.subcode != 0 {
            let code = if req_code != 0 {
                req_code
            } else {
                req0.subcode
            };
            return Err(QqError::Protocol(ProtocolError {
                global_code,
                code,
                module: module.to_string(),
                method: method.to_string(),
            }));
        }
        req0.data
            .ok_or_else(|| QqError::Message("qqmusic: missing RPC data".into()))
    }

    pub async fn cgi(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Map<String, Value>, QqError> {
        let mut url = url::Url::parse(&format!("{}{}", self.config.cgi_base, path))
            .map_err(|e| QqError::Message(e.to_string()))?;
        {
            let mut qp = url.query_pairs_mut();
            for &(k, v) in params {
                qp.append_pair(k, v);
            }
            qp.append_pair("format", "json");
            qp.append_pair("outCharset", "utf-8");
        }

        let session = self.active_session().await?;
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::REFERER,
            HeaderValue::from_static("https://y.qq.com/"),
        );
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        if !session.music_key.is_empty() {
            if let Ok(hv) = HeaderValue::from_str(&session.cookie_header()) {
                headers.insert(reqwest::header::COOKIE, hv);
            }
        }

        let raw = self
            .read_http(Method::GET, url.as_str(), headers, None, None)
            .await?;
        let text = decode_gbk_or_utf8(&raw)?;
        let mut trimmed = text.trim();
        if let Some(caps) = JSONP_PATTERN.captures(trimmed) {
            if let Some(inner) = caps.get(1) {
                trimmed = inner.as_str();
            }
        }
        let body: Map<String, Value> = serde_json::from_str(trimmed)?;
        let code = body
            .get("code")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| QqError::Message("qqmusic: missing CGI status".into()))?;
        let subcode = body.get("subcode").and_then(|v| v.as_i64()).unwrap_or(0);
        if code != 0 || subcode != 0 {
            let status = if code != 0 { code } else { subcode };
            return Err(QqError::Protocol(ProtocolError {
                global_code: 0,
                code: status,
                module: "cgi".into(),
                method: path.to_string(),
            }));
        }
        Ok(body)
    }

    pub async fn fetch_bytes(&self, raw_url: &str) -> Result<Vec<u8>, QqError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(USER_AGENT),
        );
        self.read_http(Method::GET, raw_url, headers, None, None)
            .await
    }

    pub fn now_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

fn is_preconnect_eof(err: &QqError) -> bool {
    match err {
        QqError::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        ),
        QqError::Http(req) => req.is_connect(),
        _ => false,
    }
}
