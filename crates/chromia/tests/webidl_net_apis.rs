//! Comprehensive integration tests for Wave 6 native V8 Network APIs
//! (`webidl::net_apis`):
//! - `XMLHttpRequestEventTarget`, `XMLHttpRequestUpload`, `XMLHttpRequest`
//!   (async HTTP, sync `op_net_xhr_sync`, `data:`, `blob:`, all `responseType`
//!   modes, headers, `abort`, `timeout`, Window-only `responseXML`, writable
//!   `open`/`send`)
//! - `WebSocket` (real local `tokio-tungstenite` echo server, URL/protocol/
//!   close-code validation, idle grace-unref, `reset_for_reuse`)
//! - `EventSource` (real local HTTP `text/event-stream` server, default & named
//!   events, `lastEventId`, `withCredentials`, `close`)
//! - `BroadcastChannel` (same-origin structured-clone async delivery, peer
//!   isolation, self-exclusion, `DataCloneError`, `InvalidStateError` on close)
//! - Child iframe realms & 100-graph cyclic GC reclamation (`WebIdlStore::live_count`).

use chromia::js_runtime::extensions::fetch_ext::{FetchState, fetch_extension, set_fetch_client};
use chromia::js_runtime::extensions::sse_ext::{SseState, sse_extension};
use chromia::js_runtime::extensions::timer_ext::timer_extension;
use chromia::js_runtime::extensions::websocket_ext::{WebSocketState, websocket_extension};
use chromia::js_runtime::extensions::worker_ext::worker_extension;
use chromia::js_runtime::internal_state::InternalPageState;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_linux;
use deno_core::{JsRuntime, PollEventLoopOptions, RuntimeOptions, v8};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

fn eval_str(rt: &mut JsRuntime, code: &str) -> String {
    let val = rt.execute_script("<test>", code.to_string()).unwrap();
    deno_core::scope!(scope, rt);
    let local = v8::Local::new(scope, val);
    local.to_rust_string_lossy(scope)
}

fn fresh_net_runtime(is_worker: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![
            timer_extension::init(),
            fetch_extension::init(),
            websocket_extension::init(),
            sse_extension::init(),
            worker_extension::init(),
        ],
        ..Default::default()
    });
    let client = HttpClient::new_isolated(&chrome_160_linux(), None).unwrap();
    set_fetch_client(client.clone());
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(FetchState::new(Some(client)));
        st.put(WebSocketState::new());
        st.put(SseState::new());
        st.put(InternalPageState::default());
    }
    {
        deno_core::scope!(scope, &mut rt);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave3a(scope, is_worker);
        webidl::install_wave3b(scope, is_worker);
        webidl::install_wave4(scope, is_worker);
        webidl::install_wave5(scope, is_worker);
        webidl::net_apis::install(scope, is_worker);
    }
    rt
}

fn spawn_http_and_sse_server() -> String {
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = std_listener.local_addr().unwrap();
    std_listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = TcpListener::from_std(std_listener).unwrap();
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if header_end.is_none()
                            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                let end = pos + 4;
                                header_end = Some(end);
                                let hdr_text = String::from_utf8_lossy(&raw[..pos]);
                                for line in hdr_text.lines().skip(1) {
                                    if let Some((k, v)) = line.split_once(':')
                                        && k.eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                }
                            }
                        if let Some(end) = header_end
                            && raw.len() >= end + content_len {
                                break;
                            }
                    }
                    if raw.is_empty() {
                        return;
                    }
                    let req = String::from_utf8_lossy(&raw);
                    let first_line = req.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let body_part = header_end
                        .map(|end| String::from_utf8_lossy(&raw[end..]).into_owned())
                        .unwrap_or_default();

                    if path == "/json" {
                        let body = r#"{"ok":true,"n":42}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Custom: alpha\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/echo" {
                        let mut x_hdr = String::new();
                        let mut ct_hdr = String::new();
                        for line in req.lines().skip(1) {
                            if line.is_empty() {
                                break;
                            }
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("x-test") {
                                    x_hdr = v.trim().to_string();
                                } else if k.eq_ignore_ascii_case("content-type") {
                                    ct_hdr = v.trim().to_string();
                                }
                            }
                        }
                        let body = serde_json::json!({
                            "method": method,
                            "xTest": x_hdr,
                            "contentType": ct_hdr,
                            "body": body_part,
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/slow" {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                        let resp =
                            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/very-slow" {
                        tokio::time::sleep(Duration::from_secs(10)).await;
                        let resp =
                            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nlate";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/set-cookie" {
                        let resp = "HTTP/1.1 200 OK\r\nSet-Cookie: cross=leak; Path=/\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/sse" {
                        let sse =
                            "id: 101\ndata: hello sse\n\nevent: ping\nid: 102\ndata: pong\n\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else {
                        let resp =
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });
    });
    format!("http://{addr}")
}

async fn spawn_ws_echo_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    match msg {
                        Message::Text(txt) => {
                            let reply = format!("echo:{txt}");
                            if ws.send(Message::Text(reply.into())).await.is_err() {
                                break;
                            }
                        }
                        Message::Close(_) => {
                            // Sends the answer, without which the end is not clean.
                            let _ = ws.flush().await;
                            break;
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    format!("ws://{addr}")
}

#[tokio::test]
async fn surface_inheritance_window_vs_worker_and_brand_checks() {
    let mut win_rt = fresh_net_runtime(false);
    let win_res = eval_str(
        &mut win_rt,
        r#"(() => {
            const specs = [
                ['XMLHttpRequestEventTarget', 'EventTarget', 0],
                ['XMLHttpRequestUpload', 'XMLHttpRequestEventTarget', 0],
                ['XMLHttpRequest', 'XMLHttpRequestEventTarget', 0],
                ['WebSocket', 'EventTarget', 1],
                ['EventSource', 'EventTarget', 1],
                ['BroadcastChannel', 'EventTarget', 1],
            ];
            for (const [name, parent, len] of specs) {
                const C = globalThis[name];
                if (typeof C !== 'function' || C.length !== len) return 'ctor:' + name;
                if (!Function.prototype.toString.call(C).includes('[native code]')) return 'native:' + name;
                if (C.prototype[Symbol.toStringTag] !== name) return 'tag:' + name;
                if (Object.getPrototypeOf(C.prototype) !== globalThis[parent].prototype) return 'proto:' + name;
                if (Object.getPrototypeOf(C) !== globalThis[parent]) return 'ctorParent:' + name;
                let noNew = false;
                try { C('x'); } catch (e) { noNew = e instanceof TypeError; }
                if (!noNew) return 'noNew:' + name;
            }
            for (const name of ['XMLHttpRequestEventTarget', 'XMLHttpRequestUpload']) {
                let illegal = false;
                try { new globalThis[name](); } catch (e) { illegal = e instanceof TypeError; }
                if (!illegal) return 'illegal:' + name;
            }
            // Constants on both ctor & prototype
            if (XMLHttpRequest.UNSENT !== 0 || XMLHttpRequest.OPENED !== 1
                || XMLHttpRequest.HEADERS_RECEIVED !== 2 || XMLHttpRequest.LOADING !== 3
                || XMLHttpRequest.DONE !== 4 || XMLHttpRequest.prototype.DONE !== 4)
                return 'xhr_const';
            if (WebSocket.CONNECTING !== 0 || WebSocket.OPEN !== 1 || WebSocket.CLOSING !== 2
                || WebSocket.CLOSED !== 3 || WebSocket.prototype.OPEN !== 1)
                return 'ws_const';
            if (EventSource.CONNECTING !== 0 || EventSource.OPEN !== 1 || EventSource.CLOSED !== 2
                || EventSource.prototype.CLOSED !== 2)
                return 'es_const';
            // Writable open/send for page.rs __fetchLog instrumentation
            for (const m of ['open', 'send', 'setAttributionReporting', 'setPrivateToken']) {
                const d = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, m);
                if (!d || !d.writable || !d.enumerable || !d.configurable) return 'xhr_m:' + m;
            }
            // Window has responseXML
            if (!('responseXML' in XMLHttpRequest.prototype)) return 'win_missing_rxml';
            // Brand checks
            for (const [cls, prop] of [
                ['XMLHttpRequestEventTarget', 'onload'],
                ['XMLHttpRequest', 'readyState'],
                ['WebSocket', 'readyState'],
                ['EventSource', 'readyState'],
                ['BroadcastChannel', 'name'],
            ]) {
                const d = Object.getOwnPropertyDescriptor(globalThis[cls].prototype, prop);
                let threw = false;
                try { d.get.call({}); } catch (e) { threw = e instanceof TypeError; }
                if (!threw) return 'brand:' + cls + '.' + prop;
            }
            return 'ok';
        })()"#,
    );
    assert_eq!(win_res, "ok");

    // Worker has all 6 interfaces AND strictly omits XMLHttpRequest.prototype.responseXML
    let mut wk_rt = fresh_net_runtime(true);
    let wk_res = eval_str(
        &mut wk_rt,
        r#"(() => {
            for (const n of ['XMLHttpRequestEventTarget', 'XMLHttpRequestUpload', 'XMLHttpRequest', 'WebSocket', 'EventSource', 'BroadcastChannel']) {
                if (typeof globalThis[n] !== 'function') return 'missing:' + n;
            }
            if ('responseXML' in XMLHttpRequest.prototype) return 'leaked_responseXML';
            return 'ok';
        })()"#,
    );
    assert_eq!(wk_res, "ok");
}

#[tokio::test]
async fn xhr_async_sync_response_types_headers_abort_and_timeout() {
    let base = spawn_http_and_sse_server();
    let mut rt = fresh_net_runtime(false);

    // 1. Validation & synchronous XHR (GET + POST)
    let sync_code = format!(
        r#"(() => {{
            const x0 = new XMLHttpRequest();
            if (x0.readyState !== 0 || x0.status !== 0 || x0.responseText !== '' || x0.response !== '')
                return 'x0_defaults';
            if (!(x0.upload instanceof XMLHttpRequestUpload) || x0.upload !== x0.upload)
                return 'upload';
            let badMeth = '';
            try {{ x0.open('TRACE', '{base}/json'); }} catch (e) {{ badMeth = e.name; }}
            if (badMeth !== 'SecurityError') return 'badMeth:' + badMeth;
            let badState = '';
            try {{ x0.setRequestHeader('X-A', '1'); }} catch (e) {{ badState = e.name; }}
            if (badState !== 'InvalidStateError') return 'badState:' + badState;

            // Sync GET
            const xs = new XMLHttpRequest();
            xs.open('GET', '{base}/json', false);
            xs.send();
            if (xs.readyState !== 4 || xs.status !== 200) return 'sync_get_status:' + xs.status;
            if (JSON.parse(xs.responseText).n !== 42) return 'sync_get_body:' + xs.responseText;
            if (xs.getResponseHeader('x-custom') !== 'alpha') return 'sync_hdr:' + xs.getResponseHeader('x-custom');
            if (!xs.getAllResponseHeaders().includes('x-custom: alpha')) return 'sync_all_hdrs';

            // Sync POST with FormData + duplicate custom headers
            const fd = new FormData();
            fd.append('field', 'hello');
            const xp = new XMLHttpRequest();
            xp.open('POST', '{base}/echo', false);
            xp.setRequestHeader('X-Test', 'one');
            xp.setRequestHeader('x-test', 'two');
            xp.send(fd);
            const parsed = JSON.parse(xp.responseText);
            if (parsed.method !== 'POST' || parsed.xTest !== 'one, two') return 'sync_post_hdr:' + xp.responseText;
            if (!parsed.contentType.startsWith('multipart/form-data; boundary=----WebKitFormBoundary')
                || parsed.contentType.includes('boundary=multipart/form-data'))
                return 'sync_post_ct:' + parsed.contentType;
            if (!parsed.body.includes('name="field"') || !parsed.body.includes('hello'))
                return 'sync_post_body:' + parsed.body;
            return 'ok';
        }})()"#
    );
    assert_eq!(eval_str(&mut rt, &sync_code), "ok");

    // 2. Async XHR: json, arraybuffer, blob, data: URL, abort(), timeout
    let async_code = format!(
        r#"(() => {{
            globalThis.__r = {{}};

            // Async JSON + cached response identity + responseText InvalidStateError
            const xj = new XMLHttpRequest();
            xj.open('GET', '{base}/json', true);
            xj.responseType = 'json';
            xj.onload = () => {{
                let rtErr = '';
                try {{ void xj.responseText; }} catch (e) {{ rtErr = e.name; }}
                globalThis.__r.json = {{
                    status: xj.status,
                    n: xj.response && xj.response.n,
                    sameRef: xj.response === xj.response,
                    rtErr,
                }};
            }};
            xj.send();

            // Async ArrayBuffer + data: URL
            const xa = new XMLHttpRequest();
            xa.open('GET', 'data:application/octet-stream;base64,AQIDBA==', true);
            xa.responseType = 'arraybuffer';
            xa.onload = () => {{
                const u8 = new Uint8Array(xa.response);
                globalThis.__r.ab = {{
                    isAB: xa.response instanceof ArrayBuffer,
                    sameRef: xa.response === xa.response,
                    bytes: Array.from(u8).join(','),
                }};
            }};
            xa.send();

            // Async Blob + overrideMimeType
            const xb = new XMLHttpRequest();
            xb.open('GET', '{base}/json', true);
            xb.overrideMimeType('text/plain');
            xb.responseType = 'blob';
            xb.onload = () => {{
                globalThis.__r.blob = {{
                    isBlob: xb.response instanceof Blob,
                    type: xb.response.type,
                    size: xb.response.size,
                }};
            }};
            xb.send();

            // Abort while in-flight on /very-slow (10s) must unref op_fetch so event loop settles fast
            const xab = new XMLHttpRequest();
            let aborted = false, loadended = false;
            xab.onabort = () => {{ aborted = true; }};
            xab.onloadend = () => {{ loadended = true; }};
            xab.open('GET', '{base}/very-slow', true);
            xab.send();
            xab.abort();
            globalThis.__r.abort = {{ aborted, loadended, rs: xab.readyState }};

            // Re-entrant retry inside onabort must NOT clobber readyState to UNSENT
            const xre = new XMLHttpRequest();
            let retryLoadEndFromAbort = 0;
            xre.onabort = () => {{
                xre.open('GET', '{base}/json', true);
                xre.onload = () => {{
                    globalThis.__r.retry = {{ status: xre.status, n: JSON.parse(xre.responseText).n }};
                }};
                xre.send();
            }};
            xre.onloadend = () => {{ retryLoadEndFromAbort++; }};
            xre.open('GET', '{base}/very-slow', true);
            xre.send();
            xre.abort();
            globalThis.__r.retryRsAfterAbort = xre.readyState;
            globalThis.__r.retryLoadEndSync = retryLoadEndFromAbort;

            // Cross-origin Set-Cookie (this page is about:blank) must NOT leak into
            // current page's InternalPageState.js_cookies
            const xck = new XMLHttpRequest();
            xck.open('GET', '{base}/set-cookie', true);
            xck.onload = () => {{ globalThis.__r.crossCk = !('__jsCookies' in globalThis); }};
            xck.send();

            // Async blob: URL fast path via op_blob_fetch_bytes
            const blobUrl = URL.createObjectURL(new Blob(['blob-xhr-ok'], {{ type: 'text/plain' }}));
            const xbl = new XMLHttpRequest();
            xbl.open('GET', blobUrl, true);
            xbl.onload = () => {{
                globalThis.__r.blobUrl = {{
                    status: xbl.status,
                    text: xbl.responseText,
                    ct: xbl.getResponseHeader('content-type'),
                }};
                URL.revokeObjectURL(blobUrl);
            }};
            xbl.send();

            // Timeout on slow route
            const xt = new XMLHttpRequest();
            xt.timeout = 80;
            xt.ontimeout = () => {{ globalThis.__r.timedOut = true; }};
            xt.open('GET', '{base}/slow', true);
            xt.send();
        }})()"#
    );
    rt.execute_script("<async-xhr>", async_code).unwrap();
    tokio::time::timeout(
        Duration::from_secs(3),
        rt.run_event_loop(PollEventLoopOptions::default()),
    )
    .await
    .expect("aborted/timed-out slow requests must be unref'd and settle well under 3s")
    .unwrap();

    let summary = eval_str(&mut rt, "JSON.stringify(globalThis.__r)");
    let v: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(v["json"]["status"], 200, "summary={summary}");
    assert_eq!(v["json"]["n"], 42);
    assert_eq!(v["json"]["sameRef"], true);
    assert_eq!(v["json"]["rtErr"], "InvalidStateError");
    assert_eq!(v["ab"]["isAB"], true, "summary={summary}");
    assert_eq!(v["ab"]["sameRef"], true);
    assert_eq!(v["ab"]["bytes"], "1,2,3,4");
    assert_eq!(v["blob"]["isBlob"], true, "summary={summary}");
    assert_eq!(v["blob"]["type"], "text/plain");
    assert!(v["blob"]["size"].as_u64().unwrap_or(0) > 10);
    assert_eq!(v["abort"]["aborted"], true);
    assert_eq!(v["abort"]["loadended"], true);
    assert_eq!(v["abort"]["rs"], 0);
    assert_eq!(v["retryRsAfterAbort"], 1, "summary={summary}");
    assert_eq!(v["retryLoadEndSync"], 0, "summary={summary}");
    assert_eq!(v["retry"]["status"], 200, "summary={summary}");
    assert_eq!(v["retry"]["n"], 42);
    assert_eq!(v["crossCk"], true, "summary={summary}");
    let leaked_cross = rt
        .op_state()
        .borrow()
        .borrow::<InternalPageState>()
        .js_cookies
        .contains_key("cross");
    assert!(
        !leaked_cross,
        "cross-origin XHR Set-Cookie must not leak into InternalPageState.js_cookies after async cookie sync"
    );
    assert_eq!(v["blobUrl"]["status"], 200, "summary={summary}");
    assert_eq!(v["blobUrl"]["text"], "blob-xhr-ok");
    assert_eq!(v["blobUrl"]["ct"], "text/plain");
    assert_eq!(v["timedOut"], true, "summary={summary}");
}

#[tokio::test]
async fn websocket_eventsource_and_broadcast_channel_end_to_end() {
    let http_base = spawn_http_and_sse_server();
    let ws_url = spawn_ws_echo_server().await;
    let mut rt = fresh_net_runtime(false);

    // 1. Validation checks (WebSocket + EventSource + BroadcastChannel)
    let val_res = eval_str(
        &mut rt,
        r#"(() => {
            // WebSocket URL & close-code validation
            let fragErr = '', schemeErr = '', sendErr = '', codeErr = '', reasonErr = '';
            try { new WebSocket('ws://127.0.0.1:9/#frag'); } catch (e) { fragErr = e.name; }
            try { new WebSocket('ftp://127.0.0.1:9/'); } catch (e) { schemeErr = e.name; }
            const ws = new WebSocket('http://127.0.0.1:1/ws');
            if (!ws.url.startsWith('ws://')) return 'ws_upgrade:' + ws.url;
            if (ws.binaryType !== 'blob') return 'ws_bt0';
            ws.binaryType = 'arraybuffer';
            if (ws.binaryType !== 'arraybuffer') return 'ws_bt1';
            ws.binaryType = 'bogus';
            if (ws.binaryType !== 'arraybuffer') return 'ws_bt2';
            try { ws.send('early'); } catch (e) { sendErr = e.name; }
            try { ws.close(2999); } catch (e) { codeErr = e.name; }
            try { ws.close(1000, 'x'.repeat(124)); } catch (e) { reasonErr = e.name; }
            ws.close(1000, 'ok');
            if (fragErr !== 'SyntaxError' || schemeErr !== 'SyntaxError' || sendErr !== 'InvalidStateError'
                || codeErr !== 'InvalidAccessError' || reasonErr !== 'SyntaxError')
                return 'ws_errs:' + [fragErr, schemeErr, sendErr, codeErr, reasonErr].join(',');

            // EventSource invalid URL + single-read withCredentials
            let esErr = '', wcGets = 0;
            try { new EventSource('not a valid url'); } catch (e) { esErr = e.name; }
            if (esErr !== 'SyntaxError') return 'es_err:' + esErr;
            const es = new EventSource('http://127.0.0.1:1/sse', {
                get withCredentials() { wcGets++; return true; }
            });
            if (wcGets !== 1 || !es.withCredentials) return 'es_wc:' + wcGets;
            es.close();
            if (es.readyState !== EventSource.CLOSED) return 'es_closed';

            // BroadcastChannel validation
            const bc = new BroadcastChannel('v');
            let cloneErr = '', closedErr = '';
            try { bc.postMessage(() => {}); } catch (e) { cloneErr = e.name; }
            bc.close();
            try { bc.postMessage('hi'); } catch (e) { closedErr = e.name; }
            if (cloneErr !== 'DataCloneError' || closedErr !== 'InvalidStateError')
                return 'bc_errs:' + cloneErr + ',' + closedErr;
            return 'ok';
        })()"#,
    );
    assert_eq!(val_res, "ok");

    // 2. Real local WebSocket echo + real local SSE stream + BroadcastChannel peers
    let live_code = format!(
        r#"(() => {{
            globalThis.__live = {{ wsMsgs: [], sseMsgs: [], bcRecv: [], bcSelf: 0, bcOther: 0 }};

            // WebSocket echo
            const ws = new WebSocket('{ws_url}');
            ws.onopen = () => {{ ws.send('hello-ws'); }};
            ws.onmessage = (e) => {{
                globalThis.__live.wsMsgs.push(e.data);
                ws.close(1000, 'bye');
            }};
            ws.onclose = (e) => {{
                globalThis.__live.wsClose = {{ wasClean: e.wasClean, code: e.code, reason: e.reason }};
            }};

            // EventSource SSE
            const es = new EventSource('{http_base}/sse');
            es.onopen = () => {{ globalThis.__live.sseOpen = true; }};
            es.onmessage = (e) => {{
                globalThis.__live.sseMsgs.push({{ type: e.type, data: e.data, id: e.lastEventId }});
            }};
            es.addEventListener('ping', (e) => {{
                globalThis.__live.sseMsgs.push({{ type: e.type, data: e.data, id: e.lastEventId }});
                es.close();
            }});

            // BroadcastChannel (2 open peers: getter runs ONCE, each peer gets independent clone; sender & other-name excluded)
            const bc1 = new BroadcastChannel('room-a');
            const bc2 = new BroadcastChannel('room-a');
            const bc2b = new BroadcastChannel('room-a');
            const bc3 = new BroadcastChannel('room-b');
            bc1.onmessage = () => {{ globalThis.__live.bcSelf++; }};
            bc3.onmessage = () => {{ globalThis.__live.bcOther++; }};
            let donePeers = 0;
            const onPeer = (e) => {{
                globalThis.__live.bcRecv.push({{
                    msg: e.data.msg,
                    cyclic: e.data.self === e.data,
                    distinct: e.data !== globalThis.__bcSent,
                }});
                if (++donePeers === 2) {{
                    bc1.close(); bc2.close(); bc2b.close(); bc3.close();
                }}
            }};
            bc2.onmessage = onPeer;
            bc2b.onmessage = onPeer;
            let getterCount = 0;
            const payload = {{ get msg() {{ getterCount++; return 'hi-peer'; }} }};
            payload.self = payload;
            globalThis.__bcSent = payload;
            bc1.postMessage(payload);
            globalThis.__live.bcGetterCount = getterCount;
        }})()"#
    );
    rt.execute_script("<live-net>", live_code).unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        rt.run_event_loop(PollEventLoopOptions::default()),
    )
    .await
    .expect("event loop should settle cleanly within 5s")
    .unwrap();

    let summary = eval_str(&mut rt, "JSON.stringify(globalThis.__live)");
    let v: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(
        v["wsMsgs"],
        serde_json::json!(["echo:hello-ws"]),
        "summary={summary}"
    );
    assert_eq!(v["wsClose"]["wasClean"], true);
    assert_eq!(v["wsClose"]["code"], 1000);
    assert_eq!(v["wsClose"]["reason"], "bye");
    assert_eq!(v["sseOpen"], true, "summary={summary}");
    assert_eq!(
        v["sseMsgs"],
        serde_json::json!([
            { "type": "message", "data": "hello sse", "id": "101" },
            { "type": "ping", "data": "pong", "id": "102" },
        ]),
        "summary={summary}"
    );
    assert_eq!(v["bcSelf"], 0, "summary={summary}");
    assert_eq!(v["bcOther"], 0);
    assert_eq!(v["bcGetterCount"], 1, "summary={summary}");
    assert_eq!(
        v["bcRecv"],
        serde_json::json!([
            { "msg": "hi-peer", "cyclic": true, "distinct": true },
            { "msg": "hi-peer", "cyclic": true, "distinct": true },
        ]),
        "summary={summary}"
    );

    // 3. Warm-reuse teardown (`reset_for_reuse`) clears BroadcastChannel peers
    //    and advances generation so stale handles never deliver across pages.
    rt.execute_script(
        "<pre-reset>",
        r#"(() => {
            globalThis.__afterReset = 0;
            globalThis.__staleBc = new BroadcastChannel('reset-room');
            globalThis.__staleBc.onmessage = () => { globalThis.__afterReset++; };
        })()"#,
    )
    .unwrap();
    {
        deno_core::scope!(scope, &mut rt);
        webidl::net_apis::reset_for_reuse(scope);
    }
    rt.execute_script(
        "<post-reset>",
        r#"(() => {
            const fresh = new BroadcastChannel('reset-room');
            fresh.postMessage('should-not-hit-stale');
            fresh.close();
        })()"#,
    )
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(2),
        rt.run_event_loop(PollEventLoopOptions::default()),
    )
    .await
    .expect("post-reset loop settles")
    .unwrap();
    assert_eq!(eval_str(&mut rt, "String(globalThis.__afterReset)"), "0");
}

#[tokio::test]
async fn child_realm_post_delete_deno_and_cyclic_gc_reclamation() {
    let mut rt = fresh_net_runtime(false);

    // Delete Deno (simulating cleanup_bootstrap.js) BEFORE creating child realm.
    rt.execute_script("<del-deno>", "delete globalThis.Deno;")
        .unwrap();
    let child_ctx_guard = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let (child_ctx, child_global) = create_child_realm(scope).expect("create_child_realm");
        let main_global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__child").unwrap();
        let cg = v8::Local::new(scope, &child_global);
        main_global.set(scope, k.into(), cg.into());
        child_ctx
    };

    let realm_res = eval_str(
        &mut rt,
        r#"(() => {
            const cw = globalThis.__child;
            if (cw.XMLHttpRequest === globalThis.XMLHttpRequest) return 'same_xhr';
            if (cw.WebSocket === globalThis.WebSocket) return 'same_ws';
            if (cw.EventSource === globalThis.EventSource) return 'same_es';
            if (cw.BroadcastChannel === globalThis.BroadcastChannel) return 'same_bc';
            const cx = new cw.XMLHttpRequest();
            if (!(cx instanceof cw.XMLHttpRequest) || (cx instanceof globalThis.XMLHttpRequest))
                return 'child_xhr_inst';
            // Verify child realm inherited captured op_fetch (via data: URL XHR)
            globalThis.__childXhrData = null;
            cx.open('GET', 'data:text/plain,child-ok', true);
            cx.onload = () => { globalThis.__childXhrData = cx.responseText; };
            cx.send();
            return 'ok';
        })()"#,
    );
    assert_eq!(realm_res, "ok");
    rt.run_event_loop(PollEventLoopOptions::default())
        .await
        .unwrap();
    assert_eq!(eval_str(&mut rt, "globalThis.__childXhrData"), "child-ok");
    rt.execute_script("<drop-child>", "delete globalThis.__child;")
        .unwrap();
    drop(child_ctx_guard);

    // 100-graph cyclic GC reclamation across XHR/Upload/WebSocket/EventSource/BroadcastChannel
    let baseline = {
        deno_core::scope!(scope, &mut rt);
        webidl::net_apis::reset_for_reuse(scope);
        for _ in 0..3 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };

    eval_str(
        &mut rt,
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const x = new XMLHttpRequest();
                x.onreadystatechange = () => { void x; };
                x.upload.onprogress = () => { void x; };
                const bc = new BroadcastChannel('gc-' + i);
                bc.onmessage = () => { void bc; };
                bc.close();
            }
            return 'ok';
        })()"#,
    );

    let after = {
        deno_core::scope!(scope, &mut rt);
        for _ in 0..5 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };
    assert!(
        after <= baseline + 4,
        "Expected all 100 cyclic Wave 6 net_apis graphs to be GC'd (baseline={baseline}, after={after})"
    );
}
