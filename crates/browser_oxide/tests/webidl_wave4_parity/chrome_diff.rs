//! Local Chrome 148 differential parity test for Wave 4 (all 18
//! `[Exposed=(Window,Worker)]` Streams, Compression Streams, and WebCrypto
//! interfaces across Secure Window, DedicatedWorker, and Insecure `data:`).

use base64::Engine as _;
use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

pub(crate) fn spawn_fixture_server(routes: &[(&str, &str, &str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
    let addr = listener.local_addr().expect("local addr");
    let map: Vec<(String, String, String)> = routes
        .iter()
        .map(|(p, ct, b)| ((*p).to_string(), (*ct).to_string(), (*b).to_string()))
        .collect();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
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
        }
    });
    format!("http://{addr}")
}

pub(crate) async fn dump_chrome_dom(
    chrome: &str,
    url: &str,
    tag: &str,
    virtual_time_budget_ms: Option<u32>,
) -> String {
    let profile_dir = std::env::temp_dir().join(format!("bo_w4_{tag}_{}", std::process::id()));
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
        user_data_arg,
    ];
    if let Some(ms) = virtual_time_budget_ms {
        args.push(format!("--virtual-time-budget={ms}"));
    }
    args.push("--dump-dom".to_string());
    args.push(url.to_string());
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(chrome)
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

pub(crate) fn extract_parity_json(dom: &str, tag: &str) -> Value {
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

const WAVE4_SECURE_PARITY_HTML: &str = r#"<!doctype html><html><head><title>Wave4 Parity</title></head><body>
<pre id="parity"></pre>
<script>
(async () => {
    const names = [
        'ReadableStream', 'ReadableStreamDefaultReader', 'ReadableStreamBYOBReader',
        'ReadableStreamDefaultController', 'ReadableByteStreamController',
        'ReadableStreamBYOBRequest',
        'WritableStream', 'WritableStreamDefaultWriter', 'WritableStreamDefaultController',
        'TransformStream', 'TransformStreamDefaultController',
        'ByteLengthQueuingStrategy', 'CountQueuingStrategy',
        'CompressionStream', 'DecompressionStream',
        'Crypto', 'SubtleCrypto', 'CryptoKey',
    ];
    const surface = {};
    for (const n of names) {
        const C = globalThis[n];
        const p = C && C.prototype;
        const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
        let ctorKind = 'ok';
        try { new C(); } catch (e) { ctorKind = e.name; }
        const members = {};
        if (p) {
            for (const k of Object.getOwnPropertyNames(p).sort()) {
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                members[k] = {
                    e: d.enumerable,
                    c: d.configurable,
                    t: typeof d.value === 'function'
                        ? ('fn:' + d.value.length)
                        : (d.get ? ('g' + (d.set ? 's' : '')) : typeof d.value),
                };
            }
        }
        surface[n] = {
            len: C ? C.length : null,
            globalDesc: gDesc ? [gDesc.writable, gDesc.enumerable, gDesc.configurable] : null,
            tag: p ? p[Symbol.toStringTag] : null,
            protoParent: p ? Object.getPrototypeOf(p) === Object.prototype : null,
            ctorKind,
            asyncIterSame: p && (Symbol.asyncIterator in p)
                ? (p[Symbol.asyncIterator] === p.values) : null,
            members,
        };
    }

    const cDesc = Object.getOwnPropertyDescriptor(window, 'crypto');
    const cryptoDesc = cDesc
        ? [cDesc.enumerable, cDesc.configurable, typeof cDesc.get === 'function', cDesc.set === undefined]
        : null;

    // Streams + Compression behavior
    const enc = new TextEncoder();
    const dec = new TextDecoder();
    const rs = new ReadableStream({
        start(c) { c.enqueue('x'); c.enqueue('y'); c.close(); }
    });
    const ts = new TransformStream({
        transform(ch, c) { c.enqueue(ch.toUpperCase()); }
    });
    const outChunks = [];
    await rs.pipeThrough(ts).pipeTo(new WritableStream({ write(v) { outChunks.push(v); } }));

    const compOk = {};
    for (const fmt of ['gzip', 'deflate', 'deflate-raw']) {
        const cBuf = await new Response(
            new Response('wave4-parity-payload!'.repeat(20)).body.pipeThrough(new CompressionStream(fmt))
        ).arrayBuffer();
        const txt = await new Response(
            new Response(cBuf).body.pipeThrough(new DecompressionStream(fmt))
        ).text();
        compOk[fmt] = txt === 'wave4-parity-payload!'.repeat(20);
    }

    // WebCrypto behavior
    const toHex = (b) => Array.from(new Uint8Array(b)).map(x => x.toString(16).padStart(2, '0')).join('');
    const sha256 = toHex(await crypto.subtle.digest('SHA-256', enc.encode('abc')));
    const hKey = await crypto.subtle.importKey(
        'raw', enc.encode('secret-key'), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify']
    );
    const hSig = await crypto.subtle.sign('HMAC', hKey, enc.encode('payload'));
    const hmacHex = toHex(hSig);
    const hmacVerify = await crypto.subtle.verify('HMAC', hKey, hSig, enc.encode('payload'));
    const aesKey = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 128 }, true, ['encrypt', 'decrypt']);
    const iv = new Uint8Array(12);
    const aesCt = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, aesKey, enc.encode('hi-aes'));
    const aesPt = dec.decode(await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, aesKey, aesCt));

    const workerSrc = `
        (async () => {
            const names = ${JSON.stringify(names)};
            const present = {};
            for (const n of names) {
                const C = self[n];
                present[n] = typeof C === 'function' ? [C.length, C.prototype?.[Symbol.toStringTag]] : null;
            }
            const dig = Array.from(new Uint8Array(
                await crypto.subtle.digest('SHA-256', new TextEncoder().encode('wave4-worker'))
            )).map(b => b.toString(16).padStart(2, '0')).join('');
            const compressed = await new Response(
                new Response('hello-worker-gzip').body.pipeThrough(new CompressionStream('gzip'))
            ).arrayBuffer();
            const restored = await new Response(
                new Response(compressed).body.pipeThrough(new DecompressionStream('gzip'))
            ).text();
            postMessage(JSON.stringify({
                present,
                cryptoOk: self.crypto instanceof Crypto && self.crypto.subtle instanceof SubtleCrypto,
                dig,
                restored,
            }));
        })().catch(e => postMessage(JSON.stringify({ err: String(e && e.stack || e) })));
    `;
    const wUrl = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
    const workerReport = await new Promise((resolve, reject) => {
        const w = new Worker(wUrl);
        w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(wUrl); resolve(JSON.parse(e.data)); };
        w.onerror = (e) => { w.terminate(); URL.revokeObjectURL(wUrl); reject(new Error(e.message || 'worker error')); };
    });

    const out = document.getElementById('parity');
    out.textContent = JSON.stringify({
        surface,
        cryptoDesc,
        behavior: { outChunks, compOk, sha256, hmacHex, hmacVerify, aesPt },
        worker: workerReport,
    });
    out.setAttribute('data-ready', '1');
})().catch((e) => {
    const out = document.getElementById('parity');
    out.textContent = JSON.stringify({ err: String(e && e.stack || e) });
    out.setAttribute('data-ready', '1');
});
</script></body></html>"#;

const WAVE4_INSECURE_HTML: &str = r#"<!doctype html><html><body><pre id="parity"></pre><script>
(() => {
    const out = document.getElementById('parity');
    out.textContent = JSON.stringify({
        isSecure: isSecureContext,
        subtleCtor: typeof globalThis.SubtleCrypto,
        cryptoKeyCtor: typeof globalThis.CryptoKey,
        cryptoProtoProps: Object.getOwnPropertyNames(Crypto.prototype).sort(),
        cryptoSubtle: typeof crypto.subtle,
        cryptoRandomUUID: typeof crypto.randomUUID,
        randomOk: crypto.getRandomValues(new Uint8Array(8)).length === 8,
    });
    out.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave4_webidl_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !std::path::Path::new(&chrome).exists() {
        eprintln!("skipping chrome_wave4_webidl_parity: {chrome} not found");
        return;
    }

    // 1. Secure Window + DedicatedWorker parity (127.0.0.1 is SecureContext)
    let base = spawn_fixture_server(&[("/", "text/html; charset=utf-8", WAVE4_SECURE_PARITY_HTML)]);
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
    .expect("BrowserOxide navigate");
    let oxide_raw = page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read BrowserOxide secure report");
    let oxide_json: Value = serde_json::from_str(&oxide_raw).expect("parse BrowserOxide JSON");
    drop(page);

    let chrome_dom = dump_chrome_dom(&chrome, &url, "secure", Some(5000)).await;
    let chrome_json = extract_parity_json(&chrome_dom, "secure");

    assert_eq!(
        oxide_json["surface"], chrome_json["surface"],
        "Wave 4 Window surface mismatch vs local Chrome 148!"
    );
    assert_eq!(
        oxide_json["cryptoDesc"], chrome_json["cryptoDesc"],
        "Wave 4 window.crypto descriptor mismatch vs local Chrome 148!"
    );
    assert_eq!(
        oxide_json["behavior"], chrome_json["behavior"],
        "Wave 4 behavior mismatch vs local Chrome 148!"
    );
    assert_eq!(
        oxide_json["worker"], chrome_json["worker"],
        "Wave 4 DedicatedWorker surface/behavior mismatch vs local Chrome 148!"
    );

    // 2. Insecure context parity (`data:` in Chrome 148 vs `http://example.com/` in BrowserOxide)
    let mut insecure_page = Box::pin(Page::with_profile(
        WAVE4_INSECURE_HTML,
        "http://example.com/insecure",
        chrome_160_windows(),
    ))
    .await
    .expect("build insecure page");
    let oxide_insec_raw = insecure_page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read BrowserOxide insecure report");
    let oxide_insec: Value =
        serde_json::from_str(&oxide_insec_raw).expect("parse BrowserOxide insecure JSON");
    drop(insecure_page);

    let data_url = format!(
        "data:text/html;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(WAVE4_INSECURE_HTML.as_bytes())
    );
    let chrome_insec_dom = dump_chrome_dom(&chrome, &data_url, "insecure", None).await;
    let chrome_insec = extract_parity_json(&chrome_insec_dom, "insecure");
    assert_eq!(
        oxide_insec, chrome_insec,
        "Wave 4 insecure-context WebCrypto gating mismatch vs local Chrome 148!"
    );
}
