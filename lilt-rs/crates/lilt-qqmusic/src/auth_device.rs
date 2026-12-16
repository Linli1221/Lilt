use std::collections::HashMap;

use aes::Aes128;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::RngCore;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Map, Value};

use crate::error::{LoginError, LoginResponseError, QqError};
use crate::models::{obj, text, WechatDevice};

const QIMEI_APP_KEY: &str = "0AND0HD6FE4HY80F";
const QIMEI_MODULUS_HEX: &str = "c4231830a2eb5fc2827170641e79d80fec51bda9a22e4b4ab37d1f205a4ae44d928cda25879f66a3429051663312a127faf8a246bdaaf63918417e90d7c95b5908aa6a2d0f852e4a6770294a548ac1c2fe8f1f252fb826f4ac86ab9a00e7ce47d002a56e7c4b51eb889acc60ca6adbc9f72e81f4d31b1dd7464805264530ab1d";

pub fn random_hex(bytes_len: usize) -> String {
    let mut b = vec![0u8; bytes_len];
    rand::rng().fill_bytes(&mut b);
    hex::encode(b)
}

pub fn device_digits(n: usize) -> String {
    let mut out = String::with_capacity(n);
    let mut buf = [0u8; 32];
    while out.len() < n {
        rand::rng().fill_bytes(&mut buf);
        for &byte in &buf {
            if byte < 250 {
                out.push((b'0' + (byte % 10)) as char);
                if out.len() == n {
                    break;
                }
            }
        }
    }
    out
}

pub fn new_wechat_device() -> WechatDevice {
    let android_id = random_hex(8);
    let open_udid = random_hex(16);
    let imei_prefix = device_digits(14);
    let mut sum = 0u32;
    for (i, ch) in imei_prefix.bytes().enumerate() {
        let mut n = u32::from(ch - b'0');
        if i % 2 == 1 {
            n *= 2;
            if n > 9 {
                n -= 9;
            }
        }
        sum += n;
    }
    let check = (10 - (sum % 10)) % 10;
    let imei = format!("{imei_prefix}{check}");
    WechatDevice {
        android_id,
        open_udid,
        imei,
        ..Default::default()
    }
}

pub fn protocol_md5(parts: &[&str]) -> String {
    let mut hasher = Md5::new();
    for p in parts {
        hasher.update(p.as_bytes());
    }
    hex::encode(hasher.finalize())
}

fn rsa_pkcs1_v15_encrypt_1024(modulus_hex: &str, plaintext: &[u8]) -> Result<Vec<u8>, QqError> {
    const K: usize = 128;
    if plaintext.len() > K - 11 {
        return Err(QqError::Message("RSA plaintext too long".into()));
    }
    let ps_len = K - 3 - plaintext.len();
    let mut ps = Vec::with_capacity(ps_len);
    let mut buf = [0u8; 64];
    while ps.len() < ps_len {
        rand::rng().fill_bytes(&mut buf);
        for &b in &buf {
            if b != 0 {
                ps.push(b);
                if ps.len() == ps_len {
                    break;
                }
            }
        }
    }
    let mut em = Vec::with_capacity(K);
    em.push(0x00);
    em.push(0x02);
    em.extend_from_slice(&ps);
    em.push(0x00);
    em.extend_from_slice(plaintext);

    let n = BigUint::parse_bytes(modulus_hex.as_bytes(), 16)
        .ok_or_else(|| QqError::Message("invalid RSA modulus".into()))?;
    let e = BigUint::from(65537u32);
    let m = BigUint::from_bytes_be(&em);
    let c = m.modpow(&e, &n);
    let raw = c.to_bytes_be();
    let mut out = vec![0u8; K];
    let offset = K.saturating_sub(raw.len());
    let copy_len = raw.len().min(K);
    out[offset..offset + copy_len].copy_from_slice(&raw[raw.len() - copy_len..]);
    Ok(out)
}

pub fn qimei_envelope(
    d: &WechatDevice,
    now: DateTime<Utc>,
) -> Result<(Vec<u8>, HeaderMap), QqError> {
    let crypt_key = random_hex(8);
    let nonce = random_hex(8);
    let first = device_digits(6);
    let second = device_digits(9);

    let mut dated = [false; 41];
    for idx in [
        1, 2, 13, 14, 17, 18, 21, 22, 25, 26, 29, 30, 33, 34, 37, 38,
    ] {
        dated[idx] = true;
    }

    let ym = now.format("%Y-%m").to_string();
    let mut beacon = String::new();
    for i in 1..=40 {
        let v = if i == 3 {
            "0000000000000000".to_string()
        } else if i == 4 {
            crypt_key.replace('0', "1")
        } else if dated[i] {
            format!("{ym}-01{first}.{second}")
        } else {
            device_digits(4)
        };
        beacon.push_str(&format!("k{i}:{v};"));
    }

    let uptime = (now - ChronoDuration::hours(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let reserved = serde_json::to_string(&json!({
        "harmony": "0",
        "clone": "0",
        "containe": "",
        "oz": "UhYmelwouA+V2nPWbOvLTgN2/m8jwGB+yUB5v9tysQg=",
        "oo": "Xecjt+9S1+f8Pz2VLSxgpw==",
        "kelong": "0",
        "uptimes": uptime,
        "multiUser": "0",
        "bod": "Xiaomi",
        "dv": "sagit",
        "firstLevel": "",
        "manufact": "Xiaomi",
        "name": "MI 6",
        "host": "se.infra",
        "kernel": "Linux 5.4.0-54-generic (android-build@google.com)"
    }))?;

    let payload = serde_json::to_vec(&json!({
        "androidId": d.android_id,
        "platformId": 1,
        "appKey": QIMEI_APP_KEY,
        "appVersion": "14.9.0.8",
        "beaconIdSrc": beacon,
        "brand": "Xiaomi",
        "channelId": "10003505",
        "cid": "",
        "imei": d.imei,
        "imsi": "",
        "mac": "",
        "model": "MI 6",
        "networkType": "unknown",
        "oaid": "",
        "osVersion": "Android 10,level 29",
        "qimei": "",
        "qimei36": "",
        "sdkVersion": "1.2.13.6",
        "targetSdkVersion": "33",
        "audit": "",
        "userId": "{}",
        "packageId": "com.tencent.qqmusic",
        "deviceType": "Phone",
        "sdkName": "",
        "reserved": reserved,
    }))?;

    let key_bytes = crypt_key.as_bytes();
    let wrapped = rsa_pkcs1_v15_encrypt_1024(QIMEI_MODULUS_HEX, key_bytes)?;
    let enc = cbc::Encryptor::<Aes128>::new_from_slices(key_bytes, key_bytes)
        .map_err(|_| QqError::Message("invalid AES-128 key/iv".into()))?;
    let mut buf = vec![0u8; payload.len() + 16];
    buf[..payload.len()].copy_from_slice(&payload);
    let ciphertext = enc
        .encrypt_padded_mut::<Pkcs7>(&mut buf, payload.len())
        .map_err(|_| QqError::Message("AES-128 padding error".into()))?;

    let key_b64 = BASE64.encode(wrapped);
    let params_b64 = BASE64.encode(ciphertext);
    let ts = now.timestamp().to_string();
    let ts_ms = (now.timestamp() * 1000).to_string();
    let extra = format!(r#"{{"appKey":"{QIMEI_APP_KEY}"}}"#);
    let sign = protocol_md5(&[
        &key_b64,
        &params_b64,
        &ts_ms,
        &nonce,
        "ZdJqM15EeO2zWc08",
        &extra,
    ]);

    let body = serde_json::to_vec(&json!({
        "app": 0,
        "os": 1,
        "qimeiParams": {
            "key": key_b64,
            "params": params_b64,
            "time": ts,
            "nonce": nonce,
            "sign": sign,
            "extra": extra,
        }
    }))?;

    let mut headers = HeaderMap::new();
    for (k, v) in [
        ("Method", "GetQimei"),
        ("Service", "trpc.tme_datasvr.qimeiproxy.QimeiProxy"),
        ("Appid", "qimei_qq_android"),
        ("Timestamp", &ts),
        ("Content-Type", "application/json"),
        ("User-Agent", "QQMusic"),
    ] {
        headers.insert(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    let hdr_sign = protocol_md5(&[
        "qimei_qq_androidpzAuCmaFAaFaHrdakPjLIEqKrGnSOOvH",
        &ts,
    ]);
    headers.insert(
        HeaderName::from_static("sign"),
        HeaderValue::from_str(&hdr_sign).unwrap(),
    );

    Ok((body, headers))
}

pub fn embedded_object(raw: Option<&Value>) -> Map<String, Value> {
    let Some(v) = raw else {
        return Map::new();
    };
    if let Some(m) = v.as_object() {
        return m.clone();
    }
    if let Some(s) = v.as_str() {
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(s) {
            return m;
        }
    }
    Map::new()
}

pub fn decode_qimei_response(body: &[u8]) -> (String, String) {
    let Ok(outer_val) = serde_json::from_slice::<Value>(body) else {
        return (String::new(), String::new());
    };
    let outer = embedded_object(Some(&outer_val));
    let inner = embedded_object(outer.get("data"));
    let data = embedded_object(inner.get("data"));
    (text(&data, &["q16"]), text(&data, &["q36"]))
}

pub fn parse_get_session_response(
    data: &Map<String, Value>,
) -> Result<(String, String), QqError> {
    let sess = obj(data.get("session")).ok_or_else(|| {
        QqError::Login(LoginError {
            step: "device-bootstrap".into(),
            cause: Box::new(LoginResponseError::new("data")),
        })
    })?;
    let val_to_str = |v: Option<&Value>| -> String {
        match v {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        }
    };
    let uid = val_to_str(sess.get("uid"));
    let sid = val_to_str(sess.get("sid"));
    if uid.is_empty() || sid.is_empty() {
        return Err(QqError::Message("qqmusic: missing device session".into()));
    }
    Ok((uid, sid))
}

pub fn empty_cookie_header() -> HashMap<String, String> {
    let mut h = HashMap::new();
    h.insert("Cookie".to_string(), String::new());
    h
}
