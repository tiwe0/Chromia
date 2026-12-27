use super::*;

#[test]
fn parse_http_no_auth() {
    let p = ProxyConfig::parse("http://proxy.example.com:8080").unwrap();
    assert_eq!(
        p,
        ProxyConfig::Http {
            host: "proxy.example.com".into(),
            port: 8080,
            auth: ProxyAuth::None,
            tls: false,
        }
    );
}

#[test]
fn parse_socks5_with_auth() {
    let p = ProxyConfig::parse("socks5://alice:s3cret@residential.example.com:1080").unwrap();
    assert_eq!(
        p,
        ProxyConfig::Socks5 {
            host: "residential.example.com".into(),
            port: 1080,
            auth: ProxyAuth::UserPass("alice".into(), "s3cret".into()),
        }
    );
}

#[test]
fn parse_https_proxy() {
    let p = ProxyConfig::parse("https://proxy.example.com:443").unwrap();
    match p {
        ProxyConfig::Http { tls, .. } => assert!(tls),
        _ => panic!("expected Http with tls=true"),
    }
}

#[test]
fn parse_rejects_unknown_scheme() {
    assert!(ProxyConfig::parse("ftp://proxy:21").is_err());
}

#[test]
fn parse_uses_scheme_default_port() {
    // http://...without :port → 80 (scheme default).
    let p = ProxyConfig::parse("http://proxy.example.com").unwrap();
    match p {
        ProxyConfig::Http { port, .. } => assert_eq!(port, 80),
        _ => panic!("expected Http"),
    }
    // socks5 default is 1080.
    let p = ProxyConfig::parse("socks5://proxy.example.com").unwrap();
    match p {
        ProxyConfig::Socks5 { port, .. } => assert_eq!(port, 1080),
        _ => panic!("expected Socks5"),
    }
}

#[test]
fn parse_percent_decoded_password() {
    // Password with a colon needs percent-encoding in the URL.
    let p = ProxyConfig::parse("http://u:a%3Ab@proxy:8080").unwrap();
    let auth = match &p {
        ProxyConfig::Http { auth, .. } => auth.clone(),
        _ => panic!(),
    };
    assert_eq!(auth, ProxyAuth::UserPass("u".into(), "a:b".into()));
}

#[test]
fn resolve_env_overrides_profile() {
    // Save and restore env to avoid affecting other tests.
    let saved = std::env::var("BROWSER_OXIDE_PROXY").ok();
    std::env::set_var("BROWSER_OXIDE_PROXY", "socks5://env.example:1080");
    let r = ProxyConfig::resolve(Some("http://profile.example:8080")).unwrap();
    match r {
        Some(ProxyConfig::Socks5 { host, .. }) => assert_eq!(host, "env.example"),
        other => panic!("expected env override Socks5, got {other:?}"),
    }
    match saved {
        Some(v) => std::env::set_var("BROWSER_OXIDE_PROXY", v),
        None => std::env::remove_var("BROWSER_OXIDE_PROXY"),
    }
}

/// Integration test: spin up a fake SOCKS5 proxy server in-process,
/// drive a connect through it, and verify the bytes that arrive at
/// the proxy match RFC 1928. Catches handshake drift end-to-end
/// without depending on a live external proxy.
#[tokio::test]
async fn socks5_handshake_roundtrip() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();

    // Fake SOCKS5 proxy: greet, accept NO_AUTH, send CONNECT reply
    // success (BND.ADDR=0.0.0.0:0). Then close.
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        // Greet: VER=5, NMETHODS=1, METHOD=NO_AUTH(0)
        let mut greet = [0u8; 3];
        sock.read_exact(&mut greet).await.unwrap();
        assert_eq!(greet, [0x05, 0x01, 0x00]);
        // Reply: VER=5, METHOD=NO_AUTH(0)
        sock.write_all(&[0x05, 0x00]).await.unwrap();
        // CONNECT: VER=5, CMD=1, RSV=0, ATYP=3, LEN, host bytes, port (BE)
        let mut head = [0u8; 5];
        sock.read_exact(&mut head).await.unwrap();
        assert_eq!(head[0], 0x05);
        assert_eq!(head[1], 0x01); // CONNECT
        assert_eq!(head[3], 0x03); // DOMAINNAME
        let host_len = head[4] as usize;
        let mut host_buf = vec![0u8; host_len + 2];
        sock.read_exact(&mut host_buf).await.unwrap();
        let host_str = std::str::from_utf8(&host_buf[..host_len])
            .unwrap()
            .to_string();
        assert_eq!(host_str, "target.example.com");
        // Reply: VER=5, REP=0 (SUCCESS), RSV=0, ATYP=1, BND.ADDR=0.0.0.0, BND.PORT=0
        sock.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
    });

    let proxy = ProxyConfig::Socks5 {
        host: "127.0.0.1".into(),
        port: proxy_port,
        auth: ProxyAuth::None,
    };
    let _stream = connect(
        "target.example.com",
        443,
        std::time::Duration::from_secs(2),
        None,
        &proxy,
    )
    .await
    .expect("SOCKS5 round-trip should succeed");
    server.await.unwrap();
}

#[test]
fn resolve_profile_when_no_env() {
    let saved = std::env::var("BROWSER_OXIDE_PROXY").ok();
    std::env::remove_var("BROWSER_OXIDE_PROXY");
    let r = ProxyConfig::resolve(Some("http://profile.example:8080")).unwrap();
    assert!(matches!(r, Some(ProxyConfig::Http { .. })));
    let r = ProxyConfig::resolve(None).unwrap();
    assert!(r.is_none());
    let r = ProxyConfig::resolve(Some("")).unwrap();
    assert!(r.is_none());
    if let Some(v) = saved {
        std::env::set_var("BROWSER_OXIDE_PROXY", v);
    }
}

#[test]
fn resolve_isolated_ignores_env_and_prefers_instance_override() {
    let saved = std::env::var("BROWSER_OXIDE_PROXY").ok();
    std::env::set_var("BROWSER_OXIDE_PROXY", "http://env-bleed.example:9999");

    // Instance override wins over profile proxy and ignores env var.
    let r = ProxyConfig::resolve_isolated(
        Some("socks5h://u:p@inst.example:1080"),
        Some("http://profile.example:8080"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(r.host(), "inst.example");
    assert_eq!(r.port(), 1080);
    assert_eq!(r.redacted_url(), "socks5://***@inst.example:1080");

    // Profile proxy used when instance override is None (still ignores env var).
    let r = ProxyConfig::resolve_isolated(None, Some("http://profile.example:8080"))
        .unwrap()
        .unwrap();
    assert_eq!(r.host(), "profile.example");
    assert_eq!(r.redacted_url(), "http://profile.example:8080");

    // Direct when both are None (still ignores env var!).
    let r = ProxyConfig::resolve_isolated(None, None).unwrap();
    assert!(r.is_none());

    // Malformed proxy returns Err (never silently falls back to direct).
    assert!(ProxyConfig::resolve_isolated(Some("ftp://bad:21"), None).is_err());

    match saved {
        Some(v) => std::env::set_var("BROWSER_OXIDE_PROXY", v),
        None => std::env::remove_var("BROWSER_OXIDE_PROXY"),
    }
}

#[test]
fn parse_rejects_crlf_in_credentials() {
    assert!(ProxyConfig::parse("http://user%0d%0aInjected:pass@proxy:8080").is_err());
}

#[tokio::test]
async fn socks5_userpass_auth_roundtrip_and_ipv4_literal() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut greet = [0u8; 3];
        sock.read_exact(&mut greet).await.unwrap();
        assert_eq!(greet, [0x05, 0x01, 0x02]);
        sock.write_all(&[0x05, 0x02]).await.unwrap();

        // RFC 1929 auth
        let mut auth_head = [0u8; 2];
        sock.read_exact(&mut auth_head).await.unwrap();
        assert_eq!(auth_head[0], 0x01);
        let mut user = vec![0u8; auth_head[1] as usize];
        sock.read_exact(&mut user).await.unwrap();
        let mut plen = [0u8; 1];
        sock.read_exact(&mut plen).await.unwrap();
        let mut pass = vec![0u8; plen[0] as usize];
        sock.read_exact(&mut pass).await.unwrap();
        assert_eq!(user, b"alice");
        assert_eq!(pass, b"secret");
        sock.write_all(&[0x01, 0x00]).await.unwrap();

        // CONNECT to IPv4 127.0.0.1:8080 => ATYP=0x01
        let mut req = [0u8; 10];
        sock.read_exact(&mut req).await.unwrap();
        assert_eq!(req[0..4], [0x05, 0x01, 0x00, 0x01]);
        assert_eq!(req[4..8], [127, 0, 0, 1]);
        assert_eq!(u16::from_be_bytes([req[8], req[9]]), 8080);
        sock.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
    });

    let proxy =
        ProxyConfig::parse(&format!("socks5h://alice:secret@127.0.0.1:{proxy_port}")).unwrap();
    let _stream = connect(
        "127.0.0.1",
        8080,
        std::time::Duration::from_secs(2),
        None,
        &proxy,
    )
    .await
    .expect("SOCKS5 user/pass round-trip should succeed");
    server.await.unwrap();
}

#[tokio::test]
async fn http_connect_does_not_swallow_coalesced_origin_bytes() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 512];
        let _ = sock.read(&mut buf).await.unwrap();
        // Send CONNECT 200 AND first payload bytes in a single write!
        sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nIMMEDIATE_PAYLOAD")
            .await
            .unwrap();
    });

    let proxy = ProxyConfig::parse(&format!("http://127.0.0.1:{proxy_port}")).unwrap();
    let mut stream = connect(
        "127.0.0.1",
        80,
        std::time::Duration::from_secs(2),
        None,
        &proxy,
    )
    .await
    .unwrap();

    let mut payload = [0u8; 17];
    stream.read_exact(&mut payload).await.unwrap();
    assert_eq!(&payload, b"IMMEDIATE_PAYLOAD");
    server.await.unwrap();
}

#[test]
fn parse_error_redacts_embedded_credentials() {
    let cases = [
        "ftp://alice:SuperSecretPass@proxy.example:21",
        "http://alice:SuperSecretPass@bad host:8080",
        "http://alice:SuperSecretPass@proxy.example:99999",
        "http://:SuperSecretPass@proxy.example:badport",
        "http://user%0d%0aInjected:SuperSecretPass@proxy.example:8080",
    ];
    for raw in cases {
        let err = ProxyConfig::parse(raw)
            .expect_err(&format!("expected error for {raw}"))
            .to_string();
        assert!(
            !err.contains("SuperSecretPass"),
            "error leaked password for {raw}: {err}"
        );
        assert!(
            !err.contains("alice"),
            "error leaked username for {raw}: {err}"
        );
    }
    assert_eq!(
        redact_raw_proxy_url("ftp://alice:p@ss@proxy.example:21/x"),
        "ftp://***@proxy.example:21/x"
    );
}

#[test]
fn parse_supports_password_only_token_auth() {
    let p = ProxyConfig::parse("http://:api_token_123@proxy.example.com:8080").unwrap();
    assert_eq!(
        p,
        ProxyConfig::Http {
            host: "proxy.example.com".into(),
            port: 8080,
            auth: ProxyAuth::UserPass(String::new(), "api_token_123".into()),
            tls: false,
        }
    );
    assert_eq!(p.redacted_url(), "http://***@proxy.example.com:8080");

    let err = ProxyConfig::parse("http://:bad%0d%0atoken@proxy.example.com:8080")
        .expect_err("CRLF in password-only auth must fail")
        .to_string();
    assert!(!err.contains("token"));
}

#[tokio::test]
async fn connect_enforces_timeout_during_silent_handshake() {
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    // Accept the TCP connection and hold it open silently without replying.
    let _silent_proxy = tokio::spawn(async move {
        let (_sock, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(10)).await;
    });

    let proxy = ProxyConfig::parse(&format!("http://127.0.0.1:{proxy_port}")).unwrap();
    let start = std::time::Instant::now();
    let err = connect(
        "target.example.com",
        443,
        Duration::from_millis(120),
        None,
        &proxy,
    )
    .await
    .expect_err("silent proxy handshake must time out");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "handshake timeout took too long: {:?}",
        start.elapsed()
    );
    assert!(
        err.to_string().contains("timed out"),
        "expected timeout error, got: {err}"
    );
}
