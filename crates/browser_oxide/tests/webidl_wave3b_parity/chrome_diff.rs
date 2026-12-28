//! Local Google Chrome differential parity test (`#[ignore]`) covering all
//! 17 standard Wave 3B native Core DOM WebIDL interfaces.

use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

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

const WAVE3B_CHROME_PARITY_HTML: &str = r#"<!doctype html><html><head><title>Wave3B Parity</title></head><body>
<div id="host" class="card" data-first-name="Ada" disabled=""><span id="s1">One</span><!--c1--><b id="s2">Two</b></div>
<template id="tpl"><em class="in">TplText</em></template>
<svg width="100" height="30"><g id="sg"><text id="st" x="2" y="18">SVG</text></g></svg>
<pre id="parity"></pre>
<script>
(async () => {
    const names = [
        'Node', 'Attr', 'NamedNodeMap',
        'CharacterData', 'Text', 'Comment',
        'DocumentType', 'DocumentFragment', 'ShadowRoot',
        'Element', 'DOMStringMap',
        'HTMLElement', 'SVGElement',
        'Document', 'HTMLDocument',
        'HTMLTemplateElement', 'HTMLIFrameElement',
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

    // 1. Attr + NamedNodeMap + React 19 empty-string removeAttributeNode loop
    const host = document.getElementById('host');
    const disAttr = host.getAttributeNode('disabled');
    const scratch = document.createElement('div');
    scratch.setAttribute('a', '');
    scratch.setAttribute('b', '2');
    let clearedCount = 0;
    for (var map = scratch.attributes; map.length; ) {
        scratch.removeAttributeNode(map[0]);
        clearedCount++;
    }
    const attrNamedNodeMap = [
        host.attributes instanceof NamedNodeMap,
        host.attributes === host.attributes,
        disAttr instanceof Attr,
        disAttr instanceof Node,
        disAttr.nodeType,
        disAttr.value,
        disAttr.ownerElement === host,
        clearedCount,
        scratch.attributes.length,
    ];

    // 2. DOMStringMap (dataset) + Element
    const ds = host.dataset;
    ds.lastName = 'Lovelace';
    const datasetElement = [
        ds instanceof DOMStringMap,
        ds === host.dataset,
        ds.firstName,
        host.getAttribute('data-last-name'),
        host.tagName,
        host.localName,
        host.matches('#host.card'),
        document.getElementById('s1').closest('#host') === host,
    ];

    // 3. CharacterData / Text / Comment
    const cmt = new Comment('hello');
    cmt.appendData('!');
    cmt.replaceData(0, 5, 'hi');
    const txt = new Text('abcdef');
    const frag = new DocumentFragment();
    frag.appendChild(txt);
    const tail = txt.splitText(2);
    const characterDataComment = [
        cmt instanceof Comment,
        cmt instanceof CharacterData,
        cmt instanceof Node,
        cmt.nodeType,
        cmt.data,
        cmt.length,
        txt instanceof Text,
        txt.data,
        tail.data,
        frag.childNodes.length,
    ];

    // 4. HTMLTemplateElement + ShadowRoot
    const tpl = document.getElementById('tpl');
    const tplClone = tpl.cloneNode(true);
    const shHost = document.createElement('div');
    const sr = shHost.attachShadow({ mode: 'open' });
    sr.innerHTML = '<i>s</i>';
    const templateShadow = [
        tpl instanceof HTMLTemplateElement,
        tpl.content instanceof DocumentFragment,
        tpl.content === tpl.content,
        tplClone.content.querySelector('.in')?.textContent,
        sr instanceof ShadowRoot,
        sr instanceof DocumentFragment,
        sr.mode,
        sr.host === shHost,
        shHost.shadowRoot === sr,
        sr.querySelector('i')?.textContent,
    ];

    // 5. SVGElement + Document + HTMLDocument + HTMLIFrameElement
    // Note: Chrome returns `SVGRect` from `getBBox()` while Wave 3B returns
    // native `DOMRect` (until SVG geometry interfaces land), so compare the
    // geometry object's numeric fields here and assert `DOMRect` in dom_tests.
    const sg = document.getElementById('sg');
    const st = document.getElementById('st');
    const bbox = sg.getBBox();
    const fr = document.createElement('iframe');
    const docDesc = Object.getOwnPropertyDescriptor(window, 'document');
    const svgAndDocument = [
        sg instanceof SVGElement,
        sg instanceof Element,
        typeof bbox === 'object' && bbox !== null
            && typeof bbox.x === 'number' && typeof bbox.y === 'number'
            && typeof bbox.width === 'number' && typeof bbox.height === 'number',
        bbox.width > 0,
        st.getComputedTextLength() > 0,
        document instanceof HTMLDocument,
        document instanceof Document,
        document instanceof Node,
        document instanceof EventTarget,
        docDesc.enumerable,
        docDesc.configurable,
        typeof docDesc.get === 'function',
        document.title,
        document.nodeType,
        fr instanceof HTMLIFrameElement,
        fr instanceof HTMLElement,
    ];

    const report = {
        surface,
        behavior: {
            attrNamedNodeMap,
            datasetElement,
            characterDataComment,
            templateShadow,
            svgAndDocument,
        },
    };
    const out = document.getElementById('parity');
    out.textContent = JSON.stringify(report);
    out.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

#[tokio::test]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave3b_webidl_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !std::path::Path::new(&chrome).exists() {
        eprintln!("skipping chrome_wave3b_webidl_parity: {chrome} not found");
        return;
    }

    let base = spawn_fixture_server(&[("/", WAVE3B_CHROME_PARITY_HTML)]);
    let url = format!("{base}/");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#parity[data-ready='1']".into()),
        ..Default::default()
    };
    let profile = chrome_160_windows();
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

    let profile_dir =
        std::env::temp_dir().join(format!("bo_webidl_w3b_parity_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile_dir);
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
        .expect("spawn local google-chrome");
    assert!(
        out.status.success(),
        "google-chrome exited non-zero: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dom = String::from_utf8_lossy(&out.stdout);
    let marker = r#"<pre id="parity" data-ready="1">"#;
    let start = dom
        .find(marker)
        .unwrap_or_else(|| panic!("Chrome DOM missing ready #parity marker; len={}", dom.len()))
        + marker.len();
    let end = dom[start..]
        .find("</pre>")
        .expect("Chrome DOM missing </pre>")
        + start;
    let chrome_raw = dom[start..end]
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    let chrome_json: Value = serde_json::from_str(&chrome_raw)
        .unwrap_or_else(|e| panic!("parse Chrome JSON ({e}): {chrome_raw}"));

    assert_eq!(
        oxide_json["surface"], chrome_json["surface"],
        "Wave 3B surface mismatch vs local Chrome!"
    );
    assert_eq!(
        oxide_json["behavior"], chrome_json["behavior"],
        "Wave 3B behavior mismatch vs local Chrome!"
    );
}
