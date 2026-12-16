use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use lilt_network::{
    build_client_with_resolver, proxy_for, EnvProxyConfig, ProxyResolver, SystemProxyConfig,
};
use reqwest::redirect::Policy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

#[test]
fn test_proxy_selection() {
    struct Case {
        name: &'static str,
        target: &'static str,
        server: &'static str,
        bypass: &'static str,
        env_https: &'static str,
        no_proxy: &'static str,
        want: &'static str,
    }
    let cases = [
        Case {
            name: "shared",
            target: "https://xui.ptlogin2.qq.com/ssl/ptqrshow",
            server: "proxy.test:8080",
            bypass: "",
            env_https: "",
            no_proxy: "",
            want: "http://proxy.test:8080/",
        },
        Case {
            name: "https-map",
            target: "https://graph.qq.com/",
            server: "http=plain.test:80;https=secure.test:81",
            bypass: "",
            env_https: "",
            no_proxy: "",
            want: "http://secure.test:81/",
        },
        Case {
            name: "unmapped-direct",
            target: "https://graph.qq.com/",
            server: "http=plain.test:80",
            bypass: "",
            env_https: "",
            no_proxy: "",
            want: "",
        },
        Case {
            name: "environment-first",
            target: "https://graph.qq.com/",
            server: "system.test:80",
            bypass: "*.qq.com",
            env_https: "http://env.test:81",
            no_proxy: "",
            want: "http://env.test:81/",
        },
        Case {
            name: "environment-bypass",
            target: "https://graph.qq.com/",
            server: "system.test:80",
            bypass: "",
            env_https: "http://env.test:81",
            no_proxy: ".qq.com",
            want: "",
        },
        Case {
            name: "system-bypass",
            target: "https://graph.qq.com/",
            server: "system.test:80",
            bypass: "*.qq.com",
            env_https: "",
            no_proxy: "",
            want: "",
        },
        Case {
            name: "local-name",
            target: "http://intranet/",
            server: "system.test:80",
            bypass: "<local>",
            env_https: "",
            no_proxy: "",
            want: "",
        },
        Case {
            name: "private-wildcard",
            target: "http://192.168.1.2/",
            server: "system.test:80",
            bypass: "192.168.*",
            env_https: "",
            no_proxy: "",
            want: "",
        },
        Case {
            name: "system-with-no-proxy",
            target: "https://graph.qq.com/",
            server: "system.test:80",
            bypass: "",
            env_https: "",
            no_proxy: "graph.qq.com",
            want: "",
        },
        Case {
            name: "explicit-https-proxy-scheme-preserved",
            target: "https://graph.qq.com/",
            server: "https=https://secure.test:8443",
            bypass: "",
            env_https: "",
            no_proxy: "",
            want: "https://secure.test:8443/",
        },
    ];

    for tc in cases {
        let u = Url::parse(tc.target).unwrap();
        let env = EnvProxyConfig {
            https_proxy: tc.env_https.to_string(),
            no_proxy: tc.no_proxy.to_string(),
            ..Default::default()
        };
        let got = proxy_for(&u, tc.server, tc.bypass, &env)
            .unwrap()
            .map(|p| p.to_string())
            .unwrap_or_default();
        assert_eq!(got, tc.want, "case {}", tc.name);
    }
}

#[tokio::test]
async fn test_request_uses_system_proxy() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_bg = Arc::clone(&requests);

    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let n = socket.read(&mut buf).await.unwrap();
        let raw = String::from_utf8_lossy(&buf[..n]);
        assert!(
            raw.contains("qq.invalid"),
            "unexpected proxy target request: {raw}"
        );
        requests_bg.fetch_add(1, Ordering::SeqCst);
        let body = "proxy reached";
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    });

    let proxy_url = format!("http://{addr}");
    let resolver = Arc::new(ProxyResolver::with_readers(
        move || SystemProxyConfig {
            server: proxy_url.clone(),
            bypass: String::new(),
        },
        EnvProxyConfig::default,
        true,
    ));

    let client =
        build_client_with_resolver(Duration::from_secs(5), Policy::none(), resolver).unwrap();
    let resp = client.get("http://qq.invalid/qr").send().await.unwrap();
    let body = resp.text().await.unwrap();
    handle.await.unwrap();

    assert_eq!(body, "proxy reached");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[test]
fn test_proxy_cache_keeps_env_and_system_separate() {
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_clone = Arc::clone(&reads);
    let resolver = ProxyResolver::with_readers(
        move || {
            reads_clone.fetch_add(1, Ordering::SeqCst);
            SystemProxyConfig {
                server: "sys-http.test:8080".to_string(),
                bypass: "*.local".to_string(),
            }
        },
        || EnvProxyConfig {
            https_proxy: "http://env-https.test:8443".to_string(),
            ..Default::default()
        },
        true,
    );

    let http_url = Url::parse("http://qq.invalid/a").unwrap();
    let https_url = Url::parse("https://qq.invalid/b").unwrap();

    let got_http = resolver.resolve_url(&http_url).unwrap().unwrap();
    assert_eq!(got_http.as_str(), "http://sys-http.test:8080/");

    let got_https = resolver.resolve_url(&https_url).unwrap().unwrap();
    assert_eq!(got_https.as_str(), "http://env-https.test:8443/");

    let got_http_2 = resolver.resolve_url(&http_url).unwrap().unwrap();
    assert_eq!(got_http_2.as_str(), "http://sys-http.test:8080/");
    // TTL cache should have served the second HTTP request without re-reading system proxy
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[cfg(target_os = "windows")]
#[test]
fn test_windows_system_proxy_reader_smoke() {
    let _ = lilt_network::windows_proxy::read_system_proxy();
}
