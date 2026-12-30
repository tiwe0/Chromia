//! Wave A offline integration tests:
//! - Network response capture (`CaptureRule`, `get_captured_responses`, `drain`)
//!   and race-free `wait_for_response` (pre-buffered + live ephemeral waiter +
//!   timeout preservation), with zero-footprint stealth verification.
//! - `NetworkPolicy` blocking (`block_resource_types`, `block_url_patterns`),
//!   `allow_url_patterns` override, `MockResponseRule` (text + base64), hot
//!   `set_network_rules` replacement, and `BandwidthMeter` snapshots.
//! - Direct `APIRequestContext` (`api_request`) sharing `CookieJar` across
//!   redirect hops, mirroring non-HttpOnly cookies into open tabs while hiding
//!   `HttpOnly` cookies from JS, binary responses, and policy/scheme validation.
//! - Prompt `HostError::Cancelled` shutdown cancellation for pending
//!   `wait_for_response` and `api_request` calls.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use chromia::host::{
    ApiHeaderMode, ApiRequestOptions, CaptureQuery, CaptureRule, ClickOptions,
    CreateInstanceRequest, HostError, InstanceManager, MockResponseRule, NetworkPolicy,
    NetworkRulesConfig, ResourceType, UrlPattern, WaitForResponseOptions,
};
use chromia::stealth::presets::chrome_160_linux;

#[derive(Default)]
struct HitCounters {
    blocked_css: AtomicUsize,
    blocked_tracker: AtomicUsize,
    allowed_tracker: AtomicUsize,
    mocked_endpoint: AtomicUsize,
}

struct WaveATestServer {
    base_url: String,
    hits: Arc<HitCounters>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl WaveATestServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local wave_a test server");
        let addr = listener.local_addr().expect("local addr");
        let hits = Arc::new(HitCounters::default());
        let stop = Arc::new(Notify::new());
        let hits_bg = Arc::clone(&hits);
        let stop_bg = Arc::clone(&stop);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_bg.notified() => break,
                    accept_res = listener.accept() => {
                        let Ok((mut stream, _)) = accept_res else { break; };
                        let hits_conn = Arc::clone(&hits_bg);
                        let stop_conn = Arc::clone(&stop_bg);
                        tokio::spawn(async move {
                            let Some(req) = read_http_request(&mut stream).await else {
                                return;
                            };
                            let first_line = req.lines().next().unwrap_or("");
                            let mut parts = first_line.split_whitespace();
                            let _method = parts.next().unwrap_or("GET");
                            let path = parts.next().unwrap_or("/");
                            let cookie_hdr = req
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.eq_ignore_ascii_case("cookie").then(|| v.trim().to_string())
                                })
                                .unwrap_or_default();

                            match path {
                                "/spa" => {
                                    write_bytes(&mut stream, "200 OK", "text/html; charset=utf-8", &[], SPA_HTML.as_bytes()).await;
                                }
                                "/api/feed?page=1" => {
                                    let body = r#"{"items":["alpha","beta"],"page":1}"#;
                                    write_bytes(&mut stream, "200 OK", "application/json", &[], body.as_bytes()).await;
                                }
                                "/api/live" => {
                                    let body = r#"{"event":"triggered","ok":true}"#;
                                    write_bytes(&mut stream, "200 OK", "application/json", &[], body.as_bytes()).await;
                                }
                                "/policy-page" => {
                                    write_bytes(&mut stream, "200 OK", "text/html; charset=utf-8", &[], POLICY_HTML.as_bytes()).await;
                                }
                                "/theme.css" | "/static-theme.css" => {
                                    hits_conn.blocked_css.fetch_add(1, Ordering::SeqCst);
                                    write_bytes(&mut stream, "200 OK", "text/css", &[], b"body{color:red}").await;
                                }
                                "/tracker.js" => {
                                    hits_conn.blocked_tracker.fetch_add(1, Ordering::SeqCst);
                                    write_bytes(&mut stream, "200 OK", "application/javascript", &[], b"window.__trk=1;").await;
                                }
                                "/tracker-allowed.js" => {
                                    hits_conn.allowed_tracker.fetch_add(1, Ordering::SeqCst);
                                    write_bytes(&mut stream, "200 OK", "application/javascript", &[], b"window.__allowedTrk=1;").await;
                                }
                                "/mock-me" => {
                                    hits_conn.mocked_endpoint.fetch_add(1, Ordering::SeqCst);
                                    write_bytes(&mut stream, "200 OK", "application/json", &[], br#"{"real":true}"#).await;
                                }
                                "/app" => {
                                    let html = r#"<!DOCTYPE html><html><head><title>App</title></head><body><div id="ok">app</div></body></html>"#;
                                    write_bytes(&mut stream, "200 OK", "text/html; charset=utf-8", &[], html.as_bytes()).await;
                                }
                                "/login" => {
                                    let extra = [
                                        ("Set-Cookie", "auth_token=secret_httponly; Path=/; HttpOnly"),
                                        ("Set-Cookie", "ct0=csrf_visible; Path=/"),
                                        ("Location", "/dashboard"),
                                    ];
                                    write_bytes(&mut stream, "302 Found", "text/plain", &extra, b"redirecting").await;
                                }
                                "/dashboard" => {
                                    let body = serde_json::json!({
                                        "dashboard": true,
                                        "cookie": cookie_hdr
                                    })
                                    .to_string();
                                    write_bytes(&mut stream, "200 OK", "application/json", &[], body.as_bytes()).await;
                                }
                                "/whoami" => {
                                    let body = serde_json::json!({ "cookie": cookie_hdr }).to_string();
                                    write_bytes(&mut stream, "200 OK", "application/json", &[], body.as_bytes()).await;
                                }
                                "/blob.bin" => {
                                    let raw: &[u8] = &[0x00, 0x01, 0xfe, 0xff, 0x42, 0x99];
                                    write_bytes(&mut stream, "200 OK", "application/octet-stream", &[], raw).await;
                                }
                                "/hang" => {
                                    tokio::select! {
                                        _ = stop_conn.notified() => {}
                                        _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                                    }
                                }
                                _ => {
                                    write_bytes(&mut stream, "404 Not Found", "text/plain", &[], b"not found").await;
                                }
                            }
                        });
                    }
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            hits,
            stop,
            task,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn shutdown(self) {
        self.stop.notify_waiters();
        let _ = self.task.await;
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 65_536 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let content_len = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0)
        .min(1024 * 1024);
    let target = header_end + content_len;
    while buf.len() < target {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    Some(head)
}

async fn write_bytes(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

const SPA_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>Wave A SPA</title></head>
<body>
  <div id="feed">loading</div>
  <button id="trigger-api" type="button" style="width:120px;height:32px">Fetch Live</button>
  <script>
    fetch('/api/feed?page=1', { headers: { 'X-Client-Mark': 'wave-a' } })
      .then(r => r.json())
      .then(d => { document.getElementById('feed').textContent = d.items.join(','); });
    document.getElementById('trigger-api').addEventListener('click', () => {
      fetch('/api/live', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ hi: 1 })
      }).then(r => r.text()).then(t => { window.__liveResp = t; });
    });
  </script>
</body>
</html>"#;

const POLICY_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
  <title>Policy Test</title>
  <link rel="stylesheet" href="/static-theme.css">
</head>
<body>
  <main><h1>Wave A Policy Verification</h1><p>Testing policy rules and mock responses cleanly.</p></main>
  <script>
    window.__results = {};
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = '/theme.css';
    link.onload = () => { window.__results.css = 'loaded'; };
    link.onerror = () => { window.__results.css = 'denied'; };
    document.head.appendChild(link);
    fetch('/tracker.js').then(() => { window.__results.trk = 'ok'; }).catch(() => { window.__results.trk = 'denied'; });
    fetch('/tracker-allowed.js').then(r => r.text()).then(t => { window.__results.allowed = t; }).catch(() => { window.__results.allowed = 'err'; });
    fetch('/mock-me').then(r => r.json()).then(d => { window.__results.mock = d; }).catch(() => { window.__results.mock = 'err'; });
  </script>
</body>
</html>"#;

fn base_req(id: &str) -> CreateInstanceRequest {
    CreateInstanceRequest {
        instance_id: Some(id.to_string()),
        profile: Some(chrome_160_linux()),
        ..Default::default()
    }
}

#[tokio::test]
async fn capture_rules_wait_for_response_and_zero_footprint_stealth() {
    let server = WaveATestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "wave-a-capture";

    let mut req = base_req(id);
    req.network_rules = Some(NetworkRulesConfig {
        capture_rules: vec![CaptureRule {
            id: "feed-api".to_string(),
            url_pattern: UrlPattern::Regex(r"/api/feed\?page=\d+".to_string()),
            methods: vec!["GET".to_string()],
            content_types: vec!["application/json".to_string()],
            max_body_bytes: 65_536,
            capture_request_headers: true,
            capture_request_body: false,
        }],
        ws_capture_rules: vec![],
        policy: NetworkPolicy::default(),
    });
    req.block_resource_types = vec![ResourceType::Image, ResourceType::Font];

    let info = mgr.create_instance(req).await.expect("create instance");
    assert!(info.bandwidth.is_some());
    let initial_rules = mgr.network_rules(id).await.unwrap();
    assert!(
        initial_rules
            .policy
            .block_resource_types
            .contains(&ResourceType::Image)
    );
    assert!(
        initial_rules
            .policy
            .block_resource_types
            .contains(&ResourceType::Font)
    );

    mgr.navigate(id, &server.url("/spa"), 1)
        .await
        .expect("navigate /spa");

    // 1. Wait for already-captured feed exchange via rule_id.
    let feed = mgr
        .wait_for_response(
            id,
            WaitForResponseOptions {
                rule_id: Some("feed-api".to_string()),
                since_seq: Some(0),
                timeout_ms: Some(3_000),
                ..Default::default()
            },
        )
        .await
        .expect("wait_for_response must find captured feed exchange");
    assert_eq!(feed.rule_id, "feed-api");
    assert_eq!(feed.status, 200);
    assert!(feed.tab_id.is_some(), "JS fetch capture must tag tab_id");
    assert!(
        feed.body_text
            .as_deref()
            .unwrap_or("")
            .contains("\"alpha\",\"beta\"")
    );
    assert!(
        feed.request_headers.is_some(),
        "capture_request_headers=true must populate request_headers"
    );

    // 2. Query and drain captured responses.
    let drained = mgr
        .get_captured_responses(
            id,
            &CaptureQuery {
                rule_id: Some("feed-api".to_string()),
                drain: true,
                ..Default::default()
            },
        )
        .await
        .expect("query captured");
    assert_eq!(drained.len(), 1);
    let after_drain = mgr
        .get_captured_responses(id, &CaptureQuery::default())
        .await
        .unwrap();
    assert!(after_drain.is_empty());

    // 3. Race-free ephemeral waiter (no pre-registered CaptureRule) triggered by click.
    let mgr_wait = mgr.clone();
    let waiter = tokio::spawn(async move {
        mgr_wait
            .wait_for_response(
                id,
                WaitForResponseOptions {
                    url_pattern: Some(UrlPattern::Glob("*/api/live".to_string())),
                    methods: vec!["POST".to_string()],
                    status: Some(200),
                    timeout_ms: Some(4_000),
                    ..Default::default()
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    mgr.click(id, ClickOptions::new("#trigger-api"))
        .await
        .expect("click #trigger-api");

    let live = waiter
        .await
        .unwrap()
        .expect("ephemeral wait_for_response must capture POST /api/live");
    assert_eq!(live.method, "POST");
    assert_eq!(live.status, 200);
    assert!(
        live.body_text
            .as_deref()
            .unwrap_or("")
            .contains("\"triggered\"")
    );

    // 4. Unmatched wait_for_response returns HostError::WaitTimeout and preserves Page.
    let timeout_err = mgr
        .wait_for_response(
            id,
            WaitForResponseOptions {
                url_pattern: Some(UrlPattern::Substring("/never-requested".to_string())),
                timeout_ms: Some(150),
                ..Default::default()
            },
        )
        .await
        .expect_err("unmatched wait_for_response must time out");
    assert!(
        matches!(timeout_err, HostError::WaitTimeout(_)),
        "expected HostError::WaitTimeout, got: {timeout_err:?}"
    );
    assert_eq!(
        mgr.evaluate(id, "document.title").await.unwrap(),
        "Wave A SPA"
    );

    // 5. Zero-footprint stealth check with capture + blocking + metering enabled.
    let stealth = mgr
        .evaluate(
            id,
            r#"JSON.stringify({
                leaked: Reflect.ownKeys(globalThis).filter(k => /chromia|__bo_|interceptor|bandwidth|network_rule|capture_rule|captured_response/i.test(String(k))).map(String),
                globalSyms: Object.getOwnPropertySymbols(globalThis).length,
                fetchNative: Function.prototype.toString.call(fetch).includes('[native code]'),
                fetchSyms: Object.getOwnPropertySymbols(fetch).length
            })"#,
        )
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stealth).unwrap();
    assert_eq!(parsed["leaked"], serde_json::json!([]), "stealth={stealth}");
    assert_eq!(parsed["globalSyms"], 0, "stealth={stealth}");
    assert_eq!(parsed["fetchNative"], true);
    assert_eq!(parsed["fetchSyms"], 0);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn policy_blocking_allow_override_mock_responses_and_bandwidth_meter() {
    let server = WaveATestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "wave-a-policy";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");

    let mut mock_hdrs = HashMap::new();
    mock_hdrs.insert("X-Mocked-By".to_string(), "chromia-wave-a".to_string());

    let rules = NetworkRulesConfig {
        capture_rules: vec![CaptureRule {
            id: "mock-cap".to_string(),
            url_pattern: UrlPattern::Substring("/mock-me".to_string()),
            methods: vec![],
            content_types: vec![],
            max_body_bytes: 4096,
            capture_request_headers: false,
            capture_request_body: false,
        }],
        ws_capture_rules: vec![],
        policy: NetworkPolicy {
            block_resource_types: vec![ResourceType::Stylesheet],
            block_url_patterns: vec![UrlPattern::Substring("tracker".to_string())],
            allow_url_patterns: vec![UrlPattern::Substring("tracker-allowed".to_string())],
            mock_responses: vec![MockResponseRule {
                id: "mock-json".to_string(),
                url_pattern: UrlPattern::Substring("/mock-me".to_string()),
                methods: vec!["GET".to_string()],
                status: 201,
                content_type: Some("application/json".to_string()),
                headers: mock_hdrs,
                body: Some(r#"{"mocked":true,"source":"policy"}"#.to_string()),
                body_base64: None,
            }],
        },
    };
    mgr.set_network_rules(id, rules)
        .await
        .expect("set_network_rules");

    // Invalid regex must be rejected with InvalidConfig while preserving prior rules.
    let bad_rules = NetworkRulesConfig {
        capture_rules: vec![],
        ws_capture_rules: vec![],
        policy: NetworkPolicy {
            block_url_patterns: vec![UrlPattern::Regex("[unclosed".to_string())],
            ..Default::default()
        },
    };
    assert!(matches!(
        mgr.set_network_rules(id, bad_rules).await,
        Err(HostError::InvalidConfig(_))
    ));
    assert_eq!(mgr.network_rules(id).await.unwrap().capture_rules.len(), 1);

    mgr.navigate(id, &server.url("/policy-page"), 1)
        .await
        .expect("navigate /policy-page");

    let res_json = mgr
        .evaluate(id, "JSON.stringify(window.__results)")
        .await
        .unwrap();
    let res: serde_json::Value = serde_json::from_str(&res_json).unwrap();
    assert_eq!(res["css"], "denied", "results={res_json}");
    assert_eq!(res["trk"], "denied", "results={res_json}");
    assert_eq!(res["allowed"], "window.__allowedTrk=1;");
    assert_eq!(res["mock"]["mocked"], true);

    // Blocked & mocked URLs must NEVER hit the upstream TCP server.
    assert_eq!(server.hits.blocked_css.load(Ordering::SeqCst), 0);
    assert_eq!(server.hits.blocked_tracker.load(Ordering::SeqCst), 0);
    assert_eq!(server.hits.allowed_tracker.load(Ordering::SeqCst), 1);
    assert_eq!(server.hits.mocked_endpoint.load(Ordering::SeqCst), 0);

    // Mocked exchange was also captured into the ring.
    let caps = mgr
        .get_captured_responses(id, &CaptureQuery::default())
        .await
        .unwrap();
    assert_eq!(caps.len(), 1);
    assert_eq!(caps[0].status, 201);

    // BandwidthMeter & InstanceInfo.bandwidth reflect traffic, blocks, and mocks.
    let stats = mgr.bandwidth_stats(id).await.unwrap();
    assert!(stats.requests_total >= 2);
    assert!(stats.bytes_rx > 0);
    assert!(stats.bytes_tx > 0);
    assert!(stats.requests_blocked >= 2);
    assert!(stats.requests_mocked >= 1);

    let info = mgr.instance_info(id).await.unwrap();
    let info_bw = info.bandwidth.expect("InstanceInfo.bandwidth populated");
    assert_eq!(info_bw.requests_blocked, stats.requests_blocked);
    assert_eq!(info_bw.requests_mocked, stats.requests_mocked);

    // Hot rule replacement clears mocks/blocks so subsequent traffic hits upstream.
    mgr.set_network_rules(id, NetworkRulesConfig::default())
        .await
        .expect("clear network rules");
    assert!(mgr.network_rules(id).await.unwrap().policy.is_empty());
    let real = mgr
        .api_request(id, ApiRequestOptions::get(server.url("/mock-me")))
        .await
        .expect("real /mock-me after clearing rules");
    assert_eq!(real.status, 200);
    assert!(
        real.body_text
            .as_deref()
            .unwrap_or("")
            .contains("\"real\":true")
    );
    assert_eq!(server.hits.mocked_endpoint.load(Ordering::SeqCst), 1);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn api_request_context_shares_cookies_redirects_and_mirrors_to_tabs() {
    let server = WaveATestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "wave-a-api-req";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");

    mgr.navigate(id, &server.url("/app"), 1)
        .await
        .expect("navigate /app");

    // 1. POST /login via api_request sets HttpOnly + non-HttpOnly cookies on 302 -> /dashboard.
    let mut login_opts = ApiRequestOptions::get(server.url("/login"));
    login_opts.method = "POST".to_string();
    login_opts.header_mode = ApiHeaderMode::Fetch;
    login_opts.body = Some(r#"{"user":"alice"}"#.to_string());

    let login_resp = mgr
        .api_request(id, login_opts)
        .await
        .expect("api_request POST /login");
    assert_eq!(login_resp.status, 200);
    assert_eq!(login_resp.redirects, 1);
    assert_eq!(login_resp.url, server.url("/dashboard"));
    let dash: serde_json::Value =
        serde_json::from_str(login_resp.body_text.as_deref().unwrap()).unwrap();
    assert_eq!(dash["dashboard"], true);
    let dash_cookie = dash["cookie"].as_str().unwrap_or("");
    assert!(dash_cookie.contains("auth_token=secret_httponly"));
    assert!(dash_cookie.contains("ct0=csrf_visible"));

    // 2. Open tab immediately sees non-HttpOnly `ct0` in document.cookie while
    //    `auth_token` remains hidden (HttpOnly), and page fetch sends BOTH.
    let js_cookie = mgr.evaluate(id, "document.cookie").await.unwrap();
    assert!(
        js_cookie.contains("ct0=csrf_visible"),
        "js_cookie={js_cookie}"
    );
    assert!(
        !js_cookie.contains("auth_token"),
        "HttpOnly cookie must stay hidden from document.cookie: {js_cookie}"
    );

    let whoami_json = mgr
        .evaluate_with_options(
            id,
            "fetch('/whoami').then(r => r.text())",
            true,
            Some(Duration::from_secs(3)),
        )
        .await
        .expect("page fetch /whoami");
    let whoami: serde_json::Value = serde_json::from_str(&whoami_json).unwrap();
    let wire_cookie = whoami["cookie"].as_str().unwrap_or("");
    assert!(wire_cookie.contains("auth_token=secret_httponly"));
    assert!(wire_cookie.contains("ct0=csrf_visible"));

    // 3. Binary response decodes byte-for-byte via body_base64.
    let bin = mgr
        .api_request(id, ApiRequestOptions::get(server.url("/blob.bin")))
        .await
        .expect("api_request /blob.bin");
    assert!(bin.is_binary);
    assert!(bin.body_text.is_none());
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(bin.body_base64.as_deref().unwrap())
        .unwrap();
    assert_eq!(decoded, vec![0x00, 0x01, 0xfe, 0xff, 0x42, 0x99]);

    // 4. Unsupported URL schemes rejected with InvalidConfig.
    let bad = mgr
        .api_request(id, ApiRequestOptions::get("file:///etc/passwd"))
        .await
        .expect_err("file:// must be rejected");
    assert!(matches!(bad, HostError::InvalidConfig(_)));

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn wait_for_response_and_api_request_cancel_promptly_on_destroy_instance() {
    let server = WaveATestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "wave-a-cancel";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");

    let mgr_w = mgr.clone();
    let wait_task = tokio::spawn(async move {
        mgr_w
            .wait_for_response(
                id,
                WaitForResponseOptions {
                    url_pattern: Some(UrlPattern::Substring("/never".to_string())),
                    timeout_ms: Some(30_000),
                    ..Default::default()
                },
            )
            .await
    });

    let mgr_r = mgr.clone();
    let hang_url = server.url("/hang");
    let req_task = tokio::spawn(async move {
        let mut opts = ApiRequestOptions::get(hang_url);
        opts.timeout_ms = Some(30_000);
        mgr_r.api_request(id, opts).await
    });

    tokio::time::sleep(Duration::from_millis(80)).await;
    let t0 = Instant::now();
    mgr.destroy_instance(id, false)
        .await
        .expect("destroy_instance");
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "destroy_instance blocked behind pending network ops for {:?}",
        t0.elapsed()
    );

    let wait_res = wait_task.await.unwrap();
    assert!(
        matches!(wait_res, Err(HostError::Cancelled)),
        "expected Cancelled for wait_for_response, got: {wait_res:?}"
    );
    let req_res = req_task.await.unwrap();
    assert!(
        matches!(req_res, Err(HostError::Cancelled)),
        "expected Cancelled for api_request, got: {req_res:?}"
    );

    server.shutdown().await;
}
