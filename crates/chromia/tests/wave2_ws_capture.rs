//! Wave II offline integration tests:
//! - Pure-Rust WebSocket frame bypass capture (`WsCaptureRule`,
//!   `get_captured_ws_frames`, `drain`, `ws_id` / `direction` / `payload_pattern`
//!   / `url_pattern` filters, binary & UTF-8 truncation, and `Close` frames).
//! - Bounded FIFO eviction (`MAX_WS_CAPTURE_ENTRIES = 256`).
//! - Race-free `wait_for_ws_frame` (pre-buffered + live ephemeral waiter +
//!   `HostError::WaitTimeout` preservation + `HostError::Cancelled` on
//!   `destroy_instance`).
//! - WebSocket URL policy blocking (`block_url_patterns` + `allow_url_patterns`
//!   override) and `BandwidthMeter` accounting (`requests_blocked`, `bytes_tx`,
//!   `bytes_rx`).
//! - Zero-footprint stealth (`Reflect.ownKeys(window)` clean,
//!   `WebSocket.prototype.send.toString()` native).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

use chromia::host::{
    CreateInstanceRequest, HostError, InstanceManager, MAX_WS_CAPTURE_ENTRIES, NetworkPolicy,
    NetworkRulesConfig, UrlPattern, WaitForWsFrameOptions, WsCaptureQuery, WsCaptureRule,
    WsDirection, WsDirectionFilter, WsOpcode,
};
use chromia::stealth::presets::chrome_160_linux;

struct PathCapture<'a>(&'a mut String);

impl Callback for PathCapture<'_> {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        *self.0 = request.uri().to_string();
        Ok(response)
    }
}

#[derive(Default)]
struct WsHitCounters {
    blocked_ws: AtomicUsize,
    allowed_ws: AtomicUsize,
}

struct WsTestServer {
    http_base: String,
    ws_base: String,
    hits: Arc<WsHitCounters>,
    stop: Arc<Notify>,
    http_task: tokio::task::JoinHandle<()>,
    ws_task: tokio::task::JoinHandle<()>,
}

impl WsTestServer {
    async fn start() -> Self {
        let http_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind HTTP");
        let http_addr = http_listener.local_addr().expect("http local addr");
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind WS");
        let ws_addr = ws_listener.local_addr().expect("ws local addr");

        let ws_base = format!("ws://{ws_addr}");
        let hits = Arc::new(WsHitCounters::default());
        let stop = Arc::new(Notify::new());

        let stop_http = Arc::clone(&stop);
        let http_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_http.notified() => break,
                    res = http_listener.accept() => {
                        let Ok((mut stream, _)) = res else { break; };
                        tokio::spawn(async move {
                            let mut buf = [0u8; 2048];
                            let _ = stream.read(&mut buf).await;
                            let html = "<!DOCTYPE html><html><head><title>Wave2 WS Lab</title></head><body>ok</body></html>";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                                html.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                            let _ = stream.shutdown().await;
                        });
                    }
                }
            }
        });

        let hits_ws = Arc::clone(&hits);
        let stop_ws = Arc::clone(&stop);
        let ws_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_ws.notified() => break,
                    res = ws_listener.accept() => {
                        let Ok((stream, _)) = res else { break; };
                        let hits_conn = Arc::clone(&hits_ws);
                        tokio::spawn(async move {
                            handle_ws_conn(stream, hits_conn).await;
                        });
                    }
                }
            }
        });

        Self {
            http_base: format!("http://{http_addr}"),
            ws_base,
            hits,
            stop,
            http_task,
            ws_task,
        }
    }

    fn page_url(&self) -> String {
        format!("{}/ws-page", self.http_base)
    }

    fn ws_url(&self, path: &str) -> String {
        format!("{}{}", self.ws_base, path)
    }

    async fn shutdown(self) {
        self.stop.notify_waiters();
        let _ = self.http_task.await;
        let _ = self.ws_task.await;
    }
}

async fn handle_ws_conn(stream: tokio::net::TcpStream, hits: Arc<WsHitCounters>) {
    let mut path = String::new();
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, PathCapture(&mut path)).await
    else {
        return;
    };

    if path.starts_with("/ws/blocked/allowed") {
        hits.allowed_ws.fetch_add(1, Ordering::SeqCst);
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Text(t) => {
                    let _ = ws.send(Message::Text(format!("allowed:{t}").into())).await;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    } else if path.starts_with("/ws/blocked") {
        hits.blocked_ws.fetch_add(1, Ordering::SeqCst);
        let _ = ws.close(None).await;
    } else if path.starts_with("/ws/delayed") {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = ws
            .send(Message::Text(r#"{"event":"push","tick":42}"#.into()))
            .await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let close = CloseFrame {
            code: 1000u16.into(),
            reason: "done".into(),
        };
        let _ = ws.close(Some(close)).await;
    } else if path.starts_with("/ws/flood") {
        for i in 0..(MAX_WS_CAPTURE_ENTRIES + 24) {
            let _ = ws.send(Message::Text(format!("flood-{i:04}").into())).await;
        }
        let _ = ws.close(None).await;
    } else {
        while let Some(Ok(msg)) = ws.next().await {
            match msg {
                Message::Text(t) => {
                    let _ = ws.send(Message::Text(format!("echo:{t}").into())).await;
                }
                Message::Binary(b) => {
                    let _ = ws.send(Message::Binary(b)).await;
                }
                Message::Close(cf) => {
                    let _ = ws.close(cf).await;
                    break;
                }
                _ => {}
            }
        }
    }
}

fn base_req(id: &str) -> CreateInstanceRequest {
    CreateInstanceRequest {
        instance_id: Some(id.to_string()),
        profile: Some(chrome_160_linux()),
        ..Default::default()
    }
}

#[tokio::test]
async fn ws_bidirectional_text_binary_filters_and_zero_footprint_stealth() {
    let server = WsTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "wave2-bidi";

    let mut req = base_req(id);
    req.network_rules = Some(NetworkRulesConfig {
        ws_capture_rules: vec![
            WsCaptureRule {
                id: "chat-text-only".to_string(),
                url_pattern: UrlPattern::Substring("/ws/chat".to_string()),
                direction: WsDirectionFilter::Both,
                payload_pattern: None,
                max_payload_bytes: 1024,
                include_binary: false,
            },
            WsCaptureRule {
                id: "bin-room".to_string(),
                url_pattern: UrlPattern::Regex(r"/ws/bin\?room=\w+".to_string()),
                direction: WsDirectionFilter::Both,
                payload_pattern: None,
                max_payload_bytes: 12,
                include_binary: true,
            },
            WsCaptureRule {
                id: "cmd-out".to_string(),
                url_pattern: UrlPattern::Substring("/ws/cmd".to_string()),
                direction: WsDirectionFilter::Outbound,
                payload_pattern: Some(UrlPattern::Substring("secret-cmd".to_string())),
                max_payload_bytes: 1024,
                include_binary: false,
            },
        ],
        ..Default::default()
    });

    mgr.create_instance(req).await.expect("create instance");
    mgr.navigate(id, &server.page_url(), 1)
        .await
        .expect("navigate /ws-page");

    let js = format!(
        r#"new Promise((resolve, reject) => {{
            const out = {{ chatMsgs: [], binBytes: [], binText: null, cmdMsgs: [] }};
            const done = {{ chat: false, bin: false, cmd: false }};
            const finish = () => {{ if (done.chat && done.bin && done.cmd) resolve(JSON.stringify(out)); }};

            const ws1 = new WebSocket({chat:?});
            ws1.binaryType = 'arraybuffer';
            ws1.onopen = () => {{ ws1.send('hello-chat'); ws1.send(new Uint8Array([1, 2, 3, 4])); }};
            ws1.onmessage = (e) => {{
                out.chatMsgs.push(typeof e.data === 'string' ? e.data : 'bin:' + e.data.byteLength);
                if (out.chatMsgs.length === 2) ws1.close(1000, 'chat-done');
            }};
            ws1.onclose = () => {{ done.chat = true; finish(); }};
            ws1.onerror = () => reject(new Error('ws1 error'));

            const ws2 = new WebSocket({bin:?});
            ws2.binaryType = 'arraybuffer';
            ws2.onopen = () => {{
                ws2.send(new Uint8Array([0x00, 0xFF, 0x10, 0xAB, 0x7F]));
                ws2.send('0123456789abcdef-long');
            }};
            ws2.onmessage = (e) => {{
                if (e.data instanceof ArrayBuffer) out.binBytes = Array.from(new Uint8Array(e.data));
                else out.binText = e.data;
                if (out.binBytes.length === 5 && out.binText !== null) ws2.close(1000, 'bin-done');
            }};
            ws2.onclose = () => {{ done.bin = true; finish(); }};
            ws2.onerror = () => reject(new Error('ws2 error'));

            const ws3 = new WebSocket({cmd:?});
            ws3.onopen = () => {{ ws3.send('noise-message'); ws3.send('run:secret-cmd:99'); }};
            ws3.onmessage = (e) => {{
                out.cmdMsgs.push(e.data);
                if (out.cmdMsgs.length === 2) ws3.close(1000, 'cmd-done');
            }};
            ws3.onclose = () => {{ done.cmd = true; finish(); }};
            ws3.onerror = () => reject(new Error('ws3 error'));
        }})"#,
        chat = server.ws_url("/ws/chat"),
        bin = server.ws_url("/ws/bin?room=alpha"),
        cmd = server.ws_url("/ws/cmd"),
    );

    let js_res = mgr
        .evaluate_with_options(id, &js, true, Some(Duration::from_secs(5)))
        .await
        .expect("WS JS exchange");
    let v: serde_json::Value = serde_json::from_str(&js_res).unwrap();
    assert_eq!(v["binBytes"], serde_json::json!([0, 255, 16, 171, 127]));
    assert_eq!(v["binText"], "echo:0123456789abcdef-long");

    // 1. include_binary = false excludes binary frames while keeping text + close.
    let chat_frames = mgr
        .get_captured_ws_frames(
            id,
            &WsCaptureQuery {
                rule_id: Some("chat-text-only".to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(chat_frames.iter().all(|f| f.opcode != WsOpcode::Binary));
    assert!(chat_frames.iter().any(|f| {
        f.direction == WsDirection::Outbound
            && f.opcode == WsOpcode::Text
            && f.payload_text.as_deref() == Some("hello-chat")
            && f.tab_id == "tab-1"
            && f.ws_id > 0
            && f.captured_at_ms > 0
    }));
    assert!(chat_frames.iter().any(|f| {
        f.direction == WsDirection::Inbound
            && f.opcode == WsOpcode::Text
            && f.payload_text.as_deref() == Some("echo:hello-chat")
    }));
    assert!(
        chat_frames
            .iter()
            .any(|f| f.opcode == WsOpcode::Close && f.direction == WsDirection::Outbound)
    );

    // 2. include_binary = true captures exact bytes + base64 + max_payload_bytes truncation.
    let bin_frames = mgr
        .get_captured_ws_frames(
            id,
            &WsCaptureQuery {
                rule_id: Some("bin-room".to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let out_bin = bin_frames
        .iter()
        .find(|f| f.direction == WsDirection::Outbound && f.opcode == WsOpcode::Binary)
        .expect("outbound binary");
    let in_bin = bin_frames
        .iter()
        .find(|f| f.direction == WsDirection::Inbound && f.opcode == WsOpcode::Binary)
        .expect("inbound binary");
    let expected = vec![0x00, 0xFF, 0x10, 0xAB, 0x7F];
    assert!(out_bin.seq < in_bin.seq);
    assert!(out_bin.is_binary && in_bin.is_binary && in_bin.payload_text.is_none());
    assert_eq!(out_bin.payload, expected);
    assert_eq!(in_bin.payload, expected);
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(in_bin.payload_base64.as_deref().unwrap())
            .unwrap(),
        expected
    );
    let trunc = bin_frames
        .iter()
        .find(|f| f.direction == WsDirection::Outbound && f.opcode == WsOpcode::Text)
        .expect("truncated text");
    assert!(trunc.payload_truncated);
    assert_eq!(trunc.payload_text.as_deref(), Some("0123456789ab"));

    // 3. Outbound payload_pattern captures only the matching command frame.
    let cmd_frames = mgr
        .get_captured_ws_frames(
            id,
            &WsCaptureQuery {
                rule_id: Some("cmd-out".to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cmd_frames.len(), 1);
    assert_eq!(cmd_frames[0].direction, WsDirection::Outbound);
    assert_eq!(
        cmd_frames[0].payload_text.as_deref(),
        Some("run:secret-cmd:99")
    );

    // 4. Query filters (ws_id + direction + drain).
    let bin_ws_id = out_bin.ws_id;
    let drained = mgr
        .get_captured_ws_frames(
            id,
            &WsCaptureQuery {
                ws_id: Some(bin_ws_id),
                direction: Some(WsDirectionFilter::Inbound),
                drain: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!drained.is_empty());
    assert!(
        drained
            .iter()
            .all(|f| f.ws_id == bin_ws_id && f.direction == WsDirection::Inbound)
    );
    assert!(
        mgr.get_captured_ws_frames(
            id,
            &WsCaptureQuery {
                ws_id: Some(bin_ws_id),
                direction: Some(WsDirectionFilter::Inbound),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .is_empty()
    );

    // 5. Zero-footprint stealth check with WS capture active.
    let stealth = mgr
        .evaluate(
            id,
            r#"JSON.stringify({
                leaked: Reflect.ownKeys(window).filter(k => /chromia|__bo_|ws_capture|interceptor|bandwidth|network_rule/i.test(String(k))).map(String),
                windowSyms: Object.getOwnPropertySymbols(window).length,
                wsCtorNative: Function.prototype.toString.call(WebSocket).includes('[native code]'),
                wsSendNative: Function.prototype.toString.call(WebSocket.prototype.send).includes('[native code]'),
                wsCloseNative: Function.prototype.toString.call(WebSocket.prototype.close).includes('[native code]'),
                wsSyms: Object.getOwnPropertySymbols(WebSocket).length,
                wsSendSyms: Object.getOwnPropertySymbols(WebSocket.prototype.send).length,
                wsProtoExtraSyms: Object.getOwnPropertySymbols(WebSocket.prototype).filter(s => s !== Symbol.toStringTag).length
            })"#,
        )
        .await
        .unwrap();
    let st: serde_json::Value = serde_json::from_str(&stealth).unwrap();
    assert_eq!(st["leaked"], serde_json::json!([]), "stealth={stealth}");
    assert_eq!(st["windowSyms"], 0, "stealth={stealth}");
    assert_eq!(st["wsCtorNative"], true);
    assert_eq!(st["wsSendNative"], true);
    assert_eq!(st["wsCloseNative"], true);
    assert_eq!(st["wsSyms"], 0);
    assert_eq!(st["wsSendSyms"], 0);
    assert_eq!(st["wsProtoExtraSyms"], 0);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn ws_fifo_eviction_and_wait_for_ws_frame_race_free_and_timeout() {
    let server = WsTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "wave2-fifo-wait";

    let mut req = base_req(id);
    req.network_rules = Some(NetworkRulesConfig {
        ws_capture_rules: vec![WsCaptureRule {
            id: "flood".to_string(),
            url_pattern: UrlPattern::Substring("/ws/flood".to_string()),
            direction: WsDirectionFilter::Inbound,
            payload_pattern: None,
            max_payload_bytes: 1024,
            include_binary: false,
        }],
        ..Default::default()
    });
    mgr.create_instance(req).await.expect("create instance");
    mgr.navigate(id, &server.page_url(), 1)
        .await
        .expect("navigate");

    let flood_js = format!(
        "new Promise((r, j) => {{ let n = 0; const w = new WebSocket({url:?}); w.onmessage = () => n++; w.onclose = () => r(String(n)); w.onerror = () => j(new Error('err')); }})",
        url = server.ws_url("/ws/flood"),
    );
    let count_str = mgr
        .evaluate_with_options(id, &flood_js, true, Some(Duration::from_secs(5)))
        .await
        .expect("flood WS");
    assert_eq!(
        count_str.parse::<usize>().unwrap(),
        MAX_WS_CAPTURE_ENTRIES + 24
    );

    let retained = mgr
        .get_captured_ws_frames(id, &WsCaptureQuery::default())
        .await
        .unwrap();
    assert_eq!(retained.len(), MAX_WS_CAPTURE_ENTRIES);
    assert!(retained[0].seq > 24);

    // Clear persistent rules and test race-free ephemeral wait_for_ws_frame.
    mgr.set_network_rules(id, NetworkRulesConfig::default())
        .await
        .expect("clear rules");
    let after_seq = retained.last().unwrap().seq;

    let mgr_wait = mgr.clone();
    let waiter = tokio::spawn(async move {
        mgr_wait
            .wait_for_ws_frame(
                id,
                WaitForWsFrameOptions {
                    url_pattern: Some(UrlPattern::Glob("*/ws/delayed".to_string())),
                    direction: Some(WsDirectionFilter::Inbound),
                    payload_pattern: Some(UrlPattern::Regex(r#""tick":42"#.to_string())),
                    since_seq: Some(after_seq),
                    timeout_ms: Some(4_000),
                    ..Default::default()
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    let delayed_js = format!(
        "new Promise((r, j) => {{ let g = ''; const w = new WebSocket({url:?}); w.onmessage = e => {{ g = e.data; }}; w.onclose = () => r(g); w.onerror = () => j(new Error('err')); }})",
        url = server.ws_url("/ws/delayed"),
    );
    let delayed_res = mgr
        .evaluate_with_options(id, &delayed_js, true, Some(Duration::from_secs(5)))
        .await
        .expect("delayed WS");
    assert!(delayed_res.contains("\"tick\":42"));

    let waited = waiter.await.unwrap().expect("ephemeral wait_for_ws_frame");
    assert_eq!(waited.direction, WsDirection::Inbound);
    assert_eq!(waited.opcode, WsOpcode::Text);
    assert_eq!(waited.tab_id, "tab-1");
    assert!(
        waited
            .payload_text
            .as_deref()
            .unwrap_or("")
            .contains("\"tick\":42")
    );

    // Unmatched wait_for_ws_frame returns WaitTimeout and keeps Page alive.
    let timeout_err = mgr
        .wait_for_ws_frame(
            id,
            WaitForWsFrameOptions {
                url_pattern: Some(UrlPattern::Substring("/ws/never".to_string())),
                timeout_ms: Some(120),
                ..Default::default()
            },
        )
        .await
        .expect_err("must time out");
    assert!(matches!(timeout_err, HostError::WaitTimeout(_)));
    assert_eq!(
        mgr.evaluate(id, "document.title").await.unwrap(),
        "Wave2 WS Lab"
    );

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn ws_policy_blocking_allow_override_and_bandwidth_meter() {
    let server = WsTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "wave2-policy";

    let mut req = base_req(id);
    req.network_rules = Some(NetworkRulesConfig {
        policy: NetworkPolicy {
            block_url_patterns: vec![UrlPattern::Substring("/ws/blocked".to_string())],
            allow_url_patterns: vec![UrlPattern::Substring("/ws/blocked/allowed".to_string())],
            ..Default::default()
        },
        ..Default::default()
    });
    mgr.create_instance(req).await.expect("create instance");
    mgr.navigate(id, &server.page_url(), 1)
        .await
        .expect("navigate");

    let bw_before = mgr.bandwidth_stats(id).await.unwrap();
    let js = format!(
        r#"new Promise((resolve) => {{
            const out = {{ blockedErr: false, blockedCode: 0, allowedMsg: '' }};
            let done = 0;
            const check = () => {{ if (++done === 2) resolve(JSON.stringify(out)); }};
            const wsB = new WebSocket({blocked:?});
            wsB.onerror = () => {{ out.blockedErr = true; }};
            wsB.onclose = (e) => {{ out.blockedCode = e.code; check(); }};
            const wsA = new WebSocket({allowed:?});
            wsA.onopen = () => wsA.send('ping-allowed-payload');
            wsA.onmessage = (e) => {{ out.allowedMsg = e.data; wsA.close(1000, 'ok'); }};
            wsA.onclose = () => check();
        }})"#,
        blocked = server.ws_url("/ws/blocked"),
        allowed = server.ws_url("/ws/blocked/allowed"),
    );

    let res_raw = mgr
        .evaluate_with_options(id, &js, true, Some(Duration::from_secs(5)))
        .await
        .expect("policy WS test");
    let res: serde_json::Value = serde_json::from_str(&res_raw).unwrap();
    assert_eq!(res["blockedErr"], true);
    assert_eq!(res["blockedCode"], 1006);
    assert_eq!(res["allowedMsg"], "allowed:ping-allowed-payload");
    assert_eq!(server.hits.blocked_ws.load(Ordering::SeqCst), 0);
    assert_eq!(server.hits.allowed_ws.load(Ordering::SeqCst), 1);

    let bw_after = mgr.bandwidth_stats(id).await.unwrap();
    assert!(bw_after.requests_blocked > bw_before.requests_blocked);
    assert!(bw_after.bytes_tx > bw_before.bytes_tx);
    assert!(bw_after.bytes_rx > bw_before.bytes_rx);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn wait_for_ws_frame_cancels_promptly_on_destroy_instance() {
    let mgr = InstanceManager::new(4);
    let id = "wave2-cancel";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");

    let mgr_wait = mgr.clone();
    let wait_task = tokio::spawn(async move {
        mgr_wait
            .wait_for_ws_frame(
                id,
                WaitForWsFrameOptions {
                    url_pattern: Some(UrlPattern::Substring("/ws/never".to_string())),
                    timeout_ms: Some(30_000),
                    ..Default::default()
                },
            )
            .await
    });

    tokio::time::sleep(Duration::from_millis(60)).await;
    let t0 = Instant::now();
    mgr.destroy_instance(id, false)
        .await
        .expect("destroy_instance");
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert!(matches!(
        wait_task.await.unwrap(),
        Err(HostError::Cancelled)
    ));
}
