//! Full Zero-JS Chrome 148 Differential Parity Scorecard (Wave 10):
//! compares Chromia's 100%-native Rust/V8 surface (0 `.js` files in `src/`)
//! directly against live local `/usr/bin/google-chrome` 148 across:
//! - Secure Window (~960 constructors/aliases + `NodeFilter` constants)
//! - Secure DedicatedWorker (~298 constructors/aliases)
//! - Insecure `data:` Window (~735 constructors/aliases; verifies `[SecureContext]` hiding)
//!
//! Run explicitly:
//! ```bash
//! LIBCLANG_PATH=/home/linuxbrew/.linuxbrew/lib CMAKE_POLICY_VERSION_MINIMUM=3.5 \
//!   cargo test --offline -p chromia --test webidl_wave10_parity \
//!   -- --ignored --exact chrome_diff::chrome_wave10_webidl_parity --test-threads=1 --nocapture
//! ```

use crate::eval_async_json_at_url;
use base64::Engine as _;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

fn build_surface_probe_script() -> &'static str {
    r#"
    const collect = (root) => {
        const names = Object.getOwnPropertyNames(root).filter((k) => {
            const c = k.charCodeAt(0);
            return ((c >= 65 && c <= 90) || k.startsWith('webkit')) && typeof root[k] === 'function';
        }).sort();
        const map = {};
        for (const n of names) {
            const C = root[n];
            const p = C.prototype;
            const pp = p ? Object.getPrototypeOf(p) : null;
            let parentTag = null;
            if (pp === Object.prototype) parentTag = 'Object';
            else if (pp) parentTag = pp[Symbol.toStringTag] || (pp.constructor && pp.constructor.name) || null;
            map[n] = {
                name: C.name,
                hasProto: Boolean(p),
                tag: p ? (p[Symbol.toStringTag] || null) : null,
                parentTag,
                nativeStr: Function.prototype.toString.call(C) === ('function ' + C.name + '() { [native code] }'),
            };
        }
        return map;
    };

    const win = collect(window);
    const nf = typeof NodeFilter === 'function' ? {
        hasProto: NodeFilter.prototype !== undefined,
        FILTER_ACCEPT: NodeFilter.FILTER_ACCEPT,
        FILTER_REJECT: NodeFilter.FILTER_REJECT,
        FILTER_SKIP: NodeFilter.FILTER_SKIP,
        SHOW_ALL: NodeFilter.SHOW_ALL,
        SHOW_ELEMENT: NodeFilter.SHOW_ELEMENT,
        SHOW_TEXT: NodeFilter.SHOW_TEXT,
        SHOW_COMMENT: NodeFilter.SHOW_COMMENT,
        SHOW_DOCUMENT: NodeFilter.SHOW_DOCUMENT,
    } : null;

    const wSrc = `
        const names = Object.getOwnPropertyNames(self).filter((k) => {
            const c = k.charCodeAt(0);
            return ((c >= 65 && c <= 90) || k.startsWith('webkit')) && typeof self[k] === 'function';
        }).sort();
        const map = {};
        for (const n of names) {
            const C = self[n];
            const p = C.prototype;
            const pp = p ? Object.getPrototypeOf(p) : null;
            let parentTag = null;
            if (pp === Object.prototype) parentTag = 'Object';
            else if (pp) parentTag = pp[Symbol.toStringTag] || (pp.constructor && pp.constructor.name) || null;
            map[n] = {
                name: C.name,
                hasProto: Boolean(p),
                tag: p ? (p[Symbol.toStringTag] || null) : null,
                parentTag,
                nativeStr: Function.prototype.toString.call(C) === ('function ' + C.name + '() { [native code] }'),
            };
        }
        self.postMessage(map);
    `;
    const wu = URL.createObjectURL(new Blob([wSrc], { type: 'application/javascript' }));
    const worker = await new Promise((resolve, reject) => {
        const w = new Worker(wu);
        w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(wu); resolve(e.data); };
        w.onerror = (e) => { w.terminate(); reject(new Error(e.message || 'worker err')); };
    });

    return { win, nf, worker };
    "#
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
    let profile_dir =
        std::env::temp_dir().join(format!("chromia_w10_{tag}_{}", std::process::id()));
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
async fn chrome_wave10_webidl_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !Path::new(&chrome).exists() {
        eprintln!("skipping chrome_wave10_webidl_parity: {chrome} not found");
        return;
    }

    let probe_body = build_surface_probe_script();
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

    let base = spawn_fixture_server(secure_html);
    let chrome_sec =
        run_chrome_probe(&chrome, &format!("{base}/index.html"), "secure", Some(5000)).await;
    let chromia_sec = eval_async_json_at_url("https://example.com/app", probe_body).await;

    let ch_win = chrome_sec["win"].as_object().unwrap();
    let cr_win = chromia_sec["win"].as_object().unwrap();
    let ch_wrk = chrome_sec["worker"].as_object().unwrap();
    let cr_wrk = chromia_sec["worker"].as_object().unwrap();

    let mut missing_win = Vec::new();
    let mut missing_wrk = Vec::new();
    let mut shape_diffs = Vec::new();

    for (k, ch_v) in ch_win {
        match cr_win.get(k) {
            None => missing_win.push(k.clone()),
            Some(cr_v) => {
                if cr_v["nativeStr"] != Value::Bool(true) {
                    shape_diffs.push(format!("Window.{k} not nativeStr: {cr_v}"));
                }
                if cr_v["hasProto"] != ch_v["hasProto"] || cr_v["tag"] != ch_v["tag"] {
                    shape_diffs.push(format!("Window.{k} shape: chrome={ch_v} chromia={cr_v}"));
                }
                if cr_v["parentTag"] != ch_v["parentTag"] {
                    shape_diffs.push(format!("Window.{k} parent: chrome={ch_v} chromia={cr_v}"));
                }
            }
        }
    }
    for (k, ch_v) in ch_wrk {
        match cr_wrk.get(k) {
            None => missing_wrk.push(k.clone()),
            Some(cr_v) => {
                if cr_v["nativeStr"] != Value::Bool(true) {
                    shape_diffs.push(format!("Worker.{k} not nativeStr: {cr_v}"));
                }
                if cr_v["hasProto"] != ch_v["hasProto"] || cr_v["tag"] != ch_v["tag"] {
                    shape_diffs.push(format!("Worker.{k} shape: chrome={ch_v} chromia={cr_v}"));
                }
                if cr_v["parentTag"] != ch_v["parentTag"] {
                    shape_diffs.push(format!("Worker.{k} parent: chrome={ch_v} chromia={cr_v}"));
                }
            }
        }
    }

    if chrome_sec["nf"] != chromia_sec["nf"] {
        shape_diffs.push(format!(
            "NodeFilter: chrome={} chromia={}",
            chrome_sec["nf"], chromia_sec["nf"]
        ));
    }

    // Insecure `data:` context check: verify [SecureContext]-only constructors hidden in Chrome are also hidden in Chromia.
    let insec_body = r#"
        return Object.getOwnPropertyNames(window).filter((k) => {
            const c = k.charCodeAt(0);
            return ((c >= 65 && c <= 90) || k.startsWith('webkit')) && typeof window[k] === 'function';
        }).sort();
    "#;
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
    let chrome_insec_v = run_chrome_probe(&chrome, &data_url, "insecure", None).await;
    let chromia_insec_v = eval_async_json_at_url("http://example.com/app", insec_body).await;
    let ch_insec: BTreeSet<String> = chrome_insec_v
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let cr_insec: BTreeSet<String> = chromia_insec_v
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();

    let mut sc_leaks = Vec::new();
    let mut insec_missing = Vec::new();
    for k in ch_win.keys() {
        let in_chrome_insec = ch_insec.contains(k);
        let in_chromia_insec = cr_insec.contains(k);
        if !in_chrome_insec && in_chromia_insec {
            sc_leaks.push(k.clone());
        } else if in_chrome_insec && !in_chromia_insec {
            insec_missing.push(k.clone());
        }
    }

    let win_cov = ch_win.len() - missing_win.len();
    let wrk_cov = ch_wrk.len() - missing_wrk.len();
    let insec_cov = ch_insec.len().saturating_sub(insec_missing.len());

    eprintln!("\n=== WAVE 10 ZERO-JS FULL CHROME 148 DIFFERENTIAL SCORECARD ===");
    eprintln!(
        "Secure Window   : {win_cov}/{} ({:.1}%) | Missing: {}",
        ch_win.len(),
        (win_cov as f64 / ch_win.len().max(1) as f64) * 100.0,
        missing_win.len(),
    );
    eprintln!(
        "Secure Worker   : {wrk_cov}/{} ({:.1}%) | Missing: {}",
        ch_wrk.len(),
        (wrk_cov as f64 / ch_wrk.len().max(1) as f64) * 100.0,
        missing_wrk.len(),
    );
    eprintln!(
        "Insecure Window : {insec_cov}/{} ({:.1}%) | SC Leaks: {} | Insec Missing: {}",
        ch_insec.len(),
        (insec_cov as f64 / ch_insec.len().max(1) as f64) * 100.0,
        sc_leaks.len(),
        insec_missing.len(),
    );
    eprintln!("Shape/Chain Diffs: {}", shape_diffs.len());
    eprintln!("==============================================================\n");

    assert!(
        missing_win.is_empty(),
        "Missing {} Chrome 148 Window constructor(s): {missing_win:?}",
        missing_win.len()
    );
    assert!(
        missing_wrk.is_empty(),
        "Missing {} Chrome 148 Worker constructor(s): {missing_wrk:?}",
        missing_wrk.len()
    );
    assert!(
        sc_leaks.is_empty(),
        "{} [SecureContext]-only constructor(s) leaked into insecure context: {sc_leaks:?}",
        sc_leaks.len()
    );
    assert!(
        insec_missing.is_empty(),
        "{} insecure-context Window constructor(s) missing: {insec_missing:?}",
        insec_missing.len()
    );
    assert!(
        shape_diffs.is_empty(),
        "Wave 10 Chrome 148 shape/prototype diffs ({}):\n{}",
        shape_diffs.len(),
        shape_diffs.join("\n")
    );
}
