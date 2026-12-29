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
    let r = ProxyConfig::resolve_with_lookup(Some("http://profile.example:8080"), |k| {
        (k == "CHROMIA_PROXY").then(|| "socks5://env.example:1080".to_string())
    })
    .unwrap();
    match r {
        Some(ProxyConfig::Socks5 { host, .. }) => assert_eq!(host, "env.example"),
        other => panic!("expected env override Socks5, got {other:?}"),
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
    let no_env = |_: &str| None;
    let r = ProxyConfig::resolve_with_lookup(Some("http://profile.example:8080"), no_env).unwrap();
    assert!(matches!(r, Some(ProxyConfig::Http { .. })));
    let r = ProxyConfig::resolve_with_lookup(None, no_env).unwrap();
    assert!(r.is_none());
    let r = ProxyConfig::resolve_with_lookup(Some(""), no_env).unwrap();
    assert!(r.is_none());
}

#[test]
fn resolve_isolated_ignores_env_and_prefers_instance_override() {
    // Instance override wins over profile proxy.
    let r = ProxyConfig::resolve_isolated(
        Some("socks5h://u:p@inst.example:1080"),
        Some("http://profile.example:8080"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(r.host(), "inst.example");
    assert_eq!(r.port(), 1080);
    assert_eq!(r.redacted_url(), "socks5://***@inst.example:1080");

    // Profile proxy used when instance override is None.
    let r = ProxyConfig::resolve_isolated(None, Some("http://profile.example:8080"))
        .unwrap()
        .unwrap();
    assert_eq!(r.host(), "profile.example");
    assert_eq!(r.redacted_url(), "http://profile.example:8080");

    // Direct when both are None (never consults ambient CHROMIA_PROXY).
    let r = ProxyConfig::resolve_isolated(None, None).unwrap();
    assert!(r.is_none());

    // Malformed proxy returns Err (never silently falls back to direct).
    assert!(ProxyConfig::resolve_isolated(Some("ftp://bad:21"), None).is_err());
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

#[test]
fn to_url_string_roundtrips_special_chars_and_ipv6() {
    for raw in [
        "http://proxy.example.com:8080",
        "https://alice:p%40ss%3A1%2F2@proxy.example.com:8443",
        "http://:token%3A123@proxy.example.com:8080",
        "socks5://onlyuser@[::1]:1080",
    ] {
        let parsed = ProxyConfig::parse(raw).unwrap();
        let reparsed = ProxyConfig::parse(&parsed.to_url_string()).unwrap();
        assert_eq!(parsed, reparsed, "round-trip mismatch for {raw}");
    }
}

#[test]
fn from_env_lookup_for_url_respects_scheme_priority_and_no_proxy() {
    use std::collections::HashMap;
    let mut env = HashMap::new();
    env.insert("HTTPS_PROXY", "http://https-proxy.local:8443");
    env.insert("HTTP_PROXY", "127.0.0.1:7890");
    env.insert("ALL_PROXY", "socks5://127.0.0.1:7891");
    env.insert(
        "NO_PROXY",
        "localhost, 127.0.0.0/8, .corp.local, *.internal.test, api.skip.test:8443",
    );
    let lookup = |k: &str| env.get(k).map(|v| (*v).to_string());

    // HTTPS target prefers HTTPS_PROXY
    let https = system::from_env_lookup_for_url(Some("https://example.com/a"), lookup)
        .unwrap()
        .unwrap();
    assert_eq!(https.host(), "https-proxy.local");
    assert_eq!(https.port(), 8443);

    // HTTP target prefers HTTP_PROXY (bare host:port normalized to http://)
    let http = system::from_env_lookup_for_url(Some("http://example.com/a"), lookup)
        .unwrap()
        .unwrap();
    assert_eq!(http.scheme(), "http");
    assert_eq!(http.host(), "127.0.0.1");
    assert_eq!(http.port(), 7890);

    // NO_PROXY bypasses matching hosts/ports/CIDRs
    assert!(
        system::from_env_lookup_for_url(Some("https://localhost:3000/"), lookup)
            .unwrap()
            .is_none()
    );
    assert!(
        system::from_env_lookup_for_url(Some("http://127.0.0.5:8080/"), lookup)
            .unwrap()
            .is_none()
    );
    assert!(
        system::from_env_lookup_for_url(Some("https://app.corp.local/"), lookup)
            .unwrap()
            .is_none()
    );
    assert!(
        system::from_env_lookup_for_url(Some("https://corp.local/"), lookup)
            .unwrap()
            .is_none()
    );
    assert!(
        system::from_env_lookup_for_url(Some("https://svc.internal.test/"), lookup)
            .unwrap()
            .is_none()
    );
    assert!(
        system::from_env_lookup_for_url(Some("https://api.skip.test:8443/"), lookup)
            .unwrap()
            .is_none()
    );

    // Non-matching domain suffix / port still uses proxy
    assert!(
        system::from_env_lookup_for_url(Some("https://evilcorp.local/"), lookup)
            .unwrap()
            .is_some()
    );
    assert!(
        system::from_env_lookup_for_url(Some("https://api.skip.test:443/"), lookup)
            .unwrap()
            .is_some()
    );
}

#[test]
fn matches_no_proxy_wildcards_local_ipv6_and_cidr() {
    assert!(system::matches_no_proxy("anything.example", None, "*"));
    assert!(system::matches_no_proxy("intranet", None, "<local>"));
    assert!(!system::matches_no_proxy(
        "www.example.com",
        None,
        "<local>"
    ));
    assert!(system::matches_no_proxy(
        "169.254.12.34",
        None,
        "169.254/16"
    ));
    assert!(!system::matches_no_proxy(
        "169.255.12.34",
        None,
        "169.254/16"
    ));
    assert!(system::matches_no_proxy("127.0.0.1", None, "127.*"));
    assert!(system::matches_no_proxy("::1", Some(8080), "[::1]:8080"));
    assert!(!system::matches_no_proxy("::1", Some(9090), "[::1]:8080"));
    assert!(system::matches_no_proxy("[::1]", None, "::1"));
}

#[test]
fn parse_scutil_proxy_prefers_https_then_http_then_socks5() {
    let mac_full = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
    2 : 127.0.0.1
  }
  FTPPassive : 1
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7892
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7891
  SOCKSProxy : 127.0.0.1
}
"#;
    let s = system::parse_scutil_proxy(mac_full).unwrap();
    assert_eq!(
        s.proxy,
        ProxyConfig::Http {
            host: "127.0.0.1".into(),
            port: 7892,
            auth: ProxyAuth::None,
            tls: false,
        }
    );
    assert_eq!(s.exceptions, vec!["*.local", "169.254/16", "127.0.0.1"]);
    assert!(!s.applies_to_url("https://printer.local/"));
    assert!(!s.applies_to_url("http://169.254.42.1/"));
    assert!(s.applies_to_url("https://x.com/home"));

    // Falls back to HTTP when HTTPS disabled
    let mac_http = "<dictionary> {\n  HTTPEnable : 1\n  HTTPProxy : 127.0.0.1\n  HTTPPort : 8080\n  HTTPSEnable : 0\n  SOCKSEnable : 1\n  SOCKSProxy : 127.0.0.1\n  SOCKSPort : 1080\n}\n";
    let s_http = system::parse_scutil_proxy(mac_http).unwrap();
    assert_eq!(s_http.proxy.scheme(), "http");
    assert_eq!(s_http.proxy.port(), 8080);

    // Falls back to SOCKS5 when both HTTP & HTTPS disabled
    let mac_socks = "<dictionary> {\n  HTTPEnable : 0\n  HTTPSEnable : 0\n  SOCKSEnable : 1\n  SOCKSProxy : 127.0.0.1\n  SOCKSPort : 1080\n}\n";
    let s_socks = system::parse_scutil_proxy(mac_socks).unwrap();
    assert_eq!(s_socks.proxy.scheme(), "socks5");
    assert_eq!(s_socks.proxy.port(), 1080);

    // None when all disabled
    assert!(system::parse_scutil_proxy("<dictionary> {\n  HTTPEnable : 0\n}\n").is_none());
}

#[test]
fn parse_windows_proxy_and_reg_query_formats() {
    // Per-scheme map prefers https > http > socks
    let w = system::parse_windows_proxy(
        true,
        "http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080",
        Some("localhost;*.local;<local>"),
    )
    .unwrap();
    assert_eq!(w.proxy.scheme(), "http");
    assert_eq!(w.proxy.port(), 8443);
    assert_eq!(w.exceptions, vec!["localhost", "*.local", "<local>"]);
    assert!(!w.applies_to_url("http://intranet/"));
    assert!(w.applies_to_url("https://example.com/"));

    // SOCKS-only map
    let ws = system::parse_windows_proxy(true, "socks=127.0.0.1:1080", None).unwrap();
    assert_eq!(ws.proxy.scheme(), "socks5");
    assert_eq!(ws.proxy.port(), 1080);

    // Disabled returns None
    assert!(system::parse_windows_proxy(false, "127.0.0.1:7890", None).is_none());

    // `reg query` stdout parsing
    let reg_out = "\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\r\n\
    ProxyEnable    REG_DWORD    0x1\r\n\
    ProxyServer    REG_SZ    127.0.0.1:7890\r\n\
    ProxyOverride    REG_SZ    localhost;127.*;<local>\r\n";
    let reg = system::parse_reg_query_output(reg_out).unwrap();
    assert_eq!(reg.proxy.host(), "127.0.0.1");
    assert_eq!(reg.proxy.port(), 7890);
    assert!(!reg.applies_to_url("http://127.0.0.1:8787/health"));
}

#[test]
fn resolve_full_precedence_and_no_system_proxy_opt_out() {
    let sys_proxy = || Some(ProxyConfig::parse("http://sys.local:7890").unwrap());

    // 1. CHROMIA_PROXY beats profile, HTTPS_PROXY, and system proxy
    let p = ProxyConfig::resolve_with_lookup_and_system(
        Some("http://prof.local:8080"),
        |k| match k {
            "CHROMIA_PROXY" => Some("socks5://override.local:1080".into()),
            "HTTPS_PROXY" => Some("http://env.local:8443".into()),
            _ => None,
        },
        sys_proxy,
    )
    .unwrap()
    .unwrap();
    assert_eq!(p.host(), "override.local");

    // 2. Profile proxy beats HTTPS_PROXY and system proxy
    let p = ProxyConfig::resolve_with_lookup_and_system(
        Some("http://prof.local:8080"),
        |k| (k == "HTTPS_PROXY").then(|| "http://env.local:8443".into()),
        sys_proxy,
    )
    .unwrap()
    .unwrap();
    assert_eq!(p.host(), "prof.local");

    // 3. HTTPS_PROXY beats system proxy
    let p = ProxyConfig::resolve_with_lookup_and_system(
        None,
        |k| (k == "HTTPS_PROXY").then(|| "http://env.local:8443".into()),
        sys_proxy,
    )
    .unwrap()
    .unwrap();
    assert_eq!(p.host(), "env.local");

    // 4. System proxy used when env & profile are absent
    let p = ProxyConfig::resolve_with_lookup_and_system(None, |_| None, sys_proxy)
        .unwrap()
        .unwrap();
    assert_eq!(p.host(), "sys.local");

    // 5. CHROMIA_NO_SYSTEM_PROXY=1 suppresses ambient env & OS system proxy
    let p = ProxyConfig::resolve_with_lookup_and_system(
        None,
        |k| match k {
            "CHROMIA_NO_SYSTEM_PROXY" => Some("1".into()),
            "HTTPS_PROXY" => Some("http://env.local:8443".into()),
            _ => None,
        },
        sys_proxy,
    )
    .unwrap();
    assert!(p.is_none());
}

#[test]
fn resolve_with_bypass_applies_only_to_ambient_and_os_proxies() {
    let mac_sys = || {
        Some(system::SystemProxySettings {
            proxy: ProxyConfig::parse("http://127.0.0.1:7890").unwrap(),
            exceptions: vec!["127.0.0.1".into(), "localhost".into(), "*.local".into()],
        })
    };

    // Ambient HTTPS_PROXY + NO_PROXY populates bypass rules
    let env_rp = ProxyConfig::resolve_with_bypass_and_system(
        None,
        |k| match k {
            "HTTPS_PROXY" => Some("http://127.0.0.1:7890".into()),
            "NO_PROXY" => Some("127.0.0.1, localhost, .corp.local".into()),
            _ => None,
        },
        || None,
    )
    .unwrap()
    .unwrap();
    assert!(env_rp.should_bypass("127.0.0.1", Some(8080)));
    assert!(env_rp.should_bypass("localhost", Some(3000)));
    assert!(env_rp.should_bypass("api.corp.local", Some(443)));
    assert!(!env_rp.should_bypass("x.com", Some(443)));

    // OS scutil ExceptionsList populates bypass rules
    let os_rp = ProxyConfig::resolve_with_bypass_and_system(None, |_| None, mac_sys)
        .unwrap()
        .unwrap();
    assert!(os_rp.should_bypass("127.0.0.1", Some(8787)));
    assert!(os_rp.should_bypass("printer.local", Some(80)));
    assert!(!os_rp.should_bypass("example.com", Some(443)));

    // Explicit CHROMIA_PROXY & profile.proxy NEVER inherit ambient NO_PROXY
    let explicit_env = ProxyConfig::resolve_with_bypass_and_system(
        None,
        |k| match k {
            "CHROMIA_PROXY" => Some("http://127.0.0.1:9000".into()),
            "NO_PROXY" => Some("127.0.0.1,localhost".into()),
            _ => None,
        },
        mac_sys,
    )
    .unwrap()
    .unwrap();
    assert!(explicit_env.bypass.is_empty());
    assert!(!explicit_env.should_bypass("127.0.0.1", Some(8080)));

    let explicit_prof = ProxyConfig::resolve_with_bypass_and_system(
        Some("http://127.0.0.1:9001"),
        |k| (k == "NO_PROXY").then(|| "127.0.0.1,localhost".into()),
        mac_sys,
    )
    .unwrap()
    .unwrap();
    assert!(explicit_prof.bypass.is_empty());
    assert!(!explicit_prof.should_bypass("127.0.0.1", Some(8080)));
}

#[test]
fn os_parsers_fall_back_gracefully_when_higher_priority_entry_is_malformed() {
    // macOS scutil: malformed HTTPSProxy falls back to valid HTTPProxy
    let mac_bad_https = "\
<dictionary> {
  HTTPSEnable : 1
  HTTPSProxy : bad host with spaces
  HTTPSPort : 7892
  HTTPEnable : 1
  HTTPProxy : 127.0.0.1
  HTTPPort : 7890
  SOCKSEnable : 1
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 7891
}";
    let s1 = system::parse_scutil_proxy(mac_bad_https).unwrap();
    assert_eq!(s1.proxy.scheme(), "http");
    assert_eq!(s1.proxy.port(), 7890);

    // macOS scutil: malformed HTTPS + HTTP (port 0) falls back to valid SOCKS5
    let mac_bad_both = "\
<dictionary> {
  HTTPSEnable : 1
  HTTPSProxy : bad host
  HTTPSPort : 7892
  HTTPEnable : 1
  HTTPProxy : 127.0.0.1
  HTTPPort : 0
  SOCKSEnable : 1
  SOCKSProxy : 127.0.0.1
  SOCKSPort : 7891
}";
    let s2 = system::parse_scutil_proxy(mac_bad_both).unwrap();
    assert_eq!(s2.proxy.scheme(), "socks5");
    assert_eq!(s2.proxy.port(), 7891);

    // Windows ProxyServer: malformed https falls back to http
    let w1 = system::parse_windows_proxy(
        true,
        "https=bad host;http=127.0.0.1:7890;socks=127.0.0.1:7891",
        None,
    )
    .unwrap();
    assert_eq!(w1.proxy.scheme(), "http");
    assert_eq!(w1.proxy.port(), 7890);

    // Windows ProxyServer: malformed https & http falls back to socks5
    let w2 = system::parse_windows_proxy(
        true,
        "https=bad host;http=ftp://bad:21;socks=127.0.0.1:7891",
        None,
    )
    .unwrap();
    assert_eq!(w2.proxy.scheme(), "socks5");
    assert_eq!(w2.proxy.port(), 7891);
}

#[tokio::test]
async fn http_client_connect_tcp_honors_proxy_bypass_for_loopback() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        if let Ok((mut s, _)) = target.accept().await {
            let _ = s.write_all(b"DIRECT_OK").await;
        }
    });

    // Dead unreachable proxy on port 1: succeeds ONLY when bypass skips the proxy!
    let dead_proxy = ProxyConfig::parse("http://127.0.0.1:1").unwrap();
    let profile = crate::stealth::presets::chrome_160_windows();

    let bypassed_client = crate::net::HttpClient::with_resolved_proxy(
        &profile,
        Some(ResolvedProxy::with_bypass(
            dead_proxy.clone(),
            vec!["127.0.0.1".into()],
        )),
    )
    .unwrap();
    assert_eq!(bypassed_client.proxy_bypass(), &["127.0.0.1"]);
    let cloned = bypassed_client.clone_with_fresh_pool().unwrap();
    assert_eq!(cloned.proxy_bypass(), &["127.0.0.1"]);

    let stream = cloned.connect_tcp("127.0.0.1", target_port).await;
    assert!(
        stream.is_ok(),
        "loopback should bypass dead proxy via NO_PROXY/ExceptionsList: {:?}",
        stream.err()
    );

    // Explicit proxy without bypass MUST attempt the proxy (and fail against port 1).
    let explicit_client =
        crate::net::HttpClient::with_proxy_config(&profile, Some(dead_proxy)).unwrap();
    assert!(explicit_client.proxy_bypass().is_empty());
    assert!(
        explicit_client
            .connect_tcp("127.0.0.1", target_port)
            .await
            .is_err(),
        "explicit proxy without bypass must not skip 127.0.0.1"
    );

    srv.await.unwrap();
}
