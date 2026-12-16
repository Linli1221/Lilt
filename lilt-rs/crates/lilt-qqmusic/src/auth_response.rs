use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use url::Url;

use crate::error::{LoginResponseError, QqError};
use crate::models::{obj, text, Session};

pub const QR_EXPIRED: i32 = 800;
pub const QR_WAITING: i32 = 801;
pub const QR_SCANNED: i32 = 802;
pub const QR_CONFIRMED: i32 = 803;

static PTUI_STRING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^'((?:[^'\\\r\n]|\\(?:['\\nrt]|x[0-9a-fA-F]{2}|u[0-9a-fA-F]{4}))*)'\s*").unwrap()
});

pub fn hash33(s: &str, initial: u32) -> u32 {
    let mut h = initial;
    for ch in s.chars() {
        h = h.wrapping_mul(33).wrapping_add(ch as u32);
    }
    h & 0x7fff_ffff
}

pub fn trusted_login_url(raw: &str, host: &str, path: &str) -> Result<Url, QqError> {
    let u = Url::parse(raw).map_err(|_| QqError::Message("qqmusic: invalid login redirect".into()))?;
    // Note: in Go url.Parse("https://host:443/path").Host includes ":443", which mismatches "host"!
    // url::Url::host_str() omits default port 443, so also check the raw authority matches host without an explicit port.
    let raw_authority = raw
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .unwrap_or("");
    let authority_host = u.host_str().unwrap_or("");
    if u.scheme() != "https"
        || authority_host != host
        || raw_authority != host
        || u.port().is_some()
        || u.path() != path
        || !u.username().is_empty()
        || u.password().is_some()
        || u.fragment().is_some()
    {
        return Err(QqError::Message("qqmusic: invalid login redirect".into()));
    }
    Ok(u)
}

pub fn parse_ptui(body: &str) -> Result<Vec<String>, QqError> {
    let trimmed = body.trim().strip_suffix(';').unwrap_or(body.trim());
    let inner = trimmed
        .strip_prefix("ptuiCB(")
        .and_then(|s| s.strip_suffix(')'))
        .ok_or_else(|| QqError::Message("qqmusic: malformed QR status".into()))?;
    let mut rest = inner.trim();
    let mut values = Vec::new();
    while !rest.is_empty() {
        let caps = PTUI_STRING_RE
            .captures(rest)
            .ok_or_else(|| QqError::Message("qqmusic: malformed QR status".into()))?;
        let raw_match = caps.get(0).unwrap().as_str();
        let inner_str = caps.get(1).unwrap().as_str();
        let mut value = String::new();
        let bytes = inner_str.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != b'\\' {
                let ch = inner_str[i..].chars().next().unwrap();
                value.push(ch);
                i += ch.len_utf8();
                continue;
            }
            i += 1;
            if i >= bytes.len() {
                return Err(QqError::Message("qqmusic: malformed QR status".into()));
            }
            match bytes[i] {
                b'n' => {
                    value.push('\n');
                    i += 1;
                }
                b'r' => {
                    value.push('\r');
                    i += 1;
                }
                b't' => {
                    value.push('\t');
                    i += 1;
                }
                b'x' | b'u' => {
                    let n = if bytes[i] == b'u' { 4 } else { 2 };
                    if i + 1 + n > bytes.len() {
                        return Err(QqError::Message("qqmusic: malformed QR status".into()));
                    }
                    let hex_str = &inner_str[i + 1..i + 1 + n];
                    if let Ok(code) = u32::from_str_radix(hex_str, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            value.push(ch);
                        }
                    }
                    i += 1 + n;
                }
                other => {
                    value.push(other as char);
                    i += 1;
                }
            }
        }
        values.push(value);
        rest = rest[raw_match.len()..].trim();
        if rest.is_empty() {
            break;
        }
        if !rest.starts_with(',') || values.len() >= 7 {
            return Err(QqError::Message("qqmusic: malformed QR status".into()));
        }
        rest = rest[1..].trim();
        if rest.is_empty() {
            return Err(QqError::Message("qqmusic: malformed QR status".into()));
        }
    }
    if !(6..=7).contains(&values.len()) {
        return Err(QqError::Message("qqmusic: malformed QR status".into()));
    }
    Ok(values)
}

pub fn login_optional_int(raw: Option<&Value>) -> i64 {
    let Some(val) = raw else {
        return 0;
    };
    match val {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub fn decode_qq_login_response(body: &[u8]) -> Result<Session, QqError> {
    decode_login_response(body, 2)
}

pub fn decode_login_response(body: &[u8], expected_type: i32) -> Result<Session, QqError> {
    #[derive(Deserialize)]
    struct ReqBody {
        code: Option<i64>,
        data: Option<Value>,
    }
    #[derive(Deserialize)]
    struct Outer {
        code: Option<i64>,
        req: Option<ReqBody>,
    }

    let result: Outer = serde_json::from_slice(body)
        .map_err(|_| QqError::LoginResponse(LoginResponseError::new("json")))?;
    let (Some(code), Some(req)) = (result.code, result.req) else {
        return Err(QqError::LoginResponse(LoginResponseError::new("status")));
    };
    let Some(req_code) = req.code else {
        return Err(QqError::LoginResponse(LoginResponseError::new("status")));
    };
    if code != 0 || req_code != 0 {
        return Err(QqError::LoginResponse(LoginResponseError {
            kind: "rejected",
            gateway: code,
            business: req_code,
            login_type: 0,
        }));
    }
    let Some(data_val) = req.data else {
        return Err(QqError::LoginResponse(LoginResponseError::new("data")));
    };
    let data: &Map<String, Value> = obj(Some(&data_val))
        .ok_or_else(|| QqError::LoginResponse(LoginResponseError::new("data")))?;

    let mut id = if expected_type == 1 {
        text(data, &["str_musicid"])
    } else {
        String::new()
    };
    if id.is_empty() {
        id = text(data, &["musicid"]);
    }
    if id.is_empty() {
        if let Some(v) = data.get("musicid") {
            if !v.is_null() {
                id = v.to_string().trim().to_string();
            }
        }
    }
    let id_num = id
        .parse::<i64>()
        .map_err(|_| QqError::LoginResponse(LoginResponseError::new("id")))?;
    if id_num <= 0 {
        return Err(QqError::LoginResponse(LoginResponseError::new("id")));
    }

    let key = text(data, &["musickey"]);
    if key.is_empty() {
        return Err(QqError::LoginResponse(LoginResponseError::new("key")));
    }

    let mut login_type = login_optional_int(data.get("loginType")) as i32;
    if login_type == 0 && expected_type == 1 {
        login_type = 1;
    }
    if login_type != expected_type {
        return Err(QqError::LoginResponse(LoginResponseError {
            kind: "type",
            gateway: 0,
            business: 0,
            login_type,
        }));
    }

    let mut s = Session {
        music_id: id,
        music_key: key,
        login_type,
        created_at: login_optional_int(data.get("musickeyCreateTime")),
        expires_in: login_optional_int(data.get("keyExpiresIn")),
        nickname: text(data, &["nick"]),
        avatar_url: text(data, &["logo"]),
        encrypt_uin: text(data, &["encryptUin"]),
        open_id: text(data, &["openid"]),
        refresh_token: text(data, &["refresh_token"]),
        union_id: text(data, &["unionid"]),
        refresh_key: text(data, &["refresh_key"]),
        ..Default::default()
    };
    if expected_type == 2 {
        s.access_token = text(data, &["access_token"]);
        s.expired_at = login_optional_int(data.get("expired_at"));
    }
    if !s.valid() {
        return Err(QqError::LoginResponse(LoginResponseError::new("expired")));
    }
    Ok(s)
}

/// Extracts the latest cookie value for `(name, domain)` from `Set-Cookie` headers,
/// respecting deletion (`Max-Age <= 0` or `Expires=Thu, 01 Jan 1970...`).
pub fn auth_cookie_from_headers(headers: &reqwest::header::HeaderMap, name: &str, domain: &str) -> String {
    let mut value = String::new();
    for hv in headers.get_all(reqwest::header::SET_COOKIE) {
        let Ok(raw) = hv.to_str() else {
            continue;
        };
        let mut parts = raw.split(';');
        let Some(nv) = parts.next() else {
            continue;
        };
        let Some((c_name, c_val)) = nv.split_once('=') else {
            continue;
        };
        if c_name.trim() != name {
            continue;
        }
        let mut c_domain = String::new();
        let mut expired = false;
        for attr in parts {
            let attr = attr.trim();
            if let Some((k, v)) = attr.split_once('=') {
                if k.trim().eq_ignore_ascii_case("domain") {
                    c_domain = v.trim().trim_start_matches('.').to_ascii_lowercase();
                } else if k.trim().eq_ignore_ascii_case("max-age") {
                    if let Ok(age) = v.trim().parse::<i64>() {
                        if age <= 0 {
                            expired = true;
                        }
                    }
                } else if k.trim().eq_ignore_ascii_case("expires") {
                    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(v.trim()) {
                        if dt.timestamp() <= 0 {
                            expired = true;
                        }
                    } else if v.trim().contains("1970") {
                        expired = true;
                    }
                }
            }
        }
        if c_domain == domain {
            value = if expired {
                String::new()
            } else {
                c_val.trim().to_string()
            };
        }
    }
    value
}
