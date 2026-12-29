//! Differential Chrome 148 parity test for all 85 Wave 9 native WebIDL
//! interfaces (`InterfaceId 425..=509`) across Secure Window, Insecure `data:`,
//! and `DedicatedWorkerGlobalScope`.
//!
//! Run explicitly:
//! ```bash
//! LIBCLANG_PATH=/home/linuxbrew/.linuxbrew/lib CMAKE_POLICY_VERSION_MINIMUM=3.5 \
//!   cargo test --offline -p chromia --test webidl_wave9_parity \
//!   -- --ignored --exact chrome_diff::chrome_wave9_webidl_parity --test-threads=1
//! ```

use crate::{eval_async_json_at_url, WAVE9_WINDOW_80_JS, WAVE9_WORKER_26_JS};
use base64::Engine as _;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

fn build_probe_script() -> String {
    format!(
        r#"
        const winNames = {WAVE9_WINDOW_80_JS};
        const wrkNames = {WAVE9_WORKER_26_JS};
        const inspect = (root, names) => {{
            const out = {{}};
            for (const n of names) {{
                const C = root[n];
                if (typeof C !== 'function') {{ out[n] = null; continue; }}
                const p = C.prototype;
                const parentProto = p ? Object.getPrototypeOf(p) : null;
                let parentTag = null;
                if (parentProto === Object.prototype) parentTag = 'Object';
                else if (parentProto) parentTag = parentProto[Symbol.toStringTag] || (parentProto.constructor && parentProto.constructor.name) || null;
                const ctorParent = Object.getPrototypeOf(C);
                const ctorParentName = ctorParent === Function.prototype ? 'Function' : (ctorParent && ctorParent.name) || null;
                out[n] = {{
                    len: C.length,
                    tag: p ? p[Symbol.toStringTag] : null,
                    parentTag,
                    ctorParentName,
                    nativeStr: Function.prototype.toString.call(C) === ('function ' + n + '() {{ [native code] }}'),
                }};
            }}
            return out;
        }};
        const winMap = inspect(window, winNames);
        const wp = Object.getPrototypeOf(Object.getPrototypeOf(window));
        const winChain = [
            Object.getPrototypeOf(window)[Symbol.toStringTag],
            wp[Symbol.toStringTag],
            Object.getPrototypeOf(wp)[Symbol.toStringTag],
        ];
        const wSrc = `
            const wrkNames = {WAVE9_WORKER_26_JS};
            const out = {{}};
            for (const n of wrkNames) {{
                const C = self[n];
                if (typeof C !== 'function') {{ out[n] = null; continue; }}
                const p = C.prototype;
                const parentProto = p ? Object.getPrototypeOf(p) : null;
                let parentTag = null;
                if (parentProto === Object.prototype) parentTag = 'Object';
                else if (parentProto) parentTag = parentProto[Symbol.toStringTag] || (parentProto.constructor && parentProto.constructor.name) || null;
                out[n] = {{
                    len: C.length,
                    tag: p ? p[Symbol.toStringTag] : null,
                    parentTag,
                    nativeStr: Function.prototype.toString.call(C) === ('function ' + n + '() {{ [native code] }}'),
                }};
            }}
            const s1 = Object.getPrototypeOf(self);
            const s2 = Object.getPrototypeOf(s1);
            const s3 = Object.getPrototypeOf(s2);
            self.postMessage({{
                wrkMap: out,
                scopeChain: [s1[Symbol.toStringTag], s2[Symbol.toStringTag], s3[Symbol.toStringTag]],
            }});
        `;
        const wu = URL.createObjectURL(new Blob([wSrc], {{ type: 'application/javascript' }}));
        const workerRes = await new Promise((resolve, reject) => {{
            const w = new Worker(wu);
            w.onmessage = (e) => {{ w.terminate(); URL.revokeObjectURL(wu); resolve(e.data); }};
            w.onerror = (e) => {{ w.terminate(); reject(new Error(e.message || 'w err')); }};
        }});
        return {{ winMap, winChain, workerRes }};
        "#
    )
}

fn spawn_fixture_server(html: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind probe server");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let body = html.clone();
            std::thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, ct, payload) = if path == "/" || path == "/index.html" {
                    ("200 OK", "text/html; charset=utf-8", body.as_str())
                } else {
                    ("404 Not Found", "text/plain", "not found")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });
    format!("http://{addr}")
}

async fn run_chrome_probe(
    chrome: &str,
    url: &str,
    tag: &str,
    virtual_time_budget_ms: Option<u32>,
) -> Value {
    let profile_dir = std::env::temp_dir().join(format!("chromia_w9_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile_dir);
    let _ = std::fs::create_dir_all(&profile_dir);
    let mut args = vec![
        "--headless=new".to_string(),
        "--no-sandbox".to_string(),
        "--disable-gpu".to_string(),
        "--disable-dev-shm-usage".to_string(),
        "--no-proxy-server".to_string(),
        "--mute-audio".to_string(),
        "--no-first-run".to_string(),
        "--disable-extensions".to_string(),
        "--disable-background-networking".to_string(),
        "--disable-default-apps".to_string(),
        format!("--user-data-dir={}", profile_dir.display()),
    ];
    if let Some(ms) = virtual_time_budget_ms {
        args.push(format!("--virtual-time-budget={ms}"));
    }
    args.push("--dump-dom".to_string());
    args.push(url.to_string());

    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(chrome)
            .kill_on_drop(true)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .args(&args)
            .output(),
    )
    .await;
    let _ = std::fs::remove_dir_all(&profile_dir);
    let out = out
        .unwrap_or_else(|_| panic!("local google-chrome ({tag}) timed out"))
        .expect("spawn local google-chrome");
    assert!(
        out.status.success(),
        "chrome ({tag}) failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let html = String::from_utf8_lossy(&out.stdout);
    let marker = r#"<pre id="out" data-ready="1">"#;
    let start = html.find(marker).unwrap_or_else(|| {
        panic!(
            "missing ready marker in chrome ({tag}) dump; len={}, head={:?}",
            html.len(),
            &html[..html.len().min(300)]
        )
    }) + marker.len();
    let end = html[start..]
        .find("</pre>")
        .map(|i| start + i)
        .expect("missing </pre>");
    let decoded = html[start..end]
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    serde_json::from_str(&decoded)
        .unwrap_or_else(|e| panic!("bad chrome ({tag}) JSON ({e}): {decoded}"))
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave9_webidl_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !Path::new(&chrome).exists() {
        eprintln!("skipping chrome_wave9_webidl_parity: {chrome} not found");
        return;
    }

    let probe_body = build_probe_script();
    let secure_html = format!(
        r#"<!doctype html><html><body><pre id="out"></pre><script>
        (async () => {{
            const res = await (async () => {{ {probe_body} }})();
            const el = document.getElementById('out');
            el.textContent = JSON.stringify(res);
            el.setAttribute('data-ready', '1');
        }})();
        </script></body></html>"#
    );

    // Serve over http://127.0.0.1:<port> (a Chrome secure context!) for live Chrome 148.
    let base = spawn_fixture_server(secure_html);
    let chrome_sec =
        run_chrome_probe(&chrome, &format!("{base}/index.html"), "secure", Some(5000)).await;
    let chromia_sec = eval_async_json_at_url("https://example.com/app", &probe_body).await;

    let mut diffs = Vec::new();

    if chrome_sec["winChain"] != chromia_sec["winChain"] {
        diffs.push(format!(
            "winChain: chrome={} chromia={}",
            chrome_sec["winChain"], chromia_sec["winChain"]
        ));
    }
    if chrome_sec["workerRes"]["scopeChain"] != chromia_sec["workerRes"]["scopeChain"] {
        diffs.push(format!(
            "worker.scopeChain: chrome={} chromia={}",
            chrome_sec["workerRes"]["scopeChain"], chromia_sec["workerRes"]["scopeChain"]
        ));
    }

    for (k, ch_v) in chrome_sec["winMap"].as_object().unwrap() {
        let cr_v = &chromia_sec["winMap"][k];
        if ch_v.is_null() {
            continue;
        }
        if ch_v != cr_v {
            diffs.push(format!("Window.{k}: chrome={ch_v} chromia={cr_v}"));
        }
    }
    for (k, ch_v) in chrome_sec["workerRes"]["wrkMap"].as_object().unwrap() {
        let cr_v = &chromia_sec["workerRes"]["wrkMap"][k];
        if ch_v.is_null() {
            continue;
        }
        if ch_v != cr_v {
            diffs.push(format!("Worker.{k}: chrome={ch_v} chromia={cr_v}"));
        }
    }

    // Insecure `data:` context exposure parity across all 80 Wave 9 Window interfaces.
    let insec_body = format!(
        r#"
        const names = {WAVE9_WINDOW_80_JS};
        const out = {{}};
        for (const n of names) out[n] = typeof globalThis[n] === 'function';
        return out;
        "#
    );
    let insec_html = format!(
        r#"<!doctype html><html><body><pre id="out"></pre><script>
        const el = document.getElementById('out');
        el.textContent = JSON.stringify((() => {{ {insec_body} }})());
        el.setAttribute('data-ready', '1');
        </script></body></html>"#
    );
    let data_url = format!(
        "data:text/html;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(insec_html.as_bytes())
    );
    let chrome_insec = run_chrome_probe(&chrome, &data_url, "insecure", None).await;
    let chromia_insec = eval_async_json_at_url("http://example.com/app", &insec_body).await;
    for (k, ch_v) in chrome_insec.as_object().unwrap() {
        let cr_v = &chromia_insec[k];
        if ch_v != cr_v {
            diffs.push(format!("Insecure.{k}: chrome={ch_v} chromia={cr_v}"));
        }
    }

    assert!(
        diffs.is_empty(),
        "Wave 9 Chrome 148 differential parity found {} diff(s):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}
