//! Offline integration tests for native V8 C++ `v8::json::stringify`
//! evaluation (`Page::evaluate_json`, `Page::evaluate_json_with_options`,
//! `Page::evaluate_json_in_frame`, `ChildIframe::evaluate_json_with_options`,
//! and `EngineHandle::evaluate_json`).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use chromia::host::{EngineHandle, HostError, stealth::presets};
use chromia::{FrameError, FrameTarget, Page, is_eval_timeout_error};
use serde_json::{Value, json};

struct MiniHttpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MiniHttpServer {
    fn start(routes: Vec<(String, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("set nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let (status, body) = routes
                            .iter()
                            .find(|(p, _)| p == path)
                            .map(|(_, b)| ("200 OK", b.as_str()))
                            .unwrap_or(("404 Not Found", "<html><body>not found</body></html>"));
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for MiniHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[tokio::test]
async fn native_evaluate_json_primitives_objects_errors_and_stringify_tamper_bypass() {
    let mut page = Page::from_html(
        "<!doctype html><html><body><div id='x'>hello</div></body></html>",
        None,
    )
    .await
    .expect("build page");

    // Primitives, nested objects/arrays, undefined/function/symbol -> null.
    assert_eq!(page.evaluate_json("42").unwrap(), json!(42));
    assert_eq!(page.evaluate_json("3.5").unwrap(), json!(3.5));
    assert_eq!(page.evaluate_json("true").unwrap(), json!(true));
    assert_eq!(page.evaluate_json("false").unwrap(), json!(false));
    assert_eq!(page.evaluate_json("null").unwrap(), Value::Null);
    assert_eq!(page.evaluate_json("'chromia'").unwrap(), json!("chromia"));
    assert_eq!(
        page.evaluate_json("'undefined'").unwrap(),
        json!("undefined")
    );
    assert_eq!(page.evaluate_json("undefined").unwrap(), Value::Null);
    assert_eq!(page.evaluate_json("() => 1").unwrap(), Value::Null);
    assert_eq!(page.evaluate_json("Symbol('s')").unwrap(), Value::Null);
    assert_eq!(
        page.evaluate_json("({ toJSON() { return undefined; } })")
            .unwrap(),
        Value::Null
    );
    assert_eq!(page.evaluate_json("NaN").unwrap(), Value::Null);
    assert_eq!(page.evaluate_json("Infinity").unwrap(), Value::Null);
    assert_eq!(
        page.evaluate_json("({ a: 1, b: [true, null, 'ok'], c: { d: 2 } })")
            .unwrap(),
        json!({ "a": 1, "b": [true, null, "ok"], "c": { "d": 2 } })
    );

    // Non-JSON-serializable values throw cleanly via V8 exception.
    let tojson_err = page
        .evaluate_json("({ toJSON() { throw new Error('tojson-fail'); } })")
        .unwrap_err();
    assert!(
        tojson_err.contains("tojson-fail"),
        "expected toJSON error, got: {tojson_err}"
    );
    let bigint_err = page.evaluate_json("123n").unwrap_err();
    assert!(
        bigint_err.to_lowercase().contains("bigint"),
        "expected BigInt error, got: {bigint_err}"
    );
    let circ_err = page
        .evaluate_json("(() => { const a = {}; a.self = a; return a; })()")
        .unwrap_err();
    assert!(
        circ_err.to_lowercase().contains("circular"),
        "expected circular error, got: {circ_err}"
    );

    // Monkey-patching window.JSON.stringify MUST NOT intercept or corrupt native v8::json::stringify.
    page.evaluate("window.JSON.stringify = () => '\"hacked\"';")
        .unwrap();
    assert_eq!(
        page.evaluate("JSON.stringify({ ok: true })").unwrap(),
        "\"hacked\""
    );
    assert_eq!(
        page.evaluate_json("({ ok: true, count: 7, items: ['a', 'b'] })")
            .unwrap(),
        json!({ "ok": true, "count": 7, "items": ["a", "b"] })
    );
    assert_eq!(
        page.evaluate_json_with_options(
            "Promise.resolve({ bypassed: true })",
            true,
            Some(Duration::from_secs(2))
        )
        .await
        .unwrap(),
        json!({ "bypassed": true })
    );

    // Zero leaked globalThis keys.
    let leaked = page
        .evaluate_json(
            "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia') || String(k).includes('eval_pending')).length",
        )
        .unwrap();
    assert_eq!(leaked, json!(0));
}

#[tokio::test]
async fn native_evaluate_json_promises_rejections_and_timeouts() {
    let mut page = Page::from_html("<!doctype html><html><body>ok</body></html>", None)
        .await
        .expect("build page");

    // Immediately fulfilled Promise + async timer-backed Promise.
    assert_eq!(
        page.evaluate_json_with_options(
            "Promise.resolve({ instant: [1, 2, 3] })",
            true,
            Some(Duration::from_secs(2))
        )
        .await
        .unwrap(),
        json!({ "instant": [1, 2, 3] })
    );
    assert_eq!(
        page.evaluate_json_with_options(
            "new Promise(r => setTimeout(() => r({ delayed: 'yes', n: 9 }), 25))",
            true,
            Some(Duration::from_secs(3))
        )
        .await
        .unwrap(),
        json!({ "delayed": "yes", "n": 9 })
    );
    assert_eq!(
        page.evaluate_json_with_options("Promise.resolve(undefined)", true, None)
            .await
            .unwrap(),
        Value::Null
    );

    // Rejected Promise (sync and async).
    let rej_sync = page
        .evaluate_json_with_options(
            "Promise.reject(new Error('sync-rej-boom'))",
            true,
            Some(Duration::from_secs(2)),
        )
        .await
        .unwrap_err();
    assert!(rej_sync.contains("sync-rej-boom"), "got: {rej_sync}");

    let rej_async = page
        .evaluate_json_with_options(
            "new Promise((_, rej) => setTimeout(() => rej(new Error('async-rej-boom')), 25))",
            true,
            Some(Duration::from_secs(3)),
        )
        .await
        .unwrap_err();
    assert!(rej_async.contains("async-rej-boom"), "got: {rej_async}");

    // Fulfilled Promise with BigInt fails cleanly during native JSON serialization.
    let rej_bigint = page
        .evaluate_json_with_options(
            "new Promise(r => setTimeout(() => r({ bad: 9n }), 20))",
            true,
            Some(Duration::from_secs(2)),
        )
        .await
        .unwrap_err();
    assert!(
        rej_bigint.to_lowercase().contains("bigint"),
        "got: {rej_bigint}"
    );

    // Pending Promise timeout & sync infinite-loop timeout recover cleanly without poisoning js_terminated.
    let p_to = page
        .evaluate_json_with_options(
            "new Promise(() => {})",
            true,
            Some(Duration::from_millis(120)),
        )
        .await
        .unwrap_err();
    assert!(is_eval_timeout_error(&p_to), "expected timeout: {p_to}");
    assert!(!page.event_loop().runtime_mut().is_js_terminated());

    let s_to = page
        .evaluate_json_with_options("while (true) {}", false, Some(Duration::from_millis(120)))
        .await
        .unwrap_err();
    assert!(
        is_eval_timeout_error(&s_to),
        "expected spin timeout: {s_to}"
    );
    assert!(!page.event_loop().runtime_mut().is_js_terminated());

    // Subsequent eval still succeeds cleanly and leaves zero leaked globals.
    assert_eq!(
        page.evaluate_json("({ alive: true })").unwrap(),
        json!({ "alive": true })
    );
    assert_eq!(
        page.evaluate_json(
            "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia')).length"
        )
        .unwrap(),
        json!(0)
    );
}

#[tokio::test]
async fn native_evaluate_json_in_same_origin_and_cross_origin_iframes() {
    let cross_srv = MiniHttpServer::start(vec![(
        "/cross".to_string(),
        concat!(
            "<!doctype html><html><body><p id='c'>cross-ok</p>",
            "<script>window.JSON.stringify = () => '\"tampered-cross\"'; window.__crossData = { origin: 'cross', nums: [4, 5] };</script>",
            "</body></html>"
        )
        .to_string(),
    )]);
    let cross_url = cross_srv.url("/cross");
    let main_html = format!(
        concat!(
            "<!doctype html><html><body>",
            "<iframe id='same' name='sameFrame' srcdoc=\"<!doctype html><html><body>",
            "<script>window.JSON.stringify = () => '\\x22tampered-same\\x22'; window.__sameData = {{ origin: 'same', ok: true }};</script>",
            "</body></html>\"></iframe>",
            "<iframe id='cross' name='crossFrame' src=\"{cross_url}\"></iframe>",
            "</body></html>"
        ),
        cross_url = cross_url
    );
    let main_srv = MiniHttpServer::start(vec![("/main".to_string(), main_html)]);

    let mut page = Page::navigate(&main_srv.url("/main"), presets::chrome_160_macos(), 3)
        .await
        .expect("navigate main page with iframes");

    // Same-origin iframe: sync + async + tamper bypass + undefined -> null.
    let same_target = FrameTarget {
        name: Some("sameFrame".to_string()),
        ..Default::default()
    };
    assert_eq!(
        page.evaluate_json_in_frame(&same_target, "window.__sameData", false, None)
            .await
            .unwrap(),
        json!({ "origin": "same", "ok": true })
    );
    assert_eq!(
        page.evaluate_json_in_frame(
            &same_target,
            "new Promise(r => setTimeout(() => r({ asyncSame: 123 }), 20))",
            true,
            Some(Duration::from_secs(2))
        )
        .await
        .unwrap(),
        json!({ "asyncSame": 123 })
    );
    assert_eq!(
        page.evaluate_json_in_frame(&same_target, "undefined", false, None)
            .await
            .unwrap(),
        Value::Null
    );

    // Cross-origin iframe: sync + async + tamper bypass + timeout.
    let cross_target = FrameTarget {
        name: Some("crossFrame".to_string()),
        ..Default::default()
    };
    assert_eq!(
        page.evaluate_json_in_frame(&cross_target, "window.__crossData", false, None)
            .await
            .unwrap(),
        json!({ "origin": "cross", "nums": [4, 5] })
    );
    assert_eq!(
        page.evaluate_json_in_frame(
            &cross_target,
            "new Promise(r => setTimeout(() => r({ asyncCross: true }), 20))",
            true,
            Some(Duration::from_secs(2))
        )
        .await
        .unwrap(),
        json!({ "asyncCross": true })
    );
    let cross_to = page
        .evaluate_json_in_frame(
            &cross_target,
            "new Promise(() => {})",
            true,
            Some(Duration::from_millis(120)),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(cross_to, FrameError::EvaluateTimeout(_)),
        "expected FrameError::EvaluateTimeout, got: {cross_to:?}"
    );
    // Cross-origin iframe stays healthy after timeout and leaks 0 globals.
    assert_eq!(
        page.evaluate_json_in_frame(
            &cross_target,
            "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia')).length",
            false,
            None
        )
        .await
        .unwrap(),
        json!(0)
    );
}

#[test]
fn engine_handle_evaluate_json_sync_async_and_errors() {
    let srv = MiniHttpServer::start(vec![(
        "/app".to_string(),
        concat!(
            "<!doctype html><html><head><title>EvalJson Host</title></head><body>",
            "<h1>Host EvalJson</h1><p>Native V8 JSON evaluation through EngineHandle.</p>",
            "<script>window.JSON.stringify = () => '\"tampered\"'; window.__state = { host: true, v: 2 };</script>",
            "</body></html>"
        )
        .to_string(),
    )]);

    let engine = EngineHandle::spawn();
    assert!(matches!(engine.evaluate_json("1"), Err(HostError::NoPage)));

    engine
        .navigate(&srv.url("/app"), presets::chrome_160_macos(), 3)
        .expect("navigate host");
    assert_eq!(
        engine.evaluate_json("window.__state").unwrap(),
        json!({ "host": true, "v": 2 })
    );
    assert_eq!(
        engine
            .evaluate_json_with_options(
                "new Promise(r => setTimeout(() => r({ done: true }), 20))",
                true,
                Some(Duration::from_secs(2))
            )
            .unwrap(),
        json!({ "done": true })
    );
    assert!(matches!(
        engine.evaluate_json_with_options("1", false, Some(Duration::ZERO)),
        Err(HostError::InvalidConfig(_))
    ));
    assert!(matches!(
        engine.evaluate_json_with_options(
            "new Promise(() => {})",
            true,
            Some(Duration::from_millis(100))
        ),
        Err(HostError::EvaluateTimeout(_))
    ));
}
