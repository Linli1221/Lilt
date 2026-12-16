use std::fmt;

use lilt_core::LiltError;
use thiserror::Error;

/// QQ Music protocol-level gateway/business error.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("qqmusic: {module}/{method}: gateway={global_code} code={code}")]
pub struct ProtocolError {
    pub global_code: i64,
    pub code: i64,
    pub module: String,
    pub method: String,
}

/// Login flow failure retaining stage without leaking temporary authorization URLs or secrets.
#[derive(Debug, Error)]
pub struct LoginError {
    pub step: String,
    #[source]
    pub cause: Box<dyn std::error::Error + Send + Sync>,
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&login_error_message_from_parts(&self.step, &*self.cause))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("HTTP {0}")]
pub struct LoginHttpError(pub u16);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{}", self.message())]
pub struct LoginResponseError {
    pub kind: &'static str,
    pub gateway: i64,
    pub business: i64,
    pub login_type: i32,
}

impl LoginResponseError {
    pub fn new(kind: &'static str) -> Self {
        Self {
            kind,
            gateway: 0,
            business: 0,
            login_type: 0,
        }
    }

    pub fn message(&self) -> String {
        match self.kind {
            "qr-signature" => "QQ 未返回二维码签名（Q201），请刷新重试".into(),
            "qr-image" => "登录服务返回的二维码图片无效（Q202），请刷新重试".into(),
            "qr-key" => "二维码已失效（Q203），请刷新重试".into(),
            "rejected" => format!(
                "QQ 音乐拒绝登录（服务码 {}/{}）",
                self.gateway, self.business
            ),
            "json" => "QQ 音乐登录响应无法解析（L201）".into(),
            "status" => "QQ 音乐未返回登录状态（L202）".into(),
            "data" => "QQ 音乐未返回登录数据（L203）".into(),
            "id" => "QQ 音乐返回的账号标识无效（L204）".into(),
            "key" => "QQ 音乐未返回登录凭据（L205）".into(),
            "type" => format!("QQ 音乐返回未支持的登录类型（{}）", self.login_type),
            "expired" => "QQ 音乐返回的登录凭据已过期，请重新扫码".into(),
            _ => "QQ 音乐登录响应无效（L200）".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFailureStage {
    Read,
    Decode,
    Unusable,
    Save,
    Refresh,
    DeviceBootstrap,
    Delete,
}

impl SessionFailureStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Decode => "decode",
            Self::Unusable => "unusable",
            Self::Save => "save",
            Self::Refresh => "refresh",
            Self::DeviceBootstrap => "device-bootstrap",
            Self::Delete => "delete",
        }
    }
}

#[derive(Debug, Error)]
pub struct SessionError {
    pub stage: SessionFailureStage,
    pub too_large: bool,
    #[source]
    pub cause: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&session_error_message(self))
    }
}

impl SessionError {
    pub fn needs_login(&self) -> bool {
        matches!(
            self.stage,
            SessionFailureStage::Decode | SessionFailureStage::Unusable
        )
    }

    pub fn needs_reload(&self) -> bool {
        self.stage == SessionFailureStage::Read
    }
}

pub fn session_error_message(err: &SessionError) -> String {
    match err.stage {
        SessionFailureStage::Read => "无法读取系统保存的登录凭据，请重试恢复（S101）".into(),
        SessionFailureStage::Decode => "保存的登录凭据已损坏，请重新扫码（S102）".into(),
        SessionFailureStage::Unusable => "登录凭据已失效且无法续期，请重新扫码（S103）".into(),
        SessionFailureStage::Save => {
            if err.too_large {
                "登录凭据超过系统存储大小限制（S105）".into()
            } else {
                "登录凭据保存失败，请重试保存（S104）".into()
            }
        }
        SessionFailureStage::Refresh
        | SessionFailureStage::DeviceBootstrap
        | SessionFailureStage::Delete => {
            if let Some(cause) = &err.cause {
                if let Some(resp) = cause.downcast_ref::<LoginResponseError>() {
                    if resp.kind == "rejected" {
                        return format!(
                            "登录续期失败，请稍后重试（服务码 {}/{}）",
                            resp.gateway, resp.business
                        );
                    }
                    return "登录续期响应异常，请稍后重试（S107）".into();
                }
                if let Some(proto) = cause.downcast_ref::<ProtocolError>() {
                    return format!(
                        "登录验证失败，请稍后重试（服务码 {}/{}）",
                        proto.global_code, proto.code
                    );
                }
            }
            "登录恢复暂时失败，请检查网络后重试（S106）".into()
        }
    }
}

pub fn login_step_for_url(raw: &str) -> &'static str {
    let Ok(u) = url::Url::parse(raw) else {
        return "login";
    };
    match u.path() {
        "/ssl/ptqrshow" => "qr-show",
        "/tme/trpc/proxy" => "device-bootstrap",
        "/ssl/ptqrlogin" => "qr-poll",
        "/check_sig" => "check-sig",
        "/oauth2.0/login_jump" => "login-jump",
        "/oauth2.0/authorize" => "authorize",
        "/cgi-bin/musicu.fcg" => "qq-login",
        _ => "login",
    }
}

pub fn login_error_message_from_parts(
    step: &str,
    cause: &(dyn std::error::Error + 'static),
) -> String {
    if let Some(sess) = cause.downcast_ref::<SessionError>() {
        return session_error_message(sess);
    }
    if let Some(resp) = cause.downcast_ref::<LoginResponseError>() {
        return resp.message();
    }
    let stage = match step {
        "qr-show" => "二维码获取",
        "device-bootstrap" => "登录设备初始化",
        "qr-poll" => "扫码状态查询",
        "qr-image" => "二维码图片解析",
        "check-sig" => "QQ 授权校验",
        "login-jump" => "QQ 授权跳转",
        "authorize" => "QQ 授权确认",
        "qq-login" => "QQ 音乐登录",
        _ => "登录",
    };
    if let Some(status) = cause.downcast_ref::<LoginHttpError>() {
        return format!("{stage}服务返回 HTTP {}，请刷新二维码重试", status.0);
    }
    if let Some(req_err) = cause.downcast_ref::<reqwest::Error>() {
        if req_err.is_timeout() {
            return format!("{stage}超时，请刷新二维码重试");
        }
        if req_err.is_connect() {
            return format!("{stage}连接失败（N201），请检查网络后重试");
        }
        return format!("{stage}连接被中断，请刷新二维码重试");
    }
    if let Some(io_err) = cause.downcast_ref::<std::io::Error>() {
        if io_err.kind() == std::io::ErrorKind::TimedOut {
            return format!("{stage}超时，请刷新二维码重试");
        }
        if matches!(
            io_err.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        ) {
            return format!("{stage}连接被中断，请刷新二维码重试");
        }
        return format!("{stage}连接失败（N201），请检查网络后重试");
    }
    if step == "qq-login" {
        return "QQ 音乐登录响应异常（L200）".into();
    }
    format!("{stage}失败，请刷新二维码重试")
}

#[derive(Debug, Clone, Error)]
#[error("qqmusic: search temporarily unavailable; retry after {}s", retry_after.as_secs())]
pub struct SearchCooldownError {
    pub retry_after: std::time::Duration,
    pub cause: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("qqmusic: empty search response filtered (is_filter={filter})")]
pub struct SearchFilterError {
    pub filter: i64,
}

/// Redacts signed stream URLs without disguising stream errors as login failures.
#[derive(Debug, Error)]
#[error("{}", self.redacted_message())]
pub struct StreamProbeError {
    #[source]
    pub cause: Box<dyn std::error::Error + Send + Sync>,
}

impl StreamProbeError {
    pub fn redacted_message(&self) -> &'static str {
        if let Some(req_err) = self.cause.downcast_ref::<reqwest::Error>() {
            if req_err.is_timeout() {
                return "音频流连接超时，请检查网络后重试";
            }
            if req_err.is_connect() {
                return "音频流连接失败，请检查网络后重试";
            }
            return "音频流探测失败，请检查网络后重试";
        }
        if let Some(io_err) = self.cause.downcast_ref::<std::io::Error>() {
            return match io_err.kind() {
                std::io::ErrorKind::TimedOut => "音频流连接超时，请检查网络后重试",
                std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset => {
                    "音频流连接被中断，请重试"
                }
                _ => "音频流探测失败，请检查网络后重试",
            };
        }
        "音频流探测失败，请检查网络后重试"
    }
}

/// Unified crate error convertible into `lilt_core::LiltError`.
#[derive(Debug, Error)]
pub enum QqError {
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Login(#[from] LoginError),
    #[error(transparent)]
    LoginResponse(#[from] LoginResponseError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("登录续期失败，请重新登录")]
    LoginRequired(#[source] Option<Box<SessionError>>),
    #[error(transparent)]
    SearchCooldown(#[from] SearchCooldownError),
    #[error(transparent)]
    SearchFilter(#[from] SearchFilterError),
    #[error(transparent)]
    StreamProbe(#[from] StreamProbeError),
    #[error("QQ 音乐未提供此歌曲的播放链接，可能需要登录或相应会员权限")]
    Unavailable,
    #[error("QQ 音乐暂不支持此功能")]
    Unsupported,
    #[error("请先登录 QQ 音乐")]
    AuthRequired,
    #[error("操作已取消")]
    Cancelled,
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("qrc error: {0}")]
    Qrc(#[from] crate::qrc::QrcError),
    #[error("{0}")]
    Message(String),
}

impl QqError {
    pub fn is_credential_rejection(&self) -> bool {
        matches!(
            self,
            Self::Protocol(p) if p.global_code == 0 && matches!(p.code, 1000 | 104400 | 104401)
        )
    }

    pub fn session_needs_login(&self) -> bool {
        match self {
            Self::Session(s) => s.needs_login(),
            Self::Login(l) => l
                .cause
                .downcast_ref::<SessionError>()
                .is_some_and(SessionError::needs_login),
            _ => false,
        }
    }

    pub fn session_needs_reload(&self) -> bool {
        match self {
            Self::Session(s) => s.needs_reload(),
            Self::Login(l) => l
                .cause
                .downcast_ref::<SessionError>()
                .is_some_and(SessionError::needs_reload),
            _ => false,
        }
    }

    pub fn clone_preservable(&self) -> Self {
        match self {
            Self::Protocol(p) => Self::Protocol(p.clone()),
            Self::LoginResponse(r) => Self::LoginResponse(r.clone()),
            Self::SearchCooldown(c) => Self::SearchCooldown(c.clone()),
            Self::SearchFilter(f) => Self::SearchFilter(*f),
            Self::Unavailable => Self::Unavailable,
            Self::Unsupported => Self::Unsupported,
            Self::AuthRequired => Self::AuthRequired,
            Self::Cancelled => Self::Cancelled,
            Self::Message(m) => Self::Message(m.clone()),
            other => Self::Message(other.to_string()),
        }
    }
}

impl From<QqError> for LiltError {
    fn from(err: QqError) -> Self {
        match err {
            QqError::Protocol(p) => LiltError::Protocol {
                code: p.code,
                subcode: 0,
                module: p.module,
                method: p.method,
            },
            QqError::Login(l) => LiltError::AuthRequired(l.to_string()),
            QqError::LoginResponse(r) => LiltError::AuthRequired(r.to_string()),
            QqError::Session(s) => LiltError::AuthRequired(s.to_string()),
            QqError::LoginRequired(inner) => {
                let msg = inner
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "登录续期失败，请重新登录".to_string());
                LiltError::AuthRequired(msg)
            }
            QqError::AuthRequired => LiltError::AuthRequired("请先登录 QQ 音乐".into()),
            QqError::Unavailable => {
                LiltError::Unavailable("QQ 音乐未提供此歌曲的播放链接，可能需要登录或相应会员权限".into())
            }
            QqError::Unsupported => LiltError::Unsupported("QQ 音乐暂不支持此功能".into()),
            QqError::Cancelled => LiltError::Cancelled,
            QqError::Http(e) => LiltError::Network(redact_url_from_error(&e.to_string())),
            QqError::StreamProbe(s) => LiltError::Network(s.to_string()),
            QqError::Io(e) => LiltError::Io(e),
            QqError::Json(e) => LiltError::Json(e),
            QqError::Qrc(e) => LiltError::Other(e.to_string()),
            QqError::SearchCooldown(c) => LiltError::Network(c.to_string()),
            QqError::SearchFilter(f) => LiltError::Network(f.to_string()),
            QqError::Message(m) => LiltError::Other(m),
        }
    }
}

fn redact_url_from_error(msg: &str) -> String {
    if let Some(idx) = msg.find(" for url (") {
        msg[..idx].to_string()
    } else {
        msg.to_string()
    }
}
