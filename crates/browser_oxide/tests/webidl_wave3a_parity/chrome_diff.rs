//! Local Google Chrome differential parity test (`#[ignore]`) covering all
//! 36 standard Wave 3A native WebIDL interfaces across Collections, Range &
//! Selection, CSSOM, Web Audio, and Web Speech Synthesis.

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

const WAVE3A_CHROME_PARITY_HTML: &str = r#"<!doctype html><html><head>
<style>.card { color: rgb(10, 20, 30); display: block; }</style>
</head><body>
<div id="host" class="card alpha" style="margin-top: 12px"><span id="t1">Hello</span> <b id="t2">World</b></div>
<pre id="parity"></pre>
<script>
(async () => {
    const names = [
        'DOMTokenList', 'NodeList', 'HTMLCollection',
        'AbstractRange', 'StaticRange', 'Range', 'DOMRectList', 'Selection',
        'CSSStyleDeclaration', 'StyleSheet', 'CSSStyleSheet', 'StyleSheetList',
        'CSSRule', 'CSSStyleRule', 'CSSRuleList',
        'MediaQueryList', 'MediaQueryListEvent',
        'AudioBuffer', 'AudioParam', 'AudioNode', 'AudioDestinationNode',
        'GainNode', 'DynamicsCompressorNode', 'BiquadFilterNode', 'AnalyserNode',
        'AudioScheduledSourceNode', 'OscillatorNode', 'AudioBufferSourceNode',
        'BaseAudioContext', 'AudioContext', 'OfflineAudioContext',
        'OfflineAudioCompletionEvent',
        'SpeechSynthesis', 'SpeechSynthesisUtterance',
        'SpeechSynthesisVoice', 'SpeechSynthesisEvent',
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

    // 1. Collections
    const host = document.getElementById('host');
    const cl = host.classList;
    cl.add('beta');
    const qsa = document.querySelectorAll('#host > *');
    const kids = host.children;
    const collections = [
        cl instanceof DOMTokenList,
        cl === host.classList,
        cl.length,
        cl.contains('alpha'),
        cl.contains('beta'),
        Array.from(cl),
        qsa instanceof NodeList,
        qsa.length,
        kids instanceof HTMLCollection,
        kids.length,
        kids.namedItem('t2') === document.getElementById('t2'),
    ];

    // 2. Range & Selection
    const rng = document.createRange();
    rng.selectNodeContents(document.getElementById('t1'));
    const rects = rng.getClientRects();
    const sel = window.getSelection();
    sel.removeAllRanges();
    sel.addRange(rng);
    const rangeSelection = [
        rng instanceof Range,
        rng instanceof AbstractRange,
        rng.toString(),
        rects instanceof DOMRectList,
        sel instanceof Selection,
        sel.rangeCount,
        sel.getRangeAt(0) === rng,
    ];

    // 3. CSSOM & MediaQueryList
    const cs = getComputedStyle(host);
    const sheets = document.styleSheets;
    const mql = matchMedia('(min-width: 1px)');
    const mqlEv = new MediaQueryListEvent('change', { media: 'screen', matches: true });
    const cssom = [
        host.style instanceof CSSStyleDeclaration,
        host.style.getPropertyValue('margin-top'),
        cs instanceof CSSStyleDeclaration,
        cs.display,
        sheets instanceof StyleSheetList,
        sheets.length >= 1,
        sheets[0] instanceof CSSStyleSheet,
        sheets[0].cssRules instanceof CSSRuleList,
        sheets[0].cssRules[0] instanceof CSSStyleRule,
        mql instanceof MediaQueryList,
        mql instanceof EventTarget,
        mql.matches,
        mqlEv instanceof Event,
        mqlEv.media,
        mqlEv.matches,
    ];

    // 4. Web Audio
    const ab = new AudioBuffer({ numberOfChannels: 2, length: 32, sampleRate: 48000 });
    ab.copyToChannel(new Float32Array([0.25, -0.5]), 1, 2);
    const outArr = new Float32Array(2);
    ab.copyFromChannel(outArr, 1, 2);
    const ac = new AudioContext({ sampleRate: 48000 });
    const gain = ac.createGain();
    const bq = ac.createBiquadFilter();
    bq.type = 'lowpass';
    bq.frequency.value = 1000;
    bq.Q.value = 0.7071;
    const mag = new Float32Array(1);
    const phase = new Float32Array(1);
    bq.getFrequencyResponse(new Float32Array([0]), mag, phase);
    const an = ac.createAnalyser();
    const oac = new OfflineAudioContext({ numberOfChannels: 1, length: 64, sampleRate: 44100 });
    let completeEvOk = false;
    oac.oncomplete = (ev) => {
        completeEvOk = (ev instanceof OfflineAudioCompletionEvent)
            && (ev instanceof Event)
            && (ev.renderedBuffer instanceof AudioBuffer)
            && ev.renderedBuffer.length === 64;
    };
    const rendered = await oac.startRendering();
    await ac.close();
    const audio = [
        ab instanceof AudioBuffer,
        ab.duration === 32 / 48000,
        outArr[0] === 0.25 && outArr[1] === -0.5,
        ac instanceof AudioContext,
        ac instanceof BaseAudioContext,
        ac instanceof EventTarget,
        ac.sampleRate,
        ac.destination instanceof AudioDestinationNode,
        gain instanceof GainNode,
        gain.gain instanceof AudioParam,
        Math.abs(mag[0] - 1) < 0.01,
        an instanceof AnalyserNode,
        an.fftSize,
        an.frequencyBinCount,
        rendered instanceof AudioBuffer,
        rendered.length,
        completeEvOk,
        oac.state,
    ];

    // 5. Speech Synthesis
    const utt = new SpeechSynthesisUtterance('parity');
    const sse = new SpeechSynthesisEvent('start', { utterance: utt, charIndex: 2, name: 'w' });
    const speech = [
        speechSynthesis instanceof SpeechSynthesis,
        speechSynthesis instanceof EventTarget,
        Object.getOwnPropertyNames(speechSynthesis).length,
        Array.isArray(speechSynthesis.getVoices()),
        utt instanceof SpeechSynthesisUtterance,
        utt instanceof EventTarget,
        utt.text,
        utt.volume,
        sse instanceof SpeechSynthesisEvent,
        sse instanceof Event,
        sse.utterance === utt,
        sse.charIndex,
        sse.name,
    ];

    const report = {
        surface,
        behavior: { collections, rangeSelection, cssom, audio, speech },
    };
    const out = document.getElementById('parity');
    out.textContent = JSON.stringify(report);
    out.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

#[tokio::test]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave3a_webidl_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !std::path::Path::new(&chrome).exists() {
        eprintln!("skipping chrome_wave3a_webidl_parity: {chrome} not found");
        return;
    }

    let base = spawn_fixture_server(&[("/", WAVE3A_CHROME_PARITY_HTML)]);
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
        std::env::temp_dir().join(format!("bo_webidl_w3a_parity_{}", std::process::id()));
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
        "Wave 3A surface mismatch vs local Chrome!"
    );
    assert_eq!(
        oxide_json["behavior"], chrome_json["behavior"],
        "Wave 3A behavior mismatch vs local Chrome!"
    );
}
