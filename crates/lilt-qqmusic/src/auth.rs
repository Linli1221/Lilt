use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use lilt_core::Profile;
use parking_lot::Mutex;
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Method;
use serde_json::{json, Map, Value};
use tokio::sync::Notify;

use crate::auth_device::{
    decode_qimei_response, empty_cookie_header, new_wechat_device, parse_get_session_response,
    qimei_envelope, random_hex,
};
use crate::auth_response::{
    auth_cookie_from_headers, decode_login_response, decode_qq_login_response, hash33, parse_ptui,
    trusted_login_url, QR_CONFIRMED, QR_EXPIRED, QR_SCANNED, QR_WAITING,
};
use crate::client::{
    QqMusicClient, QrLoginEntry, WechatQrState, DEFAULT_QQ_CHECK_SIG_BASE, DEFAULT_QQ_GRAPH_BASE,
};
use crate::error::{
    LoginError, LoginResponseError, QqError, SessionError, SessionFailureStage,
};
use crate::models::{Session, WechatDevice, USER_AGENT};
use crate::secret::SecretError;

pub const LOGIN_JUMP: &str = "https://graph.qq.com/oauth2.0/login_jump";
pub const WECHAT_APP_ID: &str = "wx48db31d50e334801";
pub const WECHAT_CONNECT: &str = "https://open.weixin.qq.com/connect/qrconnect";

static WECHAT_UUID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:uuid=|/connect/qrcode/)([A-Za-z0-9_-]+)").unwrap());
static WECHAT_STATUS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"window\.wx_errcode\s*=\s*(\d+)\s*;\s*window\.wx_code\s*=\s*'([^'\r\n]*)'")
        .unwrap()
});
static OAUTH_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-F0-9]{32}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCheckResult {
    pub code: i32,
    pub message: String,
    pub nickname: String,
    pub avatar_url: String,
}

fn session_failure(stage: SessionFailureStage, s: &Session, err: Option<QqError>) -> QqError {
    tracing::debug!(
        stage = stage.as_str(),
        refresh_key = !s.refresh_key.is_empty(),
        refresh_token = !s.refresh_token.is_empty(),
        "qqmusic: session failure"
    );
    let too_large = matches!(
        err.as_ref(),
        Some(QqError::Session(se)) if se.too_large
    );
    let cause: Option<Box<dyn std::error::Error + Send + Sync>> = err.map(|e| Box::new(e) as _);
    QqError::Session(SessionError {
        stage,
        too_large,
        cause,
    })
}

fn map_secret_err_to_qq(e: SecretError) -> QqError {
    match e {
        SecretError::SessionTooLarge => QqError::Session(SessionError {
            stage: SessionFailureStage::Save,
            too_large: true,
            cause: None,
        }),
        other => QqError::Message(other.to_string()),
    }
}

fn wrap_login_err(step: &str, err: QqError) -> QqError {
    match err {
        e @ (QqError::Login(_) | QqError::LoginResponse(_) | QqError::Session(_)) => e,
        other => QqError::Login(LoginError {
            step: step.to_string(),
            cause: Box::new(other),
        }),
    }
}

impl QqMusicClient {
    pub fn session_refresh_error(&self) -> Option<QqError> {
        let st = self.auth_state.read();
        if !st.refresh_failed {
            return None;
        }
        let inner = st.refresh_err.as_ref().map(|msg| {
            Box::new(SessionError {
                stage: SessionFailureStage::Refresh,
                too_large: false,
                cause: Some(msg.clone().into()),
            })
        });
        Some(QqError::LoginRequired(inner))
    }

    pub async fn restore_session(&self) -> Result<bool, QqError> {
        let version = self.auth_state.read().version;
        let bytes = match self.read_persisted_session_bytes() {
            Ok(b) => b,
            Err(SecretError::NotFound) => return Ok(false),
            Err(SecretError::Io(ref io)) if io.kind() == std::io::ErrorKind::NotFound => {
                return Ok(false);
            }
            Err(err) => {
                return Err(session_failure(
                    SessionFailureStage::Read,
                    &Session::default(),
                    Some(map_secret_err_to_qq(err)),
                ));
            }
        };

        let s: Session = serde_json::from_slice(&bytes).map_err(|e| {
            session_failure(
                SessionFailureStage::Decode,
                &Session::default(),
                Some(QqError::Json(e)),
            )
        })?;

        if !s.valid() && !s.can_refresh() {
            return Err(session_failure(SessionFailureStage::Unusable, &s, None));
        }

        let mut st = self.auth_state.write();
        if st.version != version {
            return Ok(st.session.valid() || st.session.can_refresh());
        }
        st.session = s;
        st.pending = false;
        st.refresh_failed = false;
        st.refresh_err = None;
        st.version += 1;
        Ok(true)
    }

    pub async fn save_session(&self) -> Result<(), QqError> {
        self.persist_session(false).await?;
        Ok(())
    }

    pub async fn persist_session(&self, only_if_pending: bool) -> Result<Session, QqError> {
        let _gate = self.auth_persist_gate.lock().await;
        let (s, pending, version) = {
            let st = self.auth_state.read();
            (st.session.clone(), st.pending, st.version)
        };
        if only_if_pending && !pending {
            return Ok(s);
        }
        if !s.valid() && !s.can_refresh() {
            return Err(session_failure(SessionFailureStage::Unusable, &s, None));
        }
        let bytes = serde_json::to_vec(&s)
            .map_err(|e| session_failure(SessionFailureStage::Save, &s, Some(QqError::Json(e))))?;
        if let Err(err) = self.write_persisted_session_bytes(&bytes) {
            return Err(session_failure(
                SessionFailureStage::Save,
                &s,
                Some(map_secret_err_to_qq(err)),
            ));
        }
        let mut st = self.auth_state.write();
        if st.version == version && st.session == s {
            st.pending = false;
        }
        Ok(st.session.clone())
    }

    pub async fn delete_persisted_session_for_version(&self, version: u64) {
        let _gate = self.auth_persist_gate.lock().await;
        let same = self.auth_state.read().version == version;
        if same {
            if let Err(err) = self.delete_persisted_session_bytes() {
                tracing::debug!(error = %err, "qqmusic: failed deleting persisted session");
            }
        }
    }

    pub async fn clear_session(&self) {
        let version = {
            let mut st = self.auth_state.write();
            st.session = Session::default();
            st.pending = false;
            st.refresh_failed = false;
            st.refresh_err = None;
            st.version += 1;
            st.version
        };
        self.delete_persisted_session_for_version(version).await;
    }

    pub async fn active_session(&self) -> Result<Session, QqError> {
        self.active_session_mode(false).await
    }

    pub async fn active_session_for_account(&self) -> Result<Session, QqError> {
        self.active_session_mode(true).await
    }

    async fn active_session_mode(&self, force: bool) -> Result<Session, QqError> {
        let (mut s, pending) = {
            let st = self.auth_state.read();
            (st.session.clone(), st.pending)
        };
        if pending {
            s = self.persist_session(true).await?;
        }
        if !s.valid() && s.can_refresh() {
            return self.renew_session_mode(&s, force).await;
        }
        Ok(s)
    }

    pub async fn renew_session(&self, prior: &Session) -> Result<Session, QqError> {
        self.renew_session_mode(prior, true).await
    }

    async fn renew_session_mode(&self, prior: &Session, force: bool) -> Result<Session, QqError> {
        let version = {
            let st = self.auth_state.read();
            if !force && st.refresh_failed && &st.session == prior {
                let msg = st
                    .refresh_err
                    .clone()
                    .unwrap_or_else(|| "登录恢复暂时失败，请检查网络后重试（S106）".into());
                return Err(QqError::Session(SessionError {
                    stage: SessionFailureStage::Refresh,
                    too_large: false,
                    cause: Some(msg.into()),
                }));
            }
            st.version
        };

        let _gate = self.session_refresh_gate.lock().await;
        let (current, changed, pending, refresh_failed, refresh_err_msg) = {
            let st = self.auth_state.read();
            (
                st.session.clone(),
                st.version != version,
                st.pending,
                st.refresh_failed,
                st.refresh_err.clone(),
            )
        };
        if &current != prior || changed {
            if pending {
                return self.persist_session(true).await;
            }
            return Ok(current);
        }
        if !force && refresh_failed {
            let msg = refresh_err_msg
                .unwrap_or_else(|| "登录恢复暂时失败，请检查网络后重试（S106）".into());
            return Err(QqError::Session(SessionError {
                stage: SessionFailureStage::Refresh,
                too_large: false,
                cause: Some(msg.into()),
            }));
        }

        let refreshed = match self.refresh_session(prior).await {
            Ok(s) => s,
            Err(err) => {
                if matches!(err, QqError::Cancelled) {
                    return Err(err);
                }
                let stage = match &err {
                    QqError::Login(l) if l.step == "device-bootstrap" => {
                        SessionFailureStage::DeviceBootstrap
                    }
                    _ => SessionFailureStage::Refresh,
                };
                let failed = session_failure(stage, prior, Some(err));
                let msg = failed.to_string();
                let mut st = self.auth_state.write();
                if &st.session == prior && st.version == version {
                    st.refresh_failed = true;
                    st.refresh_err = Some(msg);
                }
                return Err(failed);
            }
        };

        {
            let mut st = self.auth_state.write();
            if &st.session != prior || st.version != version {
                return Ok(st.session.clone());
            }
            st.session = refreshed;
            st.pending = true;
            st.refresh_failed = false;
            st.refresh_err = None;
            st.version += 1;
        }
        self.persist_session(true).await
    }

    pub async fn account(&self) -> Result<Option<Profile>, QqError> {
        let prior = self.session_snapshot();
        let mut s = self.active_session_for_account().await?;
        if !s.valid() {
            if !s.music_key.is_empty() {
                return Err(session_failure(SessionFailureStage::Unusable, &s, None));
            }
            return Ok(None);
        }

        let mut res = self
            .rpc_value("music.UserInfo.userInfoServer", "GetLoginUserInfo", json!({}))
            .await;

        if s == prior
            && s.can_refresh()
            && res
                .as_ref()
                .err()
                .is_some_and(QqError::is_credential_rejection)
        {
            s = self.renew_session(&s).await?;
            if !s.valid() {
                return Ok(None);
            }
            res = self
                .rpc_value("music.UserInfo.userInfoServer", "GetLoginUserInfo", json!({}))
                .await;
        }

        let data = match res {
            Ok(v) => v,
            Err(err) => {
                if !s.can_refresh() && err.is_credential_rejection() {
                    let version_opt = {
                        let mut st = self.auth_state.write();
                        if st.session != s {
                            None
                        } else {
                            st.session = Session::default();
                            st.pending = false;
                            st.refresh_failed = false;
                            st.refresh_err = None;
                            st.version += 1;
                            Some(st.version)
                        }
                    };
                    if let Some(version) = version_opt {
                        self.delete_persisted_session_for_version(version).await;
                        return Err(session_failure(
                            SessionFailureStage::Unusable,
                            &s,
                            Some(err),
                        ));
                    }
                    return Ok(None);
                }
                return Err(err);
            }
        };

        let id = s.music_id.parse::<i64>().unwrap_or(0);
        let mut p = Profile {
            user_id: id,
            nickname: s.nickname.clone(),
            avatar_url: s.avatar_url.clone(),
        };
        if let Some(info) = data.get("info").and_then(|v| v.as_object()) {
            for key in ["nick", "nickname"] {
                if let Some(Value::String(v)) = info.get(key) {
                    if !v.is_empty() {
                        p.nickname = v.clone();
                        break;
                    }
                }
            }
            for key in ["headurl", "logo", "avatarUrl", "avatar"] {
                if let Some(Value::String(v)) = info.get(key) {
                    if !v.is_empty() {
                        p.avatar_url = v.clone();
                        break;
                    }
                }
            }
        }
        if p.nickname.is_empty() {
            p.nickname = s.music_id.clone();
        }
        Ok(Some(p))
    }

    pub async fn qr_key(&self) -> Result<(String, Vec<u8>), QqError> {
        let res = self.qr_key_inner().await;
        res.map_err(|e| wrap_login_err("qr-show", e))
    }

    async fn qr_key_inner(&self) -> Result<(String, Vec<u8>), QqError> {
        let nonce = random_hex(8);
        let mut url = url::Url::parse(&format!("{}/ssl/ptqrshow", self.config.qq_auth_base))
            .map_err(|e| QqError::Message(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("appid", "716027609")
            .append_pair("e", "2")
            .append_pair("l", "M")
            .append_pair("s", "3")
            .append_pair("d", "72")
            .append_pair("v", "4")
            .append_pair("t", &nonce)
            .append_pair("daid", "383")
            .append_pair("pt_3rd_aid", "100497308")
            .append_pair("u1", LOGIN_JUMP);

        let res = self
            .auth_send(Method::GET, url.as_str(), None, HeaderMap::new())
            .await?;
        let key = auth_cookie_from_headers(&res.headers, "qrsig", "ptlogin2.qq.com");
        if res.body.len() > 64 * 1024 {
            return Err(QqError::Message("qqmusic: oversized login response".into()));
        }
        if res.status != 200 || key.is_empty() {
            return Err(QqError::LoginResponse(LoginResponseError::new(
                "qr-signature",
            )));
        }
        if image::load_from_memory_with_format(&res.body, image::ImageFormat::Png).is_err() {
            return Err(QqError::LoginResponse(LoginResponseError::new("qr-image")));
        }

        let now = Instant::now();
        let mut st = self.auth_state.write();
        st.qr.retain(|_, v| v.expires > now);
        st.qr.insert(
            key.clone(),
            QrLoginEntry {
                image: res.body.clone(),
                expires: now + Duration::from_secs(120),
                wechat: None,
            },
        );
        Ok((key, res.body))
    }

    pub fn qr_image(&self, key: &str) -> Result<Vec<u8>, QqError> {
        let st = self.auth_state.read();
        st.qr
            .get(key)
            .map(|e| e.image.clone())
            .ok_or_else(|| QqError::LoginResponse(LoginResponseError::new("qr-key")))
    }

    pub fn cancel_qr(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let mut st = self.auth_state.write();
        if let Some(entry) = st.qr.remove(key) {
            if let Some(wx) = entry.wechat {
                wx.is_cancelled.store(true, Ordering::SeqCst);
                wx.cancelled.notify_waiters();
            }
        }
    }

    fn finish_qr(&self, key: &str, session: Session) -> bool {
        let mut st = self.auth_state.write();
        if !st.qr.contains_key(key) {
            return false;
        }
        st.session = session;
        st.pending = false;
        st.refresh_failed = false;
        st.refresh_err = None;
        st.version += 1;
        st.qr.remove(key);
        true
    }

    pub async fn qr_check(&self, key: &str) -> Result<QrCheckResult, QqError> {
        let entry = {
            let st = self.auth_state.read();
            st.qr.get(key).cloned()
        };
        let Some(entry) = entry else {
            return Ok(QrCheckResult {
                code: QR_EXPIRED,
                message: "二维码已失效".into(),
                nickname: String::new(),
                avatar_url: String::new(),
            });
        };
        if Instant::now() > entry.expires {
            return Ok(QrCheckResult {
                code: QR_EXPIRED,
                message: "二维码已失效".into(),
                nickname: String::new(),
                avatar_url: String::new(),
            });
        }
        if let Some(wx) = entry.wechat {
            return self
                .check_wechat_qr(key, wx)
                .await
                .map_err(|e| wrap_login_err("qr-poll", e));
        }

        let token = hash33(key, 0).to_string();
        let mut url = url::Url::parse(&format!("{}/ssl/ptqrlogin", self.config.qq_auth_base))
            .map_err(|e| QqError::Message(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("u1", LOGIN_JUMP)
            .append_pair("from_ui", "1")
            .append_pair("aid", "716027609")
            .append_pair("daid", "383")
            .append_pair("pt_3rd_aid", "100497308")
            .append_pair("ptqrtoken", &token);

        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::COOKIE,
            HeaderValue::from_str(&format!("qrsig={key}"))
                .map_err(|e| QqError::Message(e.to_string()))?,
        );
        let res = self
            .auth_send(Method::GET, url.as_str(), None, headers)
            .await?;
        if res.body.len() > 16384 {
            return Err(QqError::Message("qqmusic: oversized login response".into()));
        }
        let body_str = String::from_utf8_lossy(&res.body);
        let args = parse_ptui(&body_str)?;
        match args[0].as_str() {
            "66" => {
                return Ok(QrCheckResult {
                    code: QR_WAITING,
                    message: String::new(),
                    nickname: String::new(),
                    avatar_url: String::new(),
                });
            }
            "67" => {
                return Ok(QrCheckResult {
                    code: QR_SCANNED,
                    message: "请在手机 QQ 上确认登录".into(),
                    nickname: String::new(),
                    avatar_url: String::new(),
                });
            }
            "65" => {
                return Ok(QrCheckResult {
                    code: QR_EXPIRED,
                    message: "二维码已失效".into(),
                    nickname: String::new(),
                    avatar_url: String::new(),
                });
            }
            "0" => {}
            other => {
                return Err(QqError::Message(format!("qqmusic: QR status {other}")));
            }
        }

        let s = self.exchange_ptlogin(&args[2]).await?;
        if !self.finish_qr(key, s.clone()) {
            return Ok(QrCheckResult {
                code: QR_EXPIRED,
                message: "二维码已失效".into(),
                nickname: String::new(),
                avatar_url: String::new(),
            });
        }
        Ok(QrCheckResult {
            code: QR_CONFIRMED,
            message: "登录成功".into(),
            nickname: s.nickname,
            avatar_url: s.avatar_url,
        })
    }

    pub async fn exchange_ptlogin(&self, raw_url: &str) -> Result<Session, QqError> {
        let u = trusted_login_url(raw_url, "ssl.ptlogin2.graph.qq.com", "/check_sig")
            .map_err(|e| wrap_login_err("check-sig", e))?;
        let check_url = rewrite_base(&u, &self.config.qq_check_sig_base, DEFAULT_QQ_CHECK_SIG_BASE);
        let res = self
            .auth_send(Method::GET, &check_url, None, HeaderMap::new())
            .await
            .map_err(|e| wrap_login_err("check-sig", e))?;
        if res.status != 302 {
            return Err(wrap_login_err(
                "check-sig",
                QqError::Message("qqmusic: check_sig did not redirect".into()),
            ));
        }
        let loc = res
            .headers
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let jump = trusted_login_url(loc, "graph.qq.com", "/oauth2.0/login_jump")
            .map_err(|e| wrap_login_err("check-sig", e))?;

        let mut cookies = Vec::new();
        let mut skey = String::new();
        for name in ["p_uin", "p_skey", "pt_oauth_token"] {
            let v = auth_cookie_from_headers(&res.headers, name, "graph.qq.com");
            if v.is_empty() {
                return Err(wrap_login_err(
                    "check-sig",
                    QqError::Message("qqmusic: incomplete QQ authorization cookies".into()),
                ));
            }
            cookies.push(format!("{name}={v}"));
            if name == "p_skey" {
                skey = v;
            }
        }

        let jump_url = rewrite_base(&jump, &self.config.qq_graph_base, DEFAULT_QQ_GRAPH_BASE);
        let res = self
            .auth_send(Method::GET, &jump_url, None, HeaderMap::new())
            .await
            .map_err(|e| wrap_login_err("login-jump", e))?;
        if res.status != 200 {
            return Err(wrap_login_err(
                "login-jump",
                QqError::Message("qqmusic: login_jump failed".into()),
            ));
        }

        let state = random_hex(16);
        let ui_raw = random_hex(16);
        let ui_id = format!(
            "{}-{}-{}-{}-{}",
            &ui_raw[..8],
            &ui_raw[8..12],
            &ui_raw[12..16],
            &ui_raw[16..20],
            &ui_raw[20..]
        );
        let g_tk = hash33(&skey, 5381).to_string();
        let auth_time = Utc::now().timestamp_millis().to_string();
        let form_body = {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            form.append_pair("response_type", "code")
                .append_pair("client_id", "100497308")
                .append_pair(
                    "redirect_uri",
                    "https://y.qq.com/portal/wx_redirect.html?login_type=1&surl=https://y.qq.com/",
                )
                .append_pair("scope", "get_user_info,get_app_friends")
                .append_pair("state", &state)
                .append_pair("switch", "")
                .append_pair("from_ptlogin", "1")
                .append_pair("src", "1")
                .append_pair("update_auth", "1")
                .append_pair("openapi", "1010_1030")
                .append_pair("g_tk", &g_tk)
                .append_pair("auth_time", &auth_time)
                .append_pair("ui", &ui_id);
            form.finish().into_bytes()
        };

        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        headers.insert(
            reqwest::header::COOKIE,
            HeaderValue::from_str(&cookies.join("; "))
                .map_err(|e| QqError::Message(e.to_string()))?,
        );
        let authorize_url = format!("{}/oauth2.0/authorize", self.config.qq_graph_base);
        let res = self
            .auth_send(Method::POST, &authorize_url, Some(form_body), headers)
            .await
            .map_err(|e| wrap_login_err("authorize", e))?;
        if res.status != 302 {
            return Err(wrap_login_err(
                "authorize",
                QqError::Message("qqmusic: QQ authorization did not redirect".into()),
            ));
        }

        let loc = res
            .headers
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let back = trusted_login_url(loc, "y.qq.com", "/portal/wx_redirect.html")
            .map_err(|e| wrap_login_err("authorize", e))?;
        let mut codes = Vec::new();
        let mut states = Vec::new();
        for (k, v) in back.query_pairs() {
            if k == "code" {
                codes.push(v.into_owned());
            } else if k == "state" {
                states.push(v.into_owned());
            }
        }
        if codes.len() != 1
            || !OAUTH_CODE_RE.is_match(&codes[0])
            || states.len() != 1
            || states[0] != state
        {
            return Err(wrap_login_err(
                "authorize",
                QqError::Message("qqmusic: invalid QQ authorization state or code".into()),
            ));
        }

        let body = serde_json::to_vec(&json!({
            "comm": {"g_tk": 5381, "platform": "yqq", "ct": 24, "cv": 0},
            "req": {
                "module": "QQConnectLogin.LoginServer",
                "method": "QQLogin",
                "param": {"code": codes[0]}
            }
        }))?;
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let res = self
            .auth_send(Method::POST, &self.config.musicu_url, Some(body), headers)
            .await
            .map_err(|e| wrap_login_err("qq-login", e))?;
        if res.body.len() > 16384 {
            return Err(wrap_login_err(
                "qq-login",
                QqError::Message("qqmusic: oversized login response".into()),
            ));
        }
        decode_qq_login_response(&res.body).map_err(|e| wrap_login_err("qq-login", e))
    }

    pub async fn bootstrap_wechat_device(&self) -> Result<WechatDevice, QqError> {
        let mut d = new_wechat_device();
        let mut now = Utc::now();
        let proxy_url = format!("{}/tme/trpc/proxy", self.config.tme_base);
        for attempt in 0..2 {
            let (body, headers) = qimei_envelope(&d, now)?;
            let res = self
                .auth_send(Method::POST, &proxy_url, Some(body), headers)
                .await?;
            let server_time = res
                .headers
                .get(reqwest::header::DATE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| chrono::DateTime::parse_from_rfc2822(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            if res.body.len() > (64 << 10) {
                return Err(QqError::Message("qqmusic: oversized login response".into()));
            }
            let (q16, q36) = decode_qimei_response(&res.body);
            if !q16.is_empty() && !q36.is_empty() {
                d.qimei = q16;
                d.qimei36 = q36;
                break;
            }
            if attempt == 0 {
                if let Some(st) = server_time {
                    if (now - st).abs() > chrono::Duration::minutes(1) {
                        now = st;
                        continue;
                    }
                }
            }
            return Err(QqError::Message(
                "qqmusic: device bootstrap did not return QIMEI".into(),
            ));
        }

        let extra = empty_cookie_header();
        let val = self
            .rpc_with_session(
                &Session::default(),
                "music.getSession.session",
                "GetSession",
                json!({"uid": "", "vkey": 0, "caller": 0}),
                Some(d.comm()),
                Some(&extra),
            )
            .await
            .map_err(|e| wrap_login_err("device-bootstrap", e))?;
        let data_map = val.as_object().ok_or_else(|| {
            QqError::Message("qqmusic: missing device session".into())
        })?;
        let (uid, sid) = parse_get_session_response(data_map)?;
        d.uid = uid;
        d.sid = sid;
        Ok(d)
    }

    pub async fn wechat_qr_key(&self) -> Result<(String, Vec<u8>), QqError> {
        self.wechat_qr_key_inner()
            .await
            .map_err(|e| wrap_login_err("qr-show", e))
    }

    async fn wechat_qr_key_inner(&self) -> Result<(String, Vec<u8>), QqError> {
        let device = self.bootstrap_wechat_device().await?;
        let cookies = Arc::new(Mutex::new(HashMap::new()));
        let mut connect_url =
            url::Url::parse(&format!("{}/connect/qrconnect", self.config.wx_open_base))
                .map_err(|e| QqError::Message(e.to_string()))?;
        connect_url
            .query_pairs_mut()
            .append_pair("appid", WECHAT_APP_ID)
            .append_pair(
                "redirect_uri",
                "https://y.qq.com/portal/wx_redirect.html?login_type=2&surl=https://y.qq.com/",
            )
            .append_pair("response_type", "code")
            .append_pair("scope", "snsapi_login")
            .append_pair("state", "STATE")
            .append_pair(
                "href",
                "https://y.qq.com/mediastyle/music_v17/src/css/popup_wechat.css#wechat_redirect",
            );

        let page = self
            .wechat_send(connect_url.as_str(), "", 256 << 10, &cookies)
            .await?;
        let page_str = String::from_utf8_lossy(&page);
        let uuid = WECHAT_UUID_RE
            .captures(&page_str)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
            .ok_or_else(|| QqError::Message("qqmusic: missing WeChat QR identifier".into()))?;

        let qr_url = format!("{}/connect/qrcode/{}", self.config.wx_open_base, uuid);
        let img_bytes = self
            .wechat_send(&qr_url, WECHAT_CONNECT, 64 << 10, &cookies)
            .await?;
        if image::load_from_memory(&img_bytes).is_err() {
            return Err(QqError::LoginResponse(LoginResponseError::new("qr-image")));
        }

        let key = random_hex(24);
        let wx = WechatQrState {
            uuid,
            cookies,
            scanned: Arc::new(Mutex::new(false)),
            device,
            cancelled: Arc::new(Notify::new()),
            is_cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };

        let now = Instant::now();
        let mut st = self.auth_state.write();
        st.qr.retain(|_, v| {
            if v.expires <= now {
                if let Some(old_wx) = &v.wechat {
                    old_wx.is_cancelled.store(true, Ordering::SeqCst);
                    old_wx.cancelled.notify_waiters();
                }
                false
            } else {
                true
            }
        });
        st.qr.insert(
            key.clone(),
            QrLoginEntry {
                image: img_bytes.clone(),
                expires: now + Duration::from_secs(120),
                wechat: Some(wx),
            },
        );
        Ok((key, img_bytes))
    }

    async fn wechat_send(
        &self,
        url: &str,
        referer: &str,
        limit: usize,
        cookies: &Mutex<HashMap<String, String>>,
    ) -> Result<Vec<u8>, QqError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0"),
        );
        if !referer.is_empty() {
            if let Ok(hv) = HeaderValue::from_str(referer) {
                headers.insert(reqwest::header::REFERER, hv);
            }
        }
        {
            let jar = cookies.lock();
            if !jar.is_empty() {
                let mut pairs: Vec<String> = jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
                pairs.sort();
                if let Ok(hv) = HeaderValue::from_str(&pairs.join("; ")) {
                    headers.insert(reqwest::header::COOKIE, hv);
                }
            }
        }

        let res = self
            .config
            .transport
            .send(
                Method::GET,
                url,
                headers,
                None,
                true,
                Some(Duration::from_secs(20)),
            )
            .await?;

        {
            let mut jar = cookies.lock();
            for hv in res.headers.get_all(reqwest::header::SET_COOKIE) {
                if let Ok(raw) = hv.to_str() {
                    if let Some(nv) = raw.split(';').next() {
                        if let Some((k, v)) = nv.split_once('=') {
                            jar.insert(k.trim().to_string(), v.trim().to_string());
                        }
                    }
                }
            }
        }

        if res.status != 200 {
            return Err(QqError::Login(LoginError {
                step: "qr-poll".into(),
                cause: Box::new(crate::error::LoginHttpError(res.status)),
            }));
        }
        if res.body.len() > limit {
            return Err(QqError::Message("qqmusic: oversized login response".into()));
        }
        Ok(res.body)
    }

    async fn check_wechat_qr(
        &self,
        key: &str,
        wx: WechatQrState,
    ) -> Result<QrCheckResult, QqError> {
        let mut url = url::Url::parse(&format!("{}/connect/l/qrconnect", self.config.wx_lp_base))
            .map_err(|e| QqError::Message(e.to_string()))?;
        let scanned_before = *wx.scanned.lock();
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("uuid", &wx.uuid)
                .append_pair("_", &Utc::now().timestamp_millis().to_string());
            if scanned_before {
                qp.append_pair("last", "404");
            }
        }

        let send_fut = self.wechat_send(
            url.as_str(),
            "https://open.weixin.qq.com/",
            16384,
            &wx.cookies,
        );
        let body = tokio::select! {
            _ = wx.cancelled.notified() => {
                return Ok(QrCheckResult {
                    code: QR_EXPIRED,
                    message: "二维码已失效".into(),
                    nickname: String::new(),
                    avatar_url: String::new(),
                });
            }
            res = send_fut => match res {
                Ok(b) => b,
                Err(QqError::Http(ref e)) if e.is_timeout() => {
                    if *wx.scanned.lock() {
                        return Ok(QrCheckResult {
                            code: QR_SCANNED,
                            message: "请在微信上确认登录".into(),
                            nickname: String::new(),
                            avatar_url: String::new(),
                        });
                    }
                    return Ok(QrCheckResult {
                        code: QR_WAITING,
                        message: String::new(),
                        nickname: String::new(),
                        avatar_url: String::new(),
                    });
                }
                Err(e) => return Err(e),
            }
        };

        let text = String::from_utf8_lossy(&body);
        let caps = WECHAT_STATUS_RE
            .captures(&text)
            .ok_or_else(|| QqError::Message("qqmusic: malformed WeChat QR status".into()))?;
        let code_str = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let wx_code = caps.get(2).map(|m| m.as_str()).unwrap_or("");

        match code_str {
            "408" => {
                if *wx.scanned.lock() {
                    Ok(QrCheckResult {
                        code: QR_SCANNED,
                        message: "请在微信上确认登录".into(),
                        nickname: String::new(),
                        avatar_url: String::new(),
                    })
                } else {
                    Ok(QrCheckResult {
                        code: QR_WAITING,
                        message: String::new(),
                        nickname: String::new(),
                        avatar_url: String::new(),
                    })
                }
            }
            "404" => {
                *wx.scanned.lock() = true;
                Ok(QrCheckResult {
                    code: QR_SCANNED,
                    message: "请在微信上确认登录".into(),
                    nickname: String::new(),
                    avatar_url: String::new(),
                })
            }
            "402" | "403" => {
                self.cancel_qr(key);
                Ok(QrCheckResult {
                    code: QR_EXPIRED,
                    message: "二维码已失效".into(),
                    nickname: String::new(),
                    avatar_url: String::new(),
                })
            }
            "405" => {
                if wx_code.is_empty() {
                    return Err(QqError::Message(
                        "qqmusic: missing WeChat authorization code".into(),
                    ));
                }
                let s = self
                    .exchange_session(
                        json!({"code": wx_code, "strAppid": WECHAT_APP_ID}),
                        None,
                        &wx.device,
                    )
                    .await?;
                if wx.is_cancelled.load(Ordering::SeqCst) || !self.finish_qr(key, s.clone()) {
                    return Ok(QrCheckResult {
                        code: QR_EXPIRED,
                        message: "二维码已失效".into(),
                        nickname: String::new(),
                        avatar_url: String::new(),
                    });
                }
                wx.is_cancelled.store(true, Ordering::SeqCst);
                wx.cancelled.notify_waiters();
                Ok(QrCheckResult {
                    code: QR_CONFIRMED,
                    message: "登录成功".into(),
                    nickname: s.nickname,
                    avatar_url: s.avatar_url,
                })
            }
            other => Err(QqError::Message(format!(
                "qqmusic: WeChat QR status {other}"
            ))),
        }
    }

    pub async fn exchange_session(
        &self,
        param: Value,
        prior: Option<&Session>,
        device: &WechatDevice,
    ) -> Result<Session, QqError> {
        let mut comm = device.comm();
        let mut login_type = 1i32;
        if let Some(p) = prior {
            login_type = p.login_type;
            comm.insert("qq".into(), Value::from(p.music_id.as_str()));
            comm.insert("authst".into(), Value::from(p.music_key.as_str()));
        }
        comm.insert("tmeLoginType".into(), Value::from(login_type));

        let body = serde_json::to_vec(&json!({
            "comm": Value::Object(comm),
            "req": {
                "module": "music.login.LoginServer",
                "method": "Login",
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
        if let Some(p) = prior {
            if let Ok(hv) = HeaderValue::from_str(&p.cookie_header()) {
                headers.insert(reqwest::header::COOKIE, hv);
            }
        }

        let res = self
            .auth_send(Method::POST, &self.config.musicu_url, Some(body), headers)
            .await
            .map_err(|e| wrap_login_err("qq-login", e))?;
        if res.body.len() > 16384 {
            return Err(wrap_login_err(
                "qq-login",
                QqError::Message("qqmusic: oversized login response".into()),
            ));
        }
        let mut s =
            decode_login_response(&res.body, login_type).map_err(|e| wrap_login_err("qq-login", e))?;
        s.device = Some(device.clone());
        Ok(s)
    }

    pub async fn refresh_session(&self, s: &Session) -> Result<Session, QqError> {
        let device = match &s.device {
            Some(d) => d.clone(),
            None => self
                .bootstrap_wechat_device()
                .await
                .map_err(|e| wrap_login_err("device-bootstrap", e))?,
        };
        let mut param = Map::new();
        param.insert("openid".into(), Value::from(s.open_id.as_str()));
        param.insert("refresh_token".into(), Value::from(s.refresh_token.as_str()));
        param.insert("musickey".into(), Value::from(s.music_key.as_str()));
        param.insert("refresh_key".into(), Value::from(s.refresh_key.as_str()));
        param.insert("loginMode".into(), Value::from(2));
        if s.login_type == 2 {
            let id = s
                .music_id
                .parse::<i64>()
                .map_err(|_| QqError::LoginResponse(LoginResponseError::new("id")))?;
            if id <= 0 {
                return Err(QqError::LoginResponse(LoginResponseError::new("id")));
            }
            param.insert("musicid".into(), Value::from(id));
            param.insert("access_token".into(), Value::from(s.access_token.as_str()));
            param.insert("expired_in".into(), Value::from(s.expired_at));
        } else {
            param.insert("str_musicid".into(), Value::from(s.music_id.as_str()));
            param.insert("unionid".into(), Value::from(s.union_id.as_str()));
        }

        let mut refreshed = self
            .exchange_session(Value::Object(param), Some(s), &device)
            .await?;
        if refreshed.music_id != s.music_id {
            return Err(QqError::LoginResponse(LoginResponseError::new("id")));
        }
        if refreshed.open_id.is_empty() {
            refreshed.open_id = s.open_id.clone();
        }
        if refreshed.access_token.is_empty() {
            refreshed.access_token = s.access_token.clone();
        }
        if refreshed.expired_at == 0 && refreshed.access_token == s.access_token {
            refreshed.expired_at = s.expired_at;
        }
        if refreshed.refresh_token.is_empty() {
            refreshed.refresh_token = s.refresh_token.clone();
        }
        if refreshed.union_id.is_empty() {
            refreshed.union_id = s.union_id.clone();
        }
        if refreshed.refresh_key.is_empty() {
            refreshed.refresh_key = s.refresh_key.clone();
        }
        if refreshed.nickname.is_empty() {
            refreshed.nickname = s.nickname.clone();
        }
        if refreshed.avatar_url.is_empty() {
            refreshed.avatar_url = s.avatar_url.clone();
        }
        if refreshed.encrypt_uin.is_empty() {
            refreshed.encrypt_uin = s.encrypt_uin.clone();
        }
        Ok(refreshed)
    }
}

fn rewrite_base(u: &url::Url, configured_base: &str, default_base: &str) -> String {
    if configured_base == default_base {
        return u.to_string();
    }
    let Ok(mut base) = url::Url::parse(configured_base) else {
        return u.to_string();
    };
    base.set_path(u.path());
    base.set_query(u.query());
    base.set_fragment(u.fragment());
    base.to_string()
}
