//! Local Chrome 148 differential parity test for Wave 8 (all 153 global
//! DOM/HTML/Forms/SVG/MathML/XML/CustomElements interfaces, named constructors
//! `Image`/`Audio`/`Option`, `window.customElements`, child iframe realm
//! purity, and DedicatedWorker exclusion).

use crate::WAVE8_ALL_153_INTERFACES_JS;
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_windows;
use chromia::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn spawn_fixture_server(routes: &[(&str, &str, &str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
    let addr = listener.local_addr().expect("local addr");
    let map: Vec<(String, String, String)> = routes
        .iter()
        .map(|(p, ct, b)| ((*p).to_string(), (*ct).to_string(), (*b).to_string()))
        .collect();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let map = map.clone();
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
                let (status, ct, body) = map
                    .iter()
                    .find(|(p, _, _)| p == path)
                    .map(|(_, ct, b)| ("200 OK", ct.as_str(), b.as_str()))
                    .unwrap_or(("404 Not Found", "text/plain", "not found"));
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });
    format!("http://{addr}")
}

async fn dump_chrome_dom(
    chrome: &str,
    url: &str,
    tag: &str,
    virtual_time_budget_ms: Option<u32>,
) -> String {
    let profile_dir = std::env::temp_dir().join(format!("chromia_w8_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile_dir);
    let _ = std::fs::create_dir_all(&profile_dir);
    let user_data_arg = format!("--user-data-dir={}", profile_dir.display());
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
        user_data_arg,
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
        "google-chrome exited non-zero: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn extract_parity_json(dom: &str, tag: &str) -> Value {
    let marker = r#"<pre id="parity" data-ready="1">"#;
    let start = dom.find(marker).unwrap_or_else(|| {
        panic!(
            "Chrome DOM ({tag}) missing ready #parity marker; len={}, head={:?}",
            dom.len(),
            &dom[..dom.len().min(300)]
        )
    }) + marker.len();
    let end = dom[start..]
        .find("</pre>")
        .expect("Chrome DOM missing </pre>")
        + start;
    let raw = dom[start..end]
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse Chrome JSON ({e}): {raw}"))
}

fn build_wave8_parity_html() -> String {
    format!(
        r#"<!doctype html><html><head><title>Wave8 Parity</title></head><body>
<pre id="parity"></pre>
<script>
(async () => {{
    const allIfaces = {WAVE8_ALL_153_INTERFACES_JS};
    const windowIfaces = {{}};
    for (const n of allIfaces) {{
        const C = globalThis[n];
        if (typeof C !== 'function') {{ windowIfaces[n] = null; continue; }}
        const p = C.prototype;
        const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
        const pp = p ? Object.getPrototypeOf(p) : null;
        const parentTag = pp === Object.prototype ? 'Object' : (pp && pp[Symbol.toStringTag]) || null;
        let ctorKind = 'ok';
        try {{ new C(); }} catch (e) {{ ctorKind = e.name; }}
        windowIfaces[n] = {{
            len: C.length,
            globalDesc: gDesc ? [gDesc.writable, gDesc.enumerable, gDesc.configurable] : null,
            tag: p ? p[Symbol.toStringTag] : null,
            parentTag,
            ctorKind,
        }};
    }}

    const namedCtors = {{}};
    for (const [nm, expectedCtor] of [['Image', 'HTMLImageElement'], ['Audio', 'HTMLAudioElement'], ['Option', 'HTMLOptionElement']]) {{
        const C = globalThis[nm];
        const inst = new C();
        namedCtors[nm] = {{
            isFn: typeof C === 'function',
            instanceofOk: inst instanceof globalThis[expectedCtor],
            protoMatches: C.prototype === globalThis[expectedCtor].prototype,
        }};
    }}

    const f = document.createElement('iframe');
    document.body.appendChild(f);
    const cw = f.contentWindow;
    const cd = f.contentDocument;
    const iframeRealm = {{
        navDistinct: cw.Navigator !== Navigator && cw.Navigator.prototype !== Navigator.prototype,
        scrDistinct: cw.Screen !== Screen && (cw.screen instanceof cw.Screen),
        htmlElDistinct: cw.HTMLElement !== HTMLElement && cw.HTMLDivElement !== HTMLDivElement,
        svgDistinct: cw.SVGElement !== SVGElement && cw.SVGSVGElement !== SVGSVGElement,
        docCrossRealm: (cd instanceof cw.HTMLDocument) && !(cd instanceof HTMLDocument),
        nodeDistinct: cw.Node !== Node && cw.Element !== Element && cw.EventTarget !== EventTarget && cw.Event !== Event,
    }};

    const workerSrc = `
        const allIfaces = ${{JSON.stringify(allIfaces)}};
        const exposed = allIfaces.filter(n => typeof self[n] !== 'undefined');
        postMessage(JSON.stringify({{
            exposed,
            hasImage: typeof self.Image !== 'undefined',
            hasAudio: typeof self.Audio !== 'undefined',
            hasOption: typeof self.Option !== 'undefined',
            hasCustomElements: typeof self.customElements !== 'undefined',
        }}));
    `;
    const workerUrl = URL.createObjectURL(new Blob([workerSrc], {{ type: 'text/javascript' }}));
    const workerReport = await new Promise((resolve) => {{
        const w = new Worker(workerUrl);
        w.onmessage = (e) => {{ w.terminate(); URL.revokeObjectURL(workerUrl); resolve(JSON.parse(e.data)); }};
        w.onerror = (e) => resolve({{ err: String(e && e.message || e) }});
    }});

    const el = document.getElementById('parity');
    el.textContent = JSON.stringify({{
        windowIfaces,
        namedCtors,
        customElementsTag: window.customElements ? window.customElements[Symbol.toStringTag] : null,
        customElementsIof: window.customElements instanceof CustomElementRegistry,
        iframeRealm,
        worker: workerReport,
    }});
    el.setAttribute('data-ready', '1');
}})();
</script></body></html>"#
    )
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave8_webidl_parity() {
    let chrome = "/usr/bin/google-chrome";
    assert!(
        std::path::Path::new(chrome).exists(),
        "local Chrome not found at {chrome}"
    );
    let html = build_wave8_parity_html();
    let base = spawn_fixture_server(&[("/", "text/html; charset=utf-8", &html)]);
    let url = format!("{base}/");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#parity[data-ready='1']".into()),
        ..Default::default()
    };
    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let mut page = Box::pin(Page::navigate_with_client_state_budget_and_wait(
        &url,
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        Some(&wait),
    ))
    .await
    .expect("navigate Wave 8 parity page");
    let ch_raw = page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read chromia #parity");
    let ch_str: String = serde_json::from_str(&ch_raw).unwrap_or(ch_raw);
    let ch_json: Value = serde_json::from_str(&ch_str).expect("parse chromia JSON");
    drop(page);

    let chrome_dom = dump_chrome_dom(chrome, &url, "secure", Some(5000)).await;
    let chrome_json = extract_parity_json(&chrome_dom, "secure");

    let mut diffs = Vec::new();
    for (name, c_val) in chrome_json["windowIfaces"].as_object().unwrap() {
        let b_val = &ch_json["windowIfaces"][name];
        if b_val != c_val {
            diffs.push(format!("Window.{name}: chromia={b_val} vs chrome={c_val}"));
        }
    }
    if ch_json["namedCtors"] != chrome_json["namedCtors"] {
        diffs.push(format!(
            "namedCtors: chromia={} vs chrome={}",
            ch_json["namedCtors"], chrome_json["namedCtors"]
        ));
    }
    if ch_json["customElementsTag"] != chrome_json["customElementsTag"] {
        diffs.push(format!(
            "customElementsTag: chromia={} vs chrome={}",
            ch_json["customElementsTag"], chrome_json["customElementsTag"]
        ));
    }
    if ch_json["customElementsIof"] != chrome_json["customElementsIof"] {
        diffs.push(format!(
            "customElementsIof: chromia={} vs chrome={}",
            ch_json["customElementsIof"], chrome_json["customElementsIof"]
        ));
    }
    if ch_json["iframeRealm"] != chrome_json["iframeRealm"] {
        diffs.push(format!(
            "iframeRealm: chromia={} vs chrome={}",
            ch_json["iframeRealm"], chrome_json["iframeRealm"]
        ));
    }
    if ch_json["worker"] != chrome_json["worker"] {
        diffs.push(format!(
            "worker: chromia={} vs chrome={}",
            ch_json["worker"], chrome_json["worker"]
        ));
    }

    assert!(
        diffs.is_empty(),
        "Wave 8 Chrome 148 parity diffs ({}):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}
