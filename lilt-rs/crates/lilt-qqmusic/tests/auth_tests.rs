use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use image::{ImageFormat, RgbaImage};
use lilt_qqmusic::auth_device::protocol_md5;
use lilt_qqmusic::auth_response::{
    decode_qq_login_response, hash33, parse_ptui, trusted_login_url, QR_CONFIRMED, QR_SCANNED,
    QR_WAITING,
};
use lilt_qqmusic::secret::{MemorySecrets, SessionSecrets};
use lilt_qqmusic::{
    ClientConfig, HttpTransport, QqError, QqMusicClient, RawHttpResponse, Session, WechatDevice,
};
use reqwest::header::HeaderMap;
use reqwest::Method;
use serde_json::{json, Value};
use tempfile::tempdir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn make_test_png() -> Vec<u8> {
    let img = RgbaImage::new(37, 37);
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).unwrap();
    buf.into_inner()
}

struct FnResponder<F>(F);
impl<F> Respond for FnResponder<F>
where
    F: Fn(&Request) -> ResponseTemplate + Send + Sync,
{
    fn respond(&self, request: &Request) -> ResponseTemplate {
        (self.0)(request)
    }
}

#[tokio::test]
async fn test_qr_refresh_after_fetch_failure() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let png = make_test_png();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_bg = Arc::clone(&calls);

    Mock::given(method("GET"))
        .and(path("/ssl/ptqrshow"))
        .respond_with(FnResponder(move |_req: &Request| {
            let n = calls_bg.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                return ResponseTemplate::new(503);
            }
            ResponseTemplate::new(200)
                .insert_header(
                    "Set-Cookie",
                    format!("qrsig=fresh-sig-{n}; Domain=ptlogin2.qq.com; Path=/"),
                )
                .set_body_bytes(png.clone())
        }))
        .mount(&server)
        .await;

    let client =
        QqMusicClient::with_config(ClientConfig::for_mock_server(&server.uri(), tmp.path().to_path_buf()));
    assert!(client.qr_key().await.is_err());

    let (k1, img1) = client.qr_key().await.unwrap();
    let (k2, img2) = client.qr_key().await.unwrap();
    assert_ne!(k1, k2);
    assert_eq!(img1, img2);
    assert_eq!(client.qr_image(&k1).unwrap(), img1);
}

#[tokio::test]
async fn test_qq_qr_login_and_cookie_deletion_order() {
    let png = make_test_png();
    for parent_deletion_first in [false, true] {
        let server = MockServer::start().await;
        let tmp = tempdir().unwrap();
        let polls = Arc::new(AtomicUsize::new(0));
        let checks = Arc::new(AtomicUsize::new(0));
        let exchanges = Arc::new(AtomicUsize::new(0));

        let png_c = png.clone();
        Mock::given(method("GET"))
            .and(path("/ssl/ptqrshow"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header(
                        "Set-Cookie",
                        "qrsig=fake-qrsig-value_01; Domain=ptlogin2.qq.com; Path=/",
                    )
                    .set_body_bytes(png_c),
            )
            .mount(&server)
            .await;

        let polls_c = Arc::clone(&polls);
        Mock::given(method("GET"))
            .and(path("/ssl/ptqrlogin"))
            .respond_with(FnResponder(move |req: &Request| {
                let cookie = req
                    .headers
                    .get("cookie")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert_eq!(cookie, "qrsig=fake-qrsig-value_01");
                let want_token = hash33("fake-qrsig-value_01", 0).to_string();
                assert!(req.url.query().unwrap_or("").contains(&format!("ptqrtoken={want_token}")));
                let p = polls_c.fetch_add(1, Ordering::SeqCst) + 1;
                match p {
                    1 => ResponseTemplate::new(200)
                        .set_body_string("ptuiCB('66','0','','0','waiting','')"),
                    2 => ResponseTemplate::new(200)
                        .set_body_string("ptuiCB('67','0','','0','scanned','')"),
                    _ => ResponseTemplate::new(200).set_body_string(
                        r"ptuiCB('0','0','https://ssl.ptlogin2.graph.qq.com/check_sig?ptsigx=fake\x26daid=383\u0026pt_3rd_aid=100497308','0','ok','nick')",
                    ),
                }
            }))
            .mount(&server)
            .await;

        let checks_c = Arc::clone(&checks);
        Mock::given(method("GET"))
            .and(path("/check_sig"))
            .respond_with(FnResponder(move |req: &Request| {
                checks_c.fetch_add(1, Ordering::SeqCst);
                let pairs: std::collections::HashMap<String, String> = req
                    .url
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                assert_eq!(pairs.get("ptsigx").map(String::as_str), Some("fake"));
                assert_eq!(pairs.get("daid").map(String::as_str), Some("383"));
                assert_eq!(pairs.get("pt_3rd_aid").map(String::as_str), Some("100497308"));
                let mut resp = ResponseTemplate::new(302)
                    .insert_header("Location", "https://graph.qq.com/oauth2.0/login_jump");
                for (name, val) in [
                    ("p_uin", "o0010001"),
                    ("p_skey", "fake-pskey"),
                    ("pt_oauth_token", "fake-oauth"),
                ] {
                    let keep = format!("{name}={val}; Domain=graph.qq.com; Path=/");
                    let del = format!(
                        "{name}=; Domain=qq.com; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT"
                    );
                    if parent_deletion_first {
                        resp = resp
                            .append_header("Set-Cookie", del)
                            .append_header("Set-Cookie", keep);
                    } else {
                        resp = resp
                            .append_header("Set-Cookie", keep)
                            .append_header("Set-Cookie", del);
                    }
                }
                resp
            }))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/oauth2.0/login_jump"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/oauth2.0/authorize"))
            .respond_with(FnResponder(|req: &Request| {
                let form: std::collections::HashMap<String, String> =
                    url::form_urlencoded::parse(&req.body)
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                assert_eq!(
                    form.get("g_tk").map(String::as_str),
                    Some(hash33("fake-pskey", 5381).to_string().as_str())
                );
                let state = form.get("state").cloned().unwrap_or_default();
                assert_eq!(state.len(), 32);
                let cookie = req
                    .headers
                    .get("cookie")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert!(cookie.contains("p_uin=o0010001"));
                assert!(cookie.contains("p_skey=fake-pskey"));
                assert!(cookie.contains("pt_oauth_token=fake-oauth"));
                ResponseTemplate::new(302).insert_header(
                    "Location",
                    format!(
                        "https://y.qq.com/portal/wx_redirect.html?code=ABCDEF0123456789ABCDEF0123456789&state={state}"
                    ),
                )
            }))
            .mount(&server)
            .await;

        let exchanges_c = Arc::clone(&exchanges);
        Mock::given(method("POST"))
            .and(path("/cgi-bin/musicu.fcg"))
            .respond_with(FnResponder(move |req: &Request| {
                exchanges_c.fetch_add(1, Ordering::SeqCst);
                assert!(req.headers.get("cookie").is_none());
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                assert_eq!(body["req"]["module"], "QQConnectLogin.LoginServer");
                assert_eq!(body["req"]["method"], "QQLogin");
                assert_eq!(body["req"]["param"]["code"], "ABCDEF0123456789ABCDEF0123456789");
                ResponseTemplate::new(200).set_body_string(
                    r#"{"code":0,"req":{"code":0,"data":{"musicid":10001,"str_musicid":"10001","musickey":"fake-musickey","loginType":2,"openid":"fake-openid","unionid":"fake-unionid","encryptUin":"fake-encrypt-uin","refresh_key":"","refresh_token":"fake-refresh-token","nick":"","logo":""}}}"#,
                )
            }))
            .mount(&server)
            .await;

        let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
            &server.uri(),
            tmp.path().to_path_buf(),
        ));
        let (key, img_bytes) = client.qr_key().await.unwrap();
        assert_eq!(img_bytes, png);

        for want in [QR_WAITING, QR_SCANNED, QR_CONFIRMED] {
            let res = client.qr_check(&key).await.unwrap();
            assert_eq!(res.code, want);
        }
        assert_eq!(checks.load(Ordering::SeqCst), 1);
        assert_eq!(exchanges.load(Ordering::SeqCst), 1);
        let s = client.session_snapshot();
        assert_eq!(s.music_id, "10001");
        assert_eq!(s.music_key, "fake-musickey");
        assert_eq!(s.login_type, 2);
        assert_eq!(s.refresh_token, "fake-refresh-token");
        assert!(s.can_refresh());
    }
}

#[tokio::test]
async fn test_qq_login_rejects_wrong_state_and_invalid_protocol() {
    for body in [
        "alert(1)",
        "ptuiCB('66')",
        "ptuiCB('66','0','','0','waiting','');alert(1)",
        "ptuiCB('66','0','','0','waiting','',)",
    ] {
        assert!(parse_ptui(body).is_err());
    }
    let args = parse_ptui(r"ptuiCB('67','0','','0','it\'s scanned','\u4f60\x21');").unwrap();
    assert_eq!(args[4], "it's scanned");
    assert_eq!(args[5], "你!");

    for raw in [
        "https://evil.test/check_sig",
        "http://ssl.ptlogin2.graph.qq.com/check_sig",
        "https://ssl.ptlogin2.graph.qq.com:443/check_sig",
    ] {
        assert!(trusted_login_url(raw, "ssl.ptlogin2.graph.qq.com", "/check_sig").is_err());
    }

    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    Mock::given(method("GET"))
        .and(path("/check_sig"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", "https://graph.qq.com/oauth2.0/login_jump")
                .append_header("Set-Cookie", "p_uin=fake; Domain=graph.qq.com")
                .append_header("Set-Cookie", "p_skey=fake; Domain=graph.qq.com")
                .append_header("Set-Cookie", "pt_oauth_token=fake; Domain=graph.qq.com"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/oauth2.0/login_jump"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth2.0/authorize"))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "Location",
            "https://y.qq.com/portal/wx_redirect.html?code=ABCDEF0123456789ABCDEF0123456789&state=wrong",
        ))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    assert!(
        client
            .exchange_ptlogin("https://ssl.ptlogin2.graph.qq.com/check_sig")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn test_qq_login_metadata_rejection_and_incomplete_response() {
    for (meta, created, expires) in [
        (r#""musickeyCreateTime":0,"keyExpiresIn":259200"#, 0, 259200),
        (r#""musickeyCreateTime":"0","keyExpiresIn":"259200""#, 0, 259200),
        (r#""musickeyCreateTime":"1760000000","keyExpiresIn":0"#, 1760000000, 0),
    ] {
        let body = format!(
            r#"{{"code":0,"req":{{"code":0,"data":{{"musicid":"10001","musickey":"private-key","loginType":2,{meta},"nick":null,"access_token":"fake-access-token","expired_at":"1760000300"}}}}}}"#
        );
        let s = decode_qq_login_response(body.as_bytes()).unwrap();
        assert_eq!(s.music_id, "10001");
        assert_eq!(s.created_at, created);
        assert_eq!(s.expires_in, expires);
        assert_eq!(s.access_token, "fake-access-token");
        assert_eq!(s.expired_at, 1760000300);
    }

    let err = decode_qq_login_response(
        br#"{"code":0,"req":{"code":1000,"data":{"musicid":0,"musickey":""}}}"#,
    )
    .unwrap_err();
    assert!(err.to_string().contains("0/1000"));

    for bad in [
        r#"{"req":{"code":0,"data":{}}}"#,
        r#"{"code":0,"req":{"code":0}}"#,
        r#"{"code":0,"req":{"code":0,"data":{"musickey":"private-key"}}}"#,
        r#"{"code":0,"req":{"code":0,"data":{"musicid":10001}}}"#,
        r#"{"code":0,"req":{"code":0,"data":{"musicid":10001,"musickey":"private-key","loginType":6}}}"#,
    ] {
        let err = decode_qq_login_response(bad.as_bytes()).unwrap_err();
        assert!(!err.to_string().contains("private-key"));
    }
}

#[derive(Clone)]
struct ReconnectTestTransport {
    calls: Arc<AtomicUsize>,
    fail_always: bool,
}

#[async_trait]
impl HttpTransport for ReconnectTestTransport {
    async fn send(
        &self,
        _method: Method,
        _url: &str,
        _headers: HeaderMap,
        _body: Option<Vec<u8>>,
        _follow_redirects: bool,
        _timeout: Option<Duration>,
    ) -> Result<RawHttpResponse, QqError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_always || n == 1 {
            return Err(QqError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "eof",
            )));
        }
        Ok(RawHttpResponse {
            status: 302,
            headers: HeaderMap::new(),
            body: Vec::new(),
        })
    }
}

#[tokio::test]
async fn test_auth_reconnects_before_request_and_no_post_replay() {
    let tmp = tempdir().unwrap();

    // GET reconnects once on preconnect EOF
    let calls = Arc::new(AtomicUsize::new(0));
    let mut cfg = ClientConfig::for_mock_server("http://127.0.0.1:1", tmp.path().to_path_buf());
    cfg.transport = Arc::new(ReconnectTestTransport {
        calls: Arc::clone(&calls),
        fail_always: false,
    });
    let client = QqMusicClient::with_config(cfg);
    let res = client
        .auth_send(
            Method::GET,
            "https://ssl.ptlogin2.graph.qq.com/check_sig?ptsigx=fake",
            None,
            HeaderMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(res.status, 302);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // POST never replays
    let post_calls = Arc::new(AtomicUsize::new(0));
    let mut cfg_post = ClientConfig::for_mock_server("http://127.0.0.1:1", tmp.path().to_path_buf());
    cfg_post.transport = Arc::new(ReconnectTestTransport {
        calls: Arc::clone(&post_calls),
        fail_always: true,
    });
    let client_post = QqMusicClient::with_config(cfg_post);
    assert!(
        client_post
            .auth_send(
                Method::POST,
                "https://graph.qq.com/oauth2.0/authorize",
                None,
                HeaderMap::new(),
            )
            .await
            .is_err()
    );
    assert_eq!(post_calls.load(Ordering::SeqCst), 1);

    // Repeated GET EOF stops after 2 attempts
    let rep_calls = Arc::new(AtomicUsize::new(0));
    let mut cfg_rep = ClientConfig::for_mock_server("http://127.0.0.1:1", tmp.path().to_path_buf());
    cfg_rep.transport = Arc::new(ReconnectTestTransport {
        calls: Arc::clone(&rep_calls),
        fail_always: true,
    });
    let client_rep = QqMusicClient::with_config(cfg_rep);
    assert!(
        client_rep
            .auth_send(
                Method::GET,
                "https://graph.qq.com/oauth2.0/login_jump",
                None,
                HeaderMap::new(),
            )
            .await
            .is_err()
    );
    assert_eq!(rep_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_account_discards_rejected_and_save_restore_profile() {
    for code in [1000i64, 104400, 104401] {
        let server = MockServer::start().await;
        let tmp = tempdir().unwrap();
        Mock::given(method("POST"))
            .and(path("/cgi-bin/musicu.fcg"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "code": 0,
                "req_0": {"code": code, "data": {}}
            })))
            .mount(&server)
            .await;

        let store = Arc::new(MemorySecrets::new());
        store.set("qqmusic-session", b"persisted").unwrap();
        let mut cfg = ClientConfig::for_mock_server(&server.uri(), tmp.path().to_path_buf());
        cfg.secrets = Arc::clone(&store) as Arc<dyn SessionSecrets>;
        let client = QqMusicClient::with_config(cfg);
        client.set_session(Session {
            music_id: "10001".into(),
            music_key: "rejected".into(),
            login_type: 2,
            ..Default::default()
        });
        let err = client.account().await.unwrap_err();
        assert!(err.session_needs_login());
        assert_eq!(client.session_snapshot().music_key, "");
        assert!(store.get("qqmusic-session").is_err());
    }

    // QQ web login saves and restores account profile
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "code": 0,
            "req_0": {
                "code": 0,
                "data": {"info": {"nick": "Account Listener", "headurl": "https://example.test/account-avatar"}}
            }
        })))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    let s = decode_qq_login_response(
        br#"{"code":0,"req":{"code":0,"data":{"musicid":10001,"str_musicid":"10001","musickey":"fake-musickey","loginType":2,"openid":"fake-openid","unionid":"fake-unionid","encryptUin":"fake-encrypt-uin","refresh_key":"","refresh_token":"fake-refresh-token","nick":"","logo":""}}}"#,
    )
    .unwrap();
    client.set_session(s.clone());
    let p1 = client.account().await.unwrap().unwrap();
    assert_eq!(p1.nickname, "Account Listener");
    assert_eq!(p1.avatar_url, "https://example.test/account-avatar");
    client.save_session().await.unwrap();
    client.set_session(Session::default());
    assert!(client.restore_session().await.unwrap());
    let p2 = client.account().await.unwrap().unwrap();
    assert_eq!(p2, p1);
}

#[tokio::test]
async fn test_wechat_qr_login_and_expired_refresh() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let png = make_test_png();
    let polls = Arc::new(AtomicUsize::new(0));

    Mock::given(method("POST"))
        .and(path("/tme/trpc/proxy"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let p = body["qimeiParams"].as_object().unwrap();
            let key = p["key"].as_str().unwrap();
            let params = p["params"].as_str().unwrap();
            let time_s = p["time"].as_str().unwrap();
            let nonce = p["nonce"].as_str().unwrap();
            let extra = p["extra"].as_str().unwrap();
            let sign = p["sign"].as_str().unwrap();
            let expected = protocol_md5(&[
                key,
                params,
                &format!("{time_s}000"),
                nonce,
                "ZdJqM15EeO2zWc08",
                extra,
            ]);
            assert_eq!(sign, expected);
            ResponseTemplate::new(200)
                .set_body_string(r#"{"code":0,"data":"{\"code\":0,\"data\":{\"q16\":\"device-q16\",\"q36\":\"device-q36\"}}"}"#)
        }))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/connect/qrconnect"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Set-Cookie", "wx_session=web-cookie; Domain=weixin.qq.com; Path=/")
                .set_body_string(r#"<img src="/connect/qrcode/uuid-fixture">"#),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/connect/qrcode/uuid-fixture"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png))
        .mount(&server)
        .await;

    let polls_c = Arc::clone(&polls);
    Mock::given(method("GET"))
        .and(path("/connect/l/qrconnect"))
        .respond_with(FnResponder(move |req: &Request| {
            let cookie = req
                .headers
                .get("cookie")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(cookie.contains("wx_session=web-cookie"));
            let idx = polls_c.fetch_add(1, Ordering::SeqCst);
            if idx >= 2 {
                assert!(req.url.query().unwrap_or("").contains("last=404"));
            }
            let status = ["408", "404", "408", "405"][idx];
            ResponseTemplate::new(200)
                .set_body_string(format!("window.wx_errcode={status};window.wx_code='private-code';"))
        }))
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            if body["req_0"]["method"] == "GetSession" {
                return ResponseTemplate::new(200).set_body_json(json!({
                    "code": 0,
                    "req_0": {"code": 0, "data": {"session": {"uid": 123, "sid": "session-sid"}}}
                }));
            }
            if body["req"]["method"] == "Login" {
                assert_eq!(body["comm"]["QIMEI"], "device-q16");
                assert_eq!(body["comm"]["uid"], "123");
                assert_eq!(body["comm"]["sid"], "session-sid");
                return ResponseTemplate::new(200).set_body_json(json!({
                    "code": 0,
                    "req": {
                        "code": 0,
                        "data": {
                            "musicid": 0,
                            "str_musicid": "1152921504606846976",
                            "musickey": "wechat-key",
                            "openid": "open",
                            "refresh_key": "",
                            "refresh_token": "token",
                            "loginType": 1,
                            "nick": "Listener"
                        }
                    }
                }));
            }
            ResponseTemplate::new(200).set_body_json(json!({
                "code": 0,
                "req_0": {"code": 0, "data": {"info": {"nick": "renewed"}}}
            }))
        }))
        .mount(&server)
        .await;

    let client = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    ));
    let (key, _) = client.wechat_qr_key().await.unwrap();
    for want in [QR_WAITING, QR_SCANNED, QR_SCANNED, QR_CONFIRMED] {
        let res = client.qr_check(&key).await.unwrap();
        assert_eq!(res.code, want);
    }
    let s = client.session_snapshot();
    assert!(s.valid());
    assert_eq!(s.music_id, "1152921504606846976");
    assert_eq!(s.login_type, 1);

    // Expired WeChat session restores and refreshes
    let expired = Session {
        music_id: "10001".into(),
        music_key: "expired-key".into(),
        login_type: 1,
        created_at: 1,
        expires_in: 1,
        open_id: "open".into(),
        refresh_token: "token".into(),
        device: Some(WechatDevice {
            qimei: "device-q16".into(),
            qimei36: "device-q36".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(|req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            if body["req"]["method"] == "Login" {
                assert_eq!(body["req"]["param"]["loginMode"], 2);
                return ResponseTemplate::new(200).set_body_json(json!({
                    "code": 0,
                    "req": {
                        "code": 0,
                        "data": {
                            "str_musicid": "10001",
                            "musickey": "renewed-key",
                            "refresh_token": "rotated-token"
                        }
                    }
                }));
            }
            ResponseTemplate::new(200).set_body_json(json!({
                "code": 0,
                "req_0": {"code": 0, "data": {"info": {"nick": "renewed"}}}
            }))
        }))
        .mount(&server2)
        .await;

    let client2 = QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server2.uri(),
        tmp.path().to_path_buf(),
    ));
    client2.set_session(expired);
    client2.save_session().await.unwrap();
    client2.set_session(Session::default());
    assert!(client2.restore_session().await.unwrap());
    let profile = client2.account().await.unwrap().unwrap();
    assert_eq!(profile.nickname, "renewed");
    assert_eq!(client2.session_snapshot().music_key, "renewed-key");
    assert_eq!(client2.session_snapshot().refresh_token, "rotated-token");
}

#[tokio::test]
async fn test_concurrent_refresh_and_short_circuit_song_url() {
    let server = MockServer::start().await;
    let tmp = tempdir().unwrap();
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&refresh_calls);

    Mock::given(method("POST"))
        .and(path("/cgi-bin/musicu.fcg"))
        .respond_with(FnResponder(move |req: &Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            if body["req"]["method"] == "Login" {
                rc.fetch_add(1, Ordering::SeqCst);
                return ResponseTemplate::new(200).set_body_json(json!({
                    "code": 0,
                    "req": {"code": 1000}
                }));
            }
            ResponseTemplate::new(200).set_body_json(json!({
                "code": 0,
                "req_0": {"code": 0, "data": {}}
            }))
        }))
        .mount(&server)
        .await;

    let client = Arc::new(QqMusicClient::with_config(ClientConfig::for_mock_server(
        &server.uri(),
        tmp.path().to_path_buf(),
    )));
    client.set_session(Session {
        music_id: "10001".into(),
        music_key: "expired-key".into(),
        login_type: 2,
        created_at: 1,
        expires_in: 1,
        refresh_token: "token".into(),
        device: Some(WechatDevice {
            qimei: "q16".into(),
            qimei36: "q36".into(),
            ..Default::default()
        }),
        ..Default::default()
    });
    client.registry.remember_tracks(&[lilt_core::Track {
        id: 1,
        mid: "song1".into(),
        ..Default::default()
    }]);

    // First song_url fails refresh once
    assert!(client.song_url(1, "standard").await.is_err());
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);

    // Second song_url short-circuits without hitting refresh endpoint again
    let err = client.song_url(1, "standard").await.unwrap_err();
    assert!(matches!(err, QqError::LoginRequired(_)));
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);

    // Account() forces retry
    let _ = client.account().await;
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 2);
}
