//! Local Google Chrome 148 differential parity test (`#[ignore]`) covering all
//! 20 Wave 1 native WebIDL interfaces.

use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::chrome_148_windows;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

/// Dedicated-thread local HTTP fixture server (keeps `op_net_fetch_sync` from
/// starving a `current_thread` Tokio runtime).
fn spawn_fixture_server(routes: &[(&'static str, &'static str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local port");
    let addr = listener.local_addr().unwrap();
    let table: Vec<(String, String)> = routes
        .iter()
        .map(|(p, b)| ((*p).to_string(), (*b).to_string()))
        .collect();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let clean = path.split('?').next().unwrap_or(path);
            let (status, ct, body) = match table.iter().find(|(p, _)| p == clean) {
                Some((_, b)) => ("200 OK", "text/html; charset=utf-8", b.as_str()),
                None => ("404 Not Found", "text/plain", "not found"),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    format!("http://127.0.0.1:{}", addr.port())
}

const CHROME_PARITY_HTML: &str = r#"<!doctype html><html><body><pre id="parity"></pre><script>
(async () => {
    const names = [
        'DOMException', 'Event', 'CustomEvent', 'ErrorEvent', 'MessageEvent',
        'PromiseRejectionEvent', 'EventTarget', 'AbortController', 'AbortSignal',
        'URL', 'URLSearchParams', 'TextEncoder', 'TextDecoder', 'Headers',
        'FormData', 'Request', 'Response', 'Blob', 'File', 'FileReader'
    ];
    const surface = {};
    for (const n of names) {
        const C = globalThis[n];
        const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
        const p = C.prototype;
        const tagDesc = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);
        const mKey = Object.getOwnPropertyNames(p).find(
            k => k !== 'constructor' && typeof Object.getOwnPropertyDescriptor(p, k)?.value === 'function'
        );
        const gKey = Object.getOwnPropertyNames(p).find(
            k => typeof Object.getOwnPropertyDescriptor(p, k)?.get === 'function'
        );
        let illegalThrows = true;
        if (gKey) {
            try { Object.getOwnPropertyDescriptor(p, gKey).get.call({}); illegalThrows = false; }
            catch (e) { illegalThrows = e instanceof TypeError; }
        } else if (mKey) {
            try { Object.getOwnPropertyDescriptor(p, mKey).value.call({}); illegalThrows = false; }
            catch (e) { illegalThrows = e instanceof TypeError; }
        }
        let extNoLeak = true;
        const probeFn = mKey ? Object.getOwnPropertyDescriptor(p, mKey).value
            : (gKey ? Object.getOwnPropertyDescriptor(p, gKey).get : null);
        if (probeFn) {
            try { globalThis.__e = probeFn; eval('class __K extends globalThis.__e {}'); extNoLeak = false; }
            catch (e) { extNoLeak = String(e.message).includes('[native code]'); }
            finally { delete globalThis.__e; }
        }
        surface[n] = {
            ctorNative: Function.prototype.toString.call(C) === `function ${n}() { [native code] }`,
            globalEnum: gDesc.enumerable,
            ctorParent: Object.getPrototypeOf(C)?.name || '',
            protoParent: Object.getPrototypeOf(p)?.constructor?.name || null,
            tag: tagDesc ? [tagDesc.value, tagDesc.writable, tagDesc.enumerable, tagDesc.configurable] : null,
            illegalThrows,
            extNoLeak,
        };
    }

    // Behavioral parity across all 20 interfaces
    const de = new DOMException('bad', 'SyntaxError');
    const et = new EventTarget();
    const etSeq = [];
    et.addEventListener('ping', (e) => { etSeq.push('a:' + e.detail); }, { once: true });
    et.addEventListener('ping', (e) => { etSeq.push('b:' + e.detail); });
    et.dispatchEvent(new CustomEvent('ping', { detail: 7 }));
    et.dispatchEvent(new CustomEvent('ping', { detail: 8 }));

    const ac = new AbortController();
    let abortedEv = false;
    ac.signal.addEventListener('abort', () => { abortedEv = true; });
    const anySig = AbortSignal.any([ac.signal]);
    ac.abort('stop');
    let throwAborted = '';
    try { ac.signal.throwIfAborted(); } catch (e) { throwAborted = String(e); }

    const u = new URL('https://example.com:443/p?b=2&a=1+2&a=3#h');
    u.searchParams.append('c', '4');
    u.searchParams.sort();
    const uHas2 = u.searchParams.has('a', '1 2');
    u.searchParams.delete('a', '1 2');
    const uHref = u.href;
    const uCanParse = [URL.canParse('https://a.test/'), URL.canParse('not a url')];
    const uParsed = URL.parse('/rel', 'https://a.test/dir/x')?.href || null;
    const uOpaque = new URL('data:text/plain,hi').origin;

    const te = new TextEncoder();
    const enc = Array.from(te.encode('A€'));
    const intoBuf = new Uint8Array(2);
    const intoRes = te.encodeInto('A€', intoBuf);
    const td = new TextDecoder('utf-8', { fatal: true });
    const dec = td.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x68, 0x69]).subarray(0));
    let tdFatalThrew = false;
    try { td.decode(new Uint8Array([0xFF])); } catch (e) { tdFatalThrew = e instanceof TypeError; }

    const h = new Headers([['X-B', '1'], ['x-a', '2']]);
    h.append('x-a', '3');
    h.append('Set-Cookie', 'a=1');
    h.append('Set-Cookie', 'b=2');
    const hEntries = Array.from(h.entries());
    const hCookies = h.getSetCookie();
    let hBadThrew = false;
    try { h.append('bad name', 'v'); } catch (e) { hBadThrew = e instanceof TypeError; }

    const fd = new FormData();
    fd.append('k', '1');
    fd.append('k', '2');
    fd.set('m', '3');
    const fdAll = fd.getAll('k');
    const fdEntries = Array.from(fd.entries());

    const rj = Response.json({ ok: 1 }, { status: 201 });
    const rjClone = rj.clone();
    const rjData = await rj.json();
    const rjCloneText = await rjClone.text();
    const rErr = Response.error();
    const rRedir = Response.redirect('https://example.com/next', 301);
    const req = new Request('https://example.com/api', { method: 'post', headers: { 'X-K': 'v' } });

    const blob = new Blob(['hello ', new Uint8Array([119, 111, 114, 108, 100])], { type: 'Text/Plain' });
    const sliced = await blob.slice(-5).text();
    const file = new File(['abc'], 'f.txt', { type: 'TEXT/PLAIN', lastModified: 1700000000000 });
    const fr = new FileReader();
    const frEvs = [];
    let frSyncState = -1;
    let frBusyErr = null;
    const frOut = await new Promise((resolve) => {
        fr.addEventListener('loadstart', () => frEvs.push('loadstart:' + fr.readyState));
        fr.addEventListener('load', () => frEvs.push('load:' + fr.readyState));
        fr.addEventListener('loadend', () => { frEvs.push('loadend:' + fr.readyState); resolve([fr.readyState, fr.result]); });
        fr.readAsDataURL(new Blob(['Hi!'], { type: 'text/plain' }));
        frSyncState = fr.readyState;
        try { fr.readAsText(new Blob(['x'])); } catch (e) { frBusyErr = [e instanceof DOMException, e.name]; }
    });
    const frWin1252 = await new Promise((resolve) => {
        const r = new FileReader();
        r.onloadend = () => resolve(r.result);
        r.readAsText(new Blob([new Uint8Array([0x80])]), 'windows-1252');
    });
    const frAbortLog = [];
    const frAb = new FileReader();
    frAb.onabort = () => frAbortLog.push('abort:' + frAb.readyState);
    frAb.onloadend = () => frAbortLog.push('loadend:' + frAb.readyState);
    frAb.readAsText(new Blob(['abc']));
    frAb.abort();
    frAbortLog.push('after:' + frAb.readyState);

    const report = {
        surface,
        behavior: {
            domEx: [de instanceof Error, de.name, de.message, de.code],
            etSeq,
            abort: [abortedEv, ac.signal.aborted, anySig.aborted, throwAborted],
            url: [uHas2, uHref, uCanParse, uParsed, uOpaque],
            encoding: [te.encoding, enc, intoRes.read, intoRes.written, dec, tdFatalThrew],
            headers: [h.get('x-a'), hEntries, hCookies, hBadThrew],
            formData: [fdAll, fdEntries],
            fetchTypes: [
                rj.status, rj.ok, rj.bodyUsed, rj.headers instanceof Headers,
                rj.headers.get('content-type'), rjData.ok, rjCloneText,
                rErr.type, rErr.status, rRedir.status, rRedir.headers.get('location'),
                req.method, req.url, req.headers.get('x-k'), req.signal instanceof AbortSignal,
            ],
            fileApi: [
                blob.size, blob.type, sliced,
                file instanceof Blob, file.name, file.type, file.lastModified,
                frSyncState, frBusyErr, frEvs, frOut, frWin1252, frAbortLog,
            ],
        },
    };
    const el = document.getElementById('parity');
    el.textContent = JSON.stringify(report);
    el.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

#[tokio::test]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave1_webidl_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !std::path::Path::new(&chrome).exists() {
        eprintln!("skipping chrome_wave1_webidl_parity: {chrome} not found");
        return;
    }

    let base = spawn_fixture_server(&[("/", CHROME_PARITY_HTML)]);
    let url = format!("{base}/");

    // 1. Run in BrowserOxide
    let wait = SpaWaitOptions {
        wait_for_selector: Some("#parity[data-ready='1']".into()),
        ..Default::default()
    };
    let profile = chrome_148_windows();
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &url,
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        Some(&wait),
    )
    .await
    .expect("BrowserOxide navigate");
    let oxide_raw = page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read BrowserOxide report");
    let oxide_json: Value = serde_json::from_str(&oxide_raw).expect("parse BrowserOxide JSON");

    // 2. Run in local Chrome 148 with clean isolated profile and no D-Bus hang
    let profile_dir =
        std::env::temp_dir().join(format!("bo_webidl_chrome_parity_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&profile_dir);
    let user_data_arg = format!("--user-data-dir={}", profile_dir.display());
    let args = [
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--no-proxy-server",
        "--mute-audio",
        "--no-first-run",
        &user_data_arg,
        "--virtual-time-budget=5000",
        "--dump-dom",
        &url,
    ];
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(&chrome)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .args(args)
            .output(),
    )
    .await;
    let _ = std::fs::remove_dir_all(&profile_dir);
    let out = out
        .expect("local google-chrome timed out")
        .expect("launch google-chrome");
    assert!(
        out.status.success(),
        "Chrome exited with error: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dom = String::from_utf8_lossy(&out.stdout);
    let marker = r#"<pre id="parity" data-ready="1">"#;
    let pos = dom
        .find(marker)
        .unwrap_or_else(|| panic!("Chrome missing parity report:\n{dom}"));
    let rest = &dom[pos + marker.len()..];
    // Chrome `--dump-dom` HTML-escapes `&`, `<`, `>` inside `<pre>` text nodes.
    let chrome_raw = rest[..rest.find("</pre>").unwrap()]
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let chrome_json: Value = serde_json::from_str(&chrome_raw).expect("parse Chrome JSON");

    assert_eq!(
        oxide_json, chrome_json,
        "BrowserOxide Wave 1 WebIDL diverged from Chrome 148!"
    );
}
