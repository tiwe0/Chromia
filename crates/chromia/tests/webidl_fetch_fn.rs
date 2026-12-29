//! Integration tests for native V8 `fetch()` and `__drainCspViolations`
//! (`webidl::fetch_fn`, Wave 6).
//!
//! Uses a raw V8 runtime with Waves 1–6 installed (without `fetch_bootstrap.js`)
//! AND a local `tokio::net::TcpListener` HTTP server so every path exercises
//! the genuine native Rust/V8 implementation directly.

use chromia::csp_collector::collect_csp;
use chromia::dom::Dom;
use chromia::html_parser::parse_html;
use chromia::js_runtime::extensions::console_ext::console_extension;
use chromia::js_runtime::extensions::crypto_ext::crypto_extension;
use chromia::js_runtime::extensions::dom_ext::dom_extension;
use chromia::js_runtime::extensions::fetch_ext::{
    FetchState, check_csp, clear_csp_policy, fetch_extension, set_csp_policy, set_fetch_client,
};
use chromia::js_runtime::extensions::perf_ext::{PerfState, perf_extension};
use chromia::js_runtime::extensions::stealth_ext::{StealthState, stealth_extension};
use chromia::js_runtime::extensions::timer_ext::{TimerState, timer_extension};
use chromia::js_runtime::extensions::worker_ext::worker_extension;
use chromia::js_runtime::internal_state::InternalPageState;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::net::HttpClient;
use chromia::net::csp::Directive;
use chromia::stealth::chrome_160_linux;
use deno_core::{JsRuntime, PollEventLoopOptions, RuntimeOptions, v8};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

fn build_wave6_runtime(is_worker: bool) -> JsRuntime {
    build_wave6_runtime_with_url(is_worker, None)
}

fn build_wave6_runtime_with_url(is_worker: bool, base_url: Option<Url>) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![
            console_extension::init(),
            crypto_extension::init(),
            dom_extension::init(),
            timer_extension::init(),
            stealth_extension::init(),
            fetch_extension::init(),
            worker_extension::init(),
            perf_extension::init(),
        ],
        ..Default::default()
    });
    let client = HttpClient::new_isolated(&chrome_160_linux(), None).unwrap();
    set_fetch_client(client.clone());
    {
        let op_state = rt.op_state();
        let mut s = op_state.borrow_mut();
        let mut dom_state = DomState::new(Dom::new());
        if let Some(u) = base_url {
            dom_state = dom_state.with_base_url(u);
        }
        s.put(dom_state);
        s.put(TimerState::new());
        s.put(PerfState::new());
        s.put(StealthState::new_with_flags(None, false, true));
        s.put(FetchState::new(Some(client)));
        s.put(InternalPageState::default());
    }
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave3a(scope, is_worker);
        webidl::install_wave3b(scope, is_worker);
        webidl::install_wave4(scope, is_worker);
        webidl::install_wave5(scope, is_worker);
        webidl::install_wave6(scope, is_worker);
    }
    // Delete `Deno` exactly like `cleanup_bootstrap.js` does, verifying all
    // native ops were captured into `v8::Private` slots cleanly.
    rt.execute_script("<test>", "delete globalThis.Deno;")
        .unwrap();
    rt
}

fn internal_fetch_stats(rt: &JsRuntime) -> (Option<String>, usize, usize) {
    let op_state = rt.op_state();
    let st = op_state.borrow();
    let internal = st.borrow::<InternalPageState>();
    (
        internal.js_cookies.get("sid").cloned(),
        internal.fetch_log.len(),
        internal.perf_resource_entries.len(),
    )
}

async fn eval_async_json(rt: &mut JsRuntime, body_js: &str) -> serde_json::Value {
    let wrapped = format!(
        r#"(async () => {{
            try {{
                const __res = await (async () => {{ {body_js} }})();
                globalThis.__testResult = JSON.stringify({{ ok: true, value: __res }});
            }} catch (e) {{
                globalThis.__testResult = JSON.stringify({{
                    ok: false,
                    name: e && e.name ? String(e.name) : typeof e,
                    message: e && e.message ? String(e.message) : String(e)
                }});
            }}
        }})();"#
    );
    rt.execute_script("<test>", wrapped).unwrap();
    rt.run_event_loop(PollEventLoopOptions::default())
        .await
        .unwrap();
    let raw = {
        let global = rt
            .execute_script("<read>", "globalThis.__testResult || ''")
            .unwrap();
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), ctx);
        let local = v8::Local::new(scope, global);
        local.to_rust_string_lossy(scope)
    };
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad test json '{raw}': {e}"))
}

async fn spawn_test_server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = match stream.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr_str.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(he) = header_end
                        && buf.len() >= he + content_len
                    {
                        break;
                    }
                }
                let he = header_end.unwrap_or(buf.len());
                let head = String::from_utf8_lossy(&buf[..he]).into_owned();
                let body = &buf[he..];
                let first_line = head.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET").to_string();
                let path = parts.next().unwrap_or("/").to_string();

                let mut req_ct = String::new();
                let mut custom_hdr = String::new();
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-type") {
                            req_ct = v.trim().to_string();
                        } else if k.trim().eq_ignore_ascii_case("x-custom-test") {
                            custom_hdr = v.trim().to_string();
                        }
                    }
                }

                if path == "/hang" {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nhang";
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                if path == "/slow" {
                    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow";
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                if path == "/set-cookie" {
                    let body_txt = "cookie-ok";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: sid=native42; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body_txt.len(),
                        body_txt
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                if path == "/204" {
                    let resp = "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                let payload = serde_json::json!({
                    "method": method,
                    "path": path,
                    "contentType": req_ct,
                    "customHeader": custom_hdr,
                    "body": String::from_utf8_lossy(body),
                    "bodyBytes": body,
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Echo-Reply: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (base_url, handle)
}

#[tokio::test]
async fn fetch_descriptor_and_brand_parity() {
    for is_worker in [false, true] {
        let mut rt = build_wave6_runtime(is_worker);
        let res = eval_async_json(
            &mut rt,
            r#"
            const desc = Object.getOwnPropertyDescriptor(globalThis, 'fetch');
            let ctorThrew = false;
            try { new fetch('data:text/plain,a'); } catch (e) { ctorThrew = e instanceof TypeError; }
            return {
                typeofFetch: typeof fetch,
                length: fetch.length,
                name: fetch.name,
                toString: Function.prototype.toString.call(fetch),
                writable: desc.writable,
                enumerable: desc.enumerable,
                configurable: desc.configurable,
                ctorThrew,
                drainHidden: !('__drainCspViolations' in globalThis)
                    && !Object.getOwnPropertyNames(globalThis).includes('__drainCspViolations'),
                denoGone: typeof globalThis.Deno === 'undefined',
            };
            "#,
        )
        .await;
        assert_eq!(res["ok"], true, "res={res}");
        let v = &res["value"];
        assert_eq!(v["typeofFetch"], "function");
        assert_eq!(v["length"], 1);
        assert_eq!(v["name"], "fetch");
        assert_eq!(v["toString"], "function fetch() { [native code] }");
        assert_eq!(v["writable"], true);
        assert_eq!(v["enumerable"], true);
        assert_eq!(v["configurable"], true);
        assert_eq!(v["ctorThrew"], true);
        assert_eq!(v["drainHidden"], true);
        assert_eq!(v["denoGone"], true);
    }
}

#[tokio::test]
async fn fetch_sync_errors_always_reject_promise() {
    let mut rt = build_wave6_runtime(false);
    let res = eval_async_json(
        &mut rt,
        r#"
        async function captureReject(fn) {
            let p;
            try {
                p = fn();
            } catch (syncErr) {
                return { syncThrew: true, name: syncErr.name };
            }
            if (!(p instanceof Promise)) return { notPromise: true };
            try {
                await p;
                return { resolved: true };
            } catch (e) {
                return { rejected: true, name: e && e.name ? e.name : typeof e, msg: e && e.message ? e.message : String(e) };
            }
        }
        let reads = 0;
        const singleReadInit = {
            get method() { reads++; return 'GET'; },
            get credentials() { reads++; return 'same-origin'; },
            get mode() { reads++; return 'cors'; },
        };
        const rOk = await fetch('data:text/plain,ok', singleReadInit);
        return {
            noArgs: await captureReject(() => fetch()),
            badUrl: await captureReject(() => fetch('http://[::1')),
            credsUrl: await captureReject(() => fetch('https://user:pass@example.com/')),
            ftpScheme: await captureReject(() => fetch('ftp://example.com/file')),
            getBody: await captureReject(() => fetch('https://example.com/', { method: 'GET', body: 'hi' })),
            traceMethod: await captureReject(() => fetch('https://example.com/', { method: 'TRACE' })),
            badCreds: await captureReject(() => fetch('https://example.com/', { credentials: 'bogus' })),
            badSignal: await captureReject(() => fetch('https://example.com/', { signal: {} })),
            throwGetter: await captureReject(() => fetch('https://example.com/', { get method() { throw new RangeError('getter-boom'); } })),
            singleReads: reads,
            okText: await rOk.text(),
        };
        "#,
    )
    .await;
    assert_eq!(res["ok"], true, "res={res}");
    let v = &res["value"];
    for k in [
        "noArgs",
        "badUrl",
        "credsUrl",
        "ftpScheme",
        "getBody",
        "traceMethod",
        "badCreds",
        "badSignal",
    ] {
        assert_eq!(v[k]["rejected"], true, "{k} must reject: {}", v[k]);
        assert_eq!(
            v[k]["name"], "TypeError",
            "{k} must reject TypeError: {}",
            v[k]
        );
    }
    assert_eq!(v["throwGetter"]["rejected"], true);
    assert_eq!(v["throwGetter"]["name"], "RangeError");
    assert_eq!(v["throwGetter"]["msg"], "getter-boom");
    assert_eq!(v["singleReads"], 3);
    assert_eq!(v["okText"], "ok");
}

#[tokio::test]
async fn fetch_data_and_blob_urls_exact_bytes() {
    let mut rt = build_wave6_runtime(false);
    let res = eval_async_json(
        &mut rt,
        r#"
        const r1 = await fetch('data:text/plain;charset=utf-8,hello%20world#frag');
        const r2 = await fetch('data:application/octet-stream;base64,AAECAwQF');
        const r3 = await fetch('data:,bare');

        const blob = new Blob([new Uint8Array([10, 20, 30, 255])], { type: 'application/x-bin' });
        const blobUrl = URL.createObjectURL(blob);
        const rb = await fetch(blobUrl);
        const rbBytes = Array.from(await rb.bytes());

        let postBlobRejected = false;
        try { await fetch(blobUrl, { method: 'POST', body: 'x' }); } catch (e) { postBlobRejected = e instanceof TypeError; }

        URL.revokeObjectURL(blobUrl);
        let revokedRejected = false;
        try { await fetch(blobUrl); } catch (e) { revokedRejected = e instanceof TypeError; }

        return {
            r1Status: r1.status,
            r1Text: await r1.text(),
            r1Ct: r1.headers.get('content-type'),
            r1IsResp: r1 instanceof Response,
            r2Bytes: Array.from(await r2.bytes()),
            r2Ct: r2.headers.get('content-type'),
            r3Text: await r3.text(),
            r3Ct: r3.headers.get('content-type'),
            rbStatus: rb.status,
            rbCt: rb.headers.get('content-type'),
            rbBytes,
            postBlobRejected,
            revokedRejected,
        };
        "#,
    )
    .await;
    assert_eq!(res["ok"], true, "res={res}");
    let v = &res["value"];
    assert_eq!(v["r1Status"], 200);
    assert_eq!(v["r1Text"], "hello world");
    assert_eq!(v["r1Ct"], "text/plain;charset=utf-8");
    assert_eq!(v["r1IsResp"], true);
    assert_eq!(v["r2Bytes"], serde_json::json!([0, 1, 2, 3, 4, 5]));
    assert_eq!(v["r2Ct"], "application/octet-stream");
    assert_eq!(v["r3Text"], "bare");
    assert_eq!(v["r3Ct"], "text/plain;charset=US-ASCII");
    assert_eq!(v["rbStatus"], 200);
    assert_eq!(v["rbCt"], "application/x-bin");
    assert_eq!(v["rbBytes"], serde_json::json!([10, 20, 30, 255]));
    assert_eq!(v["postBlobRejected"], true);
    assert_eq!(v["revokedRejected"], true);
}

#[tokio::test]
async fn fetch_http_all_body_types_cookies_and_telemetry() {
    let (base, server) = spawn_test_server().await;
    let doc_url = Url::parse(&format!("{base}/dir/page.html")).unwrap();
    let mut rt = build_wave6_runtime_with_url(false, Some(doc_url));
    let script = format!(
        r#"
        const BASE = {base:?};

        // 1. GET + custom header + URL object
        const rGet = await fetch(new URL('/hello?a=1', BASE), {{
            headers: {{ 'X-Custom-Test': 'wave6' }}
        }});
        const jGet = await rGet.json();

        // 2. POST string
        const rStr = await fetch(BASE + '/str', {{ method: 'POST', body: 'payload-text' }});
        const jStr = await rStr.json();

        // 3. POST URLSearchParams
        const usp = new URLSearchParams({{ k: 'v 1', n: '2' }});
        const rUsp = await fetch(BASE + '/usp', {{ method: 'POST', body: usp }});
        const jUsp = await rUsp.json();

        // 4. POST Uint8Array binary
        const rBin = await fetch(BASE + '/bin', {{ method: 'POST', body: new Uint8Array([65, 66, 67, 0, 68]) }});
        const jBin = await rBin.json();

        // 5. POST Blob
        const rBlob = await fetch(BASE + '/blob', {{ method: 'POST', body: new Blob(['blob-body'], {{ type: 'text/csv' }}) }});
        const jBlob = await rBlob.json();

        // 6. POST FormData (must force multipart boundary over user Content-Type)
        const fd = new FormData();
        fd.append('field', 'val1');
        fd.append('file', new Blob(['FILE!'], {{ type: 'text/plain' }}), 'note.txt');
        const rFd = await fetch(BASE + '/fd', {{
            method: 'POST',
            headers: {{ 'Content-Type': 'text/plain' }},
            body: fd,
        }});
        const jFd = await rFd.json();

        // 7. POST ReadableStream
        const rs = new ReadableStream({{
            start(c) {{
                c.enqueue(new TextEncoder().encode('chunk1-'));
                c.enqueue(new TextEncoder().encode('chunk2'));
                c.close();
            }}
        }});
        const rStream = await fetch(BASE + '/stream', {{ method: 'POST', body: rs }});
        const jStream = await rStream.json();

        // 8. Request input + reuse rejection
        const req = new Request(BASE + '/req', {{
            method: 'POST',
            headers: {{ 'X-Custom-Test': 'from-req' }},
            body: 'req-body',
        }});
        const rReq = await fetch(req);
        const jReq = await rReq.json();
        let reuseRejected = false;
        try {{ await fetch(req); }} catch (e) {{ reuseRejected = e instanceof TypeError; }}

        // 9. Cookie sync into Rust InternalPageState.js_cookies (same-origin)
        const rCk = await fetch(BASE + '/set-cookie');
        const ckText = await rCk.text();
        const jsCookiesHidden = !('__jsCookies' in globalThis);

        // 10. 204 No Content -> null body
        const r204 = await fetch(BASE + '/204');

        // 11. Relative URL resolution against native location.href (empty, root-relative, relative)
        const rRelEmpty = await (await fetch('')).json();
        const rRelRoot = await (await fetch('/root-path')).json();
        const rRelSub = await (await fetch('sub/item')).json();

        // 12. Headers sequence-of-pairs + {{ signal: null }} overriding an aborted Request signal
        const abortedReq = new Request(BASE + '/override', {{ signal: AbortSignal.abort('ignored') }});
        const rOverride = await (await fetch(abortedReq, {{
            signal: null,
            headers: [['X-Custom-Test', 'seq-hdr']],
        }})).json();

        return {{
            jGet, jStr, jUsp, jBin, jBlob, jFd, jStream, jReq,
            reqBodyUsed: req.bodyUsed,
            reuseRejected,
            ckText,
            jsCookiesHidden,
            rGetReplyHdr: rGet.headers.get('x-echo-reply'),
            r204Status: r204.status,
            r204BodyNull: r204.body === null,
            relEmptyPath: rRelEmpty.path,
            relRootPath: rRelRoot.path,
            relSubPath: rRelSub.path,
            overridePath: rOverride.path,
            overrideHdr: rOverride.customHeader,
        }};
        "#
    );
    let started = std::time::Instant::now();
    let res = eval_async_json(&mut rt, &script).await;
    let elapsed = started.elapsed();
    server.abort();
    assert_eq!(res["ok"], true, "res={res}");
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "aborted 10s fetch must unref op_fetch and settle promptly, took {elapsed:?}"
    );
    let v = &res["value"];
    assert_eq!(v["jGet"]["method"], "GET");
    assert_eq!(v["jGet"]["path"], "/hello?a=1");
    assert_eq!(v["jGet"]["customHeader"], "wave6");
    assert_eq!(v["rGetReplyHdr"], "yes");
    assert_eq!(v["jStr"]["body"], "payload-text");
    assert_eq!(v["jStr"]["contentType"], "text/plain;charset=UTF-8");
    assert_eq!(v["jUsp"]["body"], "k=v+1&n=2");
    assert_eq!(
        v["jUsp"]["contentType"],
        "application/x-www-form-urlencoded;charset=UTF-8"
    );
    assert_eq!(
        v["jBin"]["bodyBytes"],
        serde_json::json!([65, 66, 67, 0, 68])
    );
    assert_eq!(v["jBlob"]["body"], "blob-body");
    assert_eq!(v["jBlob"]["contentType"], "text/csv");
    assert!(
        v["jFd"]["contentType"]
            .as_str()
            .unwrap()
            .starts_with("multipart/form-data; boundary=----WebKitFormBoundary"),
        "ct={}",
        v["jFd"]["contentType"]
    );
    assert!(v["jFd"]["body"].as_str().unwrap().contains("val1"));
    assert!(v["jFd"]["body"].as_str().unwrap().contains("FILE!"));
    assert!(v["jFd"]["body"].as_str().unwrap().contains("note.txt"));
    assert_eq!(v["jStream"]["body"], "chunk1-chunk2");
    assert_eq!(v["jReq"]["body"], "req-body");
    assert_eq!(v["jReq"]["customHeader"], "from-req");
    assert_eq!(v["reqBodyUsed"], true);
    assert_eq!(v["reuseRejected"], true);
    assert_eq!(v["ckText"], "cookie-ok");
    assert_eq!(v["jsCookiesHidden"], true);
    assert_eq!(v["r204Status"], 204);
    assert_eq!(v["r204BodyNull"], true);
    assert_eq!(v["relEmptyPath"], "/dir/page.html");
    assert_eq!(v["relRootPath"], "/root-path");
    assert_eq!(v["relSubPath"], "/dir/sub/item");
    assert_eq!(v["overridePath"], "/override");
    assert_eq!(v["overrideHdr"], "seq-hdr");
    assert_eq!(
        internal_fetch_stats(&rt),
        (Some("native42".to_string()), 14, 14)
    );
}

#[tokio::test]
async fn fetch_cross_origin_cookie_does_not_leak_into_document_cookies() {
    let (base, server) = spawn_test_server().await;
    // Document lives on `http://localhost:<port>/`, while fetch targets `http://127.0.0.1:<port>/set-cookie`.
    let doc_url = Url::parse(&format!(
        "{}/page.html",
        base.replace("127.0.0.1", "localhost")
    ))
    .unwrap();
    let mut rt = build_wave6_runtime_with_url(false, Some(doc_url));
    let script = format!(
        r#"
        const r = await fetch({base:?} + '/set-cookie');
        return {{ text: await r.text(), jsCookiesHidden: !('__jsCookies' in globalThis) }};
        "#
    );
    let res = eval_async_json(&mut rt, &script).await;
    server.abort();
    assert_eq!(res["ok"], true, "res={res}");
    assert_eq!(res["value"]["text"], "cookie-ok");
    assert_eq!(res["value"]["jsCookiesHidden"], true);
    assert!(
        internal_fetch_stats(&rt).0.is_none(),
        "cross-origin Set-Cookie must never leak into Rust InternalPageState.js_cookies"
    );
}

#[tokio::test]
async fn fetch_abort_signal_pre_and_midflight() {
    let (base, server) = spawn_test_server().await;
    let mut rt = build_wave6_runtime(false);
    let script = format!(
        r#"
        const BASE = {base:?};
        // 1. Pre-aborted with custom reason
        let preReason = null;
        try {{
            await fetch(BASE + '/slow', {{ signal: AbortSignal.abort('my-reason') }});
        }} catch (e) {{
            preReason = e;
        }}

        // 2. Pre-aborted default reason -> AbortError DOMException
        const ac0 = new AbortController();
        ac0.abort();
        let preDefaultName = null;
        try {{
            await fetch(BASE + '/slow', {{ signal: ac0.signal }});
        }} catch (e) {{
            preDefaultName = e.name;
        }}

        // 3. Mid-flight abort on 10s hanging HTTP endpoint (must unref op_fetch!)
        const ac1 = new AbortController();
        const pSlow = fetch(BASE + '/hang', {{ signal: ac1.signal }});
        setTimeout(() => ac1.abort('cancelled-midflight'), 30);
        let midReason = null;
        try {{
            await pSlow;
        }} catch (e) {{
            midReason = e;
        }}

        // 4. Mid-flight abort on stalled ReadableStream body
        const ac2 = new AbortController();
        const stalled = new ReadableStream({{ start() {{}} }});
        const pStalled = fetch(BASE + '/str', {{ method: 'POST', body: stalled, signal: ac2.signal }});
        setTimeout(() => ac2.abort('stalled-stream-abort'), 20);
        let streamAbortReason = null;
        try {{
            await pStalled;
        }} catch (e) {{
            streamAbortReason = e;
        }}

        return {{ preReason, preDefaultName, midReason, streamAbortReason }};
        "#
    );
    let started = std::time::Instant::now();
    let res = eval_async_json(&mut rt, &script).await;
    let elapsed = started.elapsed();
    server.abort();
    assert_eq!(res["ok"], true, "res={res}");
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "aborted 10s fetch must unref op_fetch and settle promptly, took {elapsed:?}"
    );
    let v = &res["value"];
    assert_eq!(v["preReason"], "my-reason");
    assert_eq!(v["preDefaultName"], "AbortError");
    assert_eq!(v["midReason"], "cancelled-midflight");
    assert_eq!(v["streamAbortReason"], "stalled-stream-abort");
}

#[tokio::test]
async fn drain_csp_violations_and_data_csp_block() {
    let mut rt = build_wave6_runtime(false);
    let dom = parse_html(
        r#"<html><head><meta http-equiv="Content-Security-Policy" content="connect-src 'self'"></head></html>"#,
    );
    let policy = collect_csp(&[], &dom);
    set_csp_policy(
        Arc::new(policy),
        Url::parse("https://example.com/").unwrap(),
        true,
    );

    // Block an off-origin URL and also test data: connect-src block via fetch().
    let _ = check_csp(
        Directive::ConnectSrc,
        &Url::parse("https://blocked.example/api").unwrap(),
        None,
        false,
    );

    let res = eval_async_json(
        &mut rt,
        r#"
        globalThis.__spvEvents = [];
        globalThis.addEventListener('securitypolicyviolation', (e) => {
            globalThis.__spvEvents.push({
                isSpv: e instanceof SecurityPolicyViolationEvent,
                blockedURI: e.blockedURI,
                effectiveDirective: e.effectiveDirective,
                violatedDirective: e.violatedDirective,
                disposition: e.disposition,
            });
        });
        const dataResp = await fetch('data:text/plain,blocked');
        return {
            dataStatus: dataResp.status,
            dataType: dataResp.type,
            dataOk: dataResp.ok,
        };
        "#,
    )
    .await;
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), ctx);
        webidl::fetch_fn::drain_csp_violations_native(scope);
    }
    let events_res = eval_async_json(&mut rt, "return globalThis.__spvEvents;").await;
    clear_csp_policy();

    assert_eq!(res["ok"], true, "res={res}");
    let v = &res["value"];
    assert_eq!(v["dataStatus"], 0);
    assert_eq!(v["dataType"], "opaque");
    assert_eq!(v["dataOk"], false);
    let events = events_res["value"].as_array().unwrap();
    assert!(events.len() >= 2, "expected >=2 SPV events, got {events:?}");
    assert_eq!(events[0]["isSpv"], true);
    assert_eq!(events[0]["blockedURI"], "https://blocked.example/api");
    assert_eq!(events[0]["effectiveDirective"], "connect-src");
    assert_eq!(events[0]["disposition"], "enforce");
}

#[tokio::test]
async fn fetch_child_realm_and_gc_reclamation() {
    let mut rt = build_wave6_runtime(false);

    // 1. Child realm created AFTER `Deno` was deleted inherits captured ops.
    let child_ok = {
        let main_ctx = rt.main_context();
        let child_ctx_global = {
            v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
            let child_ctx = v8::Context::new(scope, Default::default());
            {
                let child_scope = &mut v8::ContextScope::new(scope, child_ctx);
                webidl::install_in_current_context(child_scope);
            }
            v8::Global::new(scope, child_ctx)
        };
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let child_local = v8::Local::new(scope, &child_ctx_global);
        let child_scope = &mut v8::ContextScope::new(scope, child_local);
        let src = v8::String::new(
            child_scope,
            r#"(function() {
                const b = new Blob(['child-blob'], { type: 'text/plain' });
                const u = URL.createObjectURL(b);
                globalThis.__childOut = '';
                fetch(u).then(r => r.text()).then(t => { globalThis.__childOut = t; });
                return typeof fetch === 'function' && fetch.length === 1;
            })()"#,
        )
        .unwrap();
        let script = v8::Script::compile(child_scope, src, None).unwrap();
        let val = script.run(child_scope).unwrap();
        child_scope.perform_microtask_checkpoint();
        let out_k = v8::String::new(child_scope, "__childOut").unwrap();
        let g = child_local.global(child_scope);
        let out = g
            .get(child_scope, out_k.into())
            .unwrap()
            .to_rust_string_lossy(child_scope);
        (val.boolean_value(child_scope), out)
    };
    assert_eq!(child_ok, (true, "child-blob".to_string()));

    // 2. 100 cyclic fetch/AbortController/Response graphs must be collected by GC.
    let baseline = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), ctx);
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    let res = eval_async_json(
        &mut rt,
        r#"
        for (let i = 0; i < 100; i++) {
            const ac = new AbortController();
            const r = await fetch('data:text/plain,item-' + i, { signal: ac.signal });
            r._cycle = ac;
            ac._cycle = r;
            await r.text();
        }
        return true;
        "#,
    )
    .await;
    assert_eq!(res["ok"], true, "res={res}");
    let after = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), ctx);
        scope.low_memory_notification();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    assert!(
        after <= baseline + 10,
        "expected cyclic fetch graphs to be GC'd: baseline={baseline}, after={after}"
    );
}
