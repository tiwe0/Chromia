//! Per-instance proxy isolation, cookie isolation, GeoIP auto-calibration,
//! endpoint fallback, and proxy auth rejection tests.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use browser_oxide::host::{CreateInstanceRequest, InstanceManager};
use browser_oxide::net::geo_probe::{probe_geo, GeoProbeConfig};
use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets;

use crate::mock_proxies::{
    spawn_http_connect_proxy, spawn_mock_json_server, spawn_mock_target_server, spawn_socks5_proxy,
};

#[tokio::test]
async fn concurrent_instances_have_isolated_proxies_cookies_and_geo_calibration() {
    // Two distinct mock GeoIP backends (JP via HTTP CONNECT proxy, DE via SOCKS5 proxy).
    let geo_jp_port = spawn_mock_json_server(
        200,
        r#"{
            "ip": "203.0.113.81",
            "success": true,
            "country_code": "JP",
            "region": "Tokyo",
            "city": "Tokyo",
            "latitude": 35.6762,
            "longitude": 139.6503,
            "connection": { "isp": "NTT Japan" },
            "timezone": { "id": "Asia/Tokyo" }
        }"#
        .to_string(),
    )
    .await;

    let geo_de_port = spawn_mock_json_server(
        200,
        r#"{
            "ip": "198.51.100.49",
            "country": "DE",
            "region": "Berlin",
            "city": "Berlin",
            "loc": "52.5200,13.4050",
            "org": "AS24940 Hetzner Online",
            "timezone": "Europe/Berlin"
        }"#
        .to_string(),
    )
    .await;

    // Two distinct target backends returning distinct Set-Cookie tokens so we
    // can prove zero cookie bleed AND observe calibrated Accept-Language headers.
    let target_html = r#"<!doctype html>
<html>
  <head><title>Proxy Geo Test</title></head>
  <body>
    <h1 id="headline">Isolated Environment</h1>
  </body>
</html>"#
        .to_string();

    let (target_a_port, reqs_a) =
        spawn_mock_target_server(Some("session_owner=alpha_jp".into()), target_html.clone()).await;
    let (target_b_port, reqs_b) =
        spawn_mock_target_server(Some("session_owner=beta_de".into()), target_html).await;

    // Virtual unresolvable `.invalid` hostnames prove traffic MUST go through each
    // instance's proxy — direct DNS would always fail.
    let mut routes_a = HashMap::new();
    routes_a.insert("geo.proxy-test.invalid:80".to_string(), geo_jp_port);
    routes_a.insert("target.proxy-test.invalid:80".to_string(), target_a_port);

    let mut routes_b = HashMap::new();
    routes_b.insert("geo.proxy-test.invalid:80".to_string(), geo_de_port);
    routes_b.insert("target.proxy-test.invalid:80".to_string(), target_b_port);

    let (http_proxy_port, http_proxy_hits) =
        spawn_http_connect_proxy(Some(("alice".into(), "passA!".into())), routes_a).await;
    let (socks5_proxy_port, socks5_proxy_hits) =
        spawn_socks5_proxy(Some(("bob".into(), "passB!".into())), routes_b).await;

    let manager = InstanceManager::new(4)
        .with_default_geo_probe(GeoProbeConfig::single("http://geo.proxy-test.invalid/json"));

    // Launch both instances concurrently — one through HTTP CONNECT (JP),
    // one through SOCKS5 (DE). Both start from the same US English preset so
    // geo auto-calibration MUST rewrite timezone + language + languages.
    let req_jp = CreateInstanceRequest {
        instance_id: Some("inst-jp".into()),
        profile: Some(presets::chrome_148_windows()),
        proxy: Some(format!("http://alice:passA!@127.0.0.1:{http_proxy_port}")),
        auto_calibrate_geo: Some(true),
        ..Default::default()
    };
    let req_de = CreateInstanceRequest {
        instance_id: Some("inst-de".into()),
        profile: Some(presets::chrome_148_windows()),
        proxy: Some(format!(
            "socks5h://bob:passB!@127.0.0.1:{socks5_proxy_port}"
        )),
        auto_calibrate_geo: Some(true),
        ..Default::default()
    };

    let (info_jp, info_de) = tokio::try_join!(
        manager.create_instance(req_jp),
        manager.create_instance(req_de)
    )
    .expect("both proxied instances should launch and geo-calibrate cleanly");

    // Verify redacted proxy URLs (no password leak) and observed GeoInfo.
    assert_eq!(
        info_jp.proxy.as_deref(),
        Some(format!("http://***@127.0.0.1:{http_proxy_port}").as_str())
    );
    assert_eq!(
        info_de.proxy.as_deref(),
        Some(format!("socks5://***@127.0.0.1:{socks5_proxy_port}").as_str())
    );
    assert_eq!(info_jp.geo.as_ref().unwrap().ip, "203.0.113.81");
    assert_eq!(info_jp.geo.as_ref().unwrap().country_code, "JP");
    assert_eq!(info_jp.timezone, "Asia/Tokyo");
    assert_eq!(info_jp.language, "ja-JP");

    assert_eq!(info_de.geo.as_ref().unwrap().ip, "198.51.100.49");
    assert_eq!(info_de.geo.as_ref().unwrap().country_code, "DE");
    assert_eq!(info_de.timezone, "Europe/Berlin");
    assert_eq!(info_de.language, "de-DE");

    // Navigate both instances concurrently to the SAME virtual URL; each proxy
    // routes it to its own target server.
    let (snap_jp, snap_de) = tokio::try_join!(
        manager.navigate("inst-jp", "http://target.proxy-test.invalid/first", 1),
        manager.navigate("inst-de", "http://target.proxy-test.invalid/first", 1),
    )
    .expect("concurrent proxied navigations should succeed");

    assert_eq!(snap_jp.title, "Proxy Geo Test");
    assert_eq!(snap_de.title, "Proxy Geo Test");

    // Verify JS Intl timezone + navigator.language(s) + document.cookie isolation.
    let tz_jp = manager
        .evaluate(
            "inst-jp",
            "Intl.DateTimeFormat().resolvedOptions().timeZone",
        )
        .await
        .unwrap();
    let lang_jp = manager
        .evaluate(
            "inst-jp",
            "navigator.language + '|' + navigator.languages.join(',')",
        )
        .await
        .unwrap();
    let cookie_jp = manager
        .evaluate("inst-jp", "document.cookie")
        .await
        .unwrap();

    assert_eq!(tz_jp, "Asia/Tokyo");
    assert_eq!(lang_jp, "ja-JP|ja-JP,ja,en-US,en");
    assert!(
        cookie_jp.contains("session_owner=alpha_jp"),
        "got: {cookie_jp}"
    );
    assert!(!cookie_jp.contains("beta_de"), "cookie bled from inst-de!");

    let tz_de = manager
        .evaluate(
            "inst-de",
            "Intl.DateTimeFormat().resolvedOptions().timeZone",
        )
        .await
        .unwrap();
    let lang_de = manager
        .evaluate(
            "inst-de",
            "navigator.language + '|' + navigator.languages.join(',')",
        )
        .await
        .unwrap();
    let cookie_de = manager
        .evaluate("inst-de", "document.cookie")
        .await
        .unwrap();

    assert_eq!(tz_de, "Europe/Berlin");
    assert_eq!(lang_de, "de-DE|de-DE,de,en-US,en");
    assert!(
        cookie_de.contains("session_owner=beta_de"),
        "got: {cookie_de}"
    );
    assert!(!cookie_de.contains("alpha_jp"), "cookie bled from inst-jp!");

    // Perform a second navigation on each instance to verify cookies are sent
    // back strictly within each instance's isolated jar & proxy.
    let _ = tokio::try_join!(
        manager.navigate("inst-jp", "http://target.proxy-test.invalid/second", 1),
        manager.navigate("inst-de", "http://target.proxy-test.invalid/second", 1),
    )
    .unwrap();

    // Verify both proxies actually carried the traffic (geo + 2 target navs each).
    assert!(
        http_proxy_hits.load(Ordering::SeqCst) >= 3,
        "HTTP CONNECT proxy should carry geo + navigations"
    );
    assert!(
        socks5_proxy_hits.load(Ordering::SeqCst) >= 3,
        "SOCKS5 proxy should carry geo + navigations"
    );

    // Inspect recorded HTTP headers on both target servers.
    let a_reqs = reqs_a.lock().unwrap().clone();
    let b_reqs = reqs_b.lock().unwrap().clone();
    assert_eq!(a_reqs.len(), 2);
    assert_eq!(b_reqs.len(), 2);
    assert_eq!(a_reqs[0].path, "/first");
    assert_eq!(a_reqs[1].path, "/second");
    assert_eq!(b_reqs[0].path, "/first");
    assert_eq!(b_reqs[1].path, "/second");

    let accept_lang_a = a_reqs[0].headers.get("accept-language").unwrap();
    assert!(
        accept_lang_a.starts_with("ja-JP,ja;q=0.9"),
        "expected calibrated Japanese Accept-Language, got: {accept_lang_a}"
    );
    let cookie_hdr_a2 = a_reqs[1].headers.get("cookie").unwrap();
    assert!(cookie_hdr_a2.contains("session_owner=alpha_jp"));
    assert!(!cookie_hdr_a2.contains("beta_de"));

    let accept_lang_b = b_reqs[0].headers.get("accept-language").unwrap();
    assert!(
        accept_lang_b.starts_with("de-DE,de;q=0.9"),
        "expected calibrated German Accept-Language, got: {accept_lang_b}"
    );
    let cookie_hdr_b2 = b_reqs[1].headers.get("cookie").unwrap();
    assert!(cookie_hdr_b2.contains("session_owner=beta_de"));
    assert!(!cookie_hdr_b2.contains("alpha_jp"));

    assert_eq!(manager.destroy_all(false).await, 2);
    assert_eq!(manager.active_count().await, 0);
}

#[tokio::test]
async fn geo_probe_falls_back_across_failing_endpoints_and_rejects_bad_proxy_auth() {
    let failing_500 = spawn_mock_json_server(500, r#"{"error":"internal"}"#.into()).await;
    let failing_provider =
        spawn_mock_json_server(200, r#"{"success":false,"message":"rate limited"}"#.into()).await;
    let good_uk = spawn_mock_json_server(
        200,
        r#"{"ip":"192.0.2.44","country":"GB","city":"London","loc":"51.5074,-0.1278","timezone":"Europe/London"}"#.into(),
    )
    .await;

    let client = HttpClient::new_isolated(&presets::chrome_148_linux(), None).unwrap();
    let cfg = GeoProbeConfig::with_endpoints(
        vec![
            format!("http://127.0.0.1:{failing_500}/geo"),
            format!("http://127.0.0.1:{failing_provider}/geo"),
            format!("http://127.0.0.1:{good_uk}/geo"),
        ],
        Duration::from_secs(3),
    );

    let geo = probe_geo(&client, &cfg)
        .await
        .expect("probe should fall back to third endpoint");
    assert_eq!(geo.ip, "192.0.2.44");
    assert_eq!(geo.country_code, "GB");
    assert_eq!(geo.timezone.as_deref(), Some("Europe/London"));

    // Verify wrong credentials on HTTP CONNECT (407) and SOCKS5 (auth denied)
    // fail cleanly and never bypass the proxy.
    let mut routes = HashMap::new();
    routes.insert("geo.auth.invalid:80".to_string(), good_uk);
    let (http_port, _) =
        spawn_http_connect_proxy(Some(("right".into(), "secret".into())), routes.clone()).await;
    let (socks_port, _) = spawn_socks5_proxy(Some(("right".into(), "secret".into())), routes).await;

    let bad_http_client = HttpClient::new_isolated(
        &presets::chrome_148_linux(),
        Some(&format!("http://right:wrong@127.0.0.1:{http_port}")),
    )
    .unwrap();
    let err_http = probe_geo(
        &bad_http_client,
        &GeoProbeConfig::single("http://geo.auth.invalid/geo"),
    )
    .await
    .expect_err("407 must fail geo probe");
    assert!(
        err_http.to_string().contains("407"),
        "expected 407 in error, got: {err_http}"
    );

    let bad_socks_client = HttpClient::new_isolated(
        &presets::chrome_148_linux(),
        Some(&format!("socks5://right:wrong@127.0.0.1:{socks_port}")),
    )
    .unwrap();
    let err_socks = probe_geo(
        &bad_socks_client,
        &GeoProbeConfig::single("http://geo.auth.invalid/geo"),
    )
    .await
    .expect_err("SOCKS5 auth failure must fail geo probe");
    assert!(
        err_socks.to_string().contains("SOCKS5 auth denied"),
        "expected SOCKS5 auth denied, got: {err_socks}"
    );
}
