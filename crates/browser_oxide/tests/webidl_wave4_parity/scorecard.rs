//! Full Chrome 148 WebIDL Surface Differential Scorecard (Waves 1–4):
//! audits ALL 119 native V8 WebIDL interfaces (+ 4 aliases = 123 native globals)
//! across both Secure Window and DedicatedWorker against local Chrome 148, and
//! prints a domain-categorized coverage report over Chrome 148's complete global
//! interface surface.

use super::chrome_diff::{dump_chrome_dom, extract_parity_json, spawn_fixture_server};
use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// All 123 cumulative native V8 WebIDL globals installed across Waves 1–4
/// (`(name, wave, exposed_in_worker, is_alias)`).
const ALL_123_NATIVE_GLOBALS: &[(&str, &str, bool, bool)] = &[
    // Wave 1 (20 — all [Exposed=(Window,Worker)])
    ("DOMException", "Wave1", true, false),
    ("EventTarget", "Wave1", true, false),
    ("Event", "Wave1", true, false),
    ("CustomEvent", "Wave1", true, false),
    ("ErrorEvent", "Wave1", true, false),
    ("MessageEvent", "Wave1", true, false),
    ("PromiseRejectionEvent", "Wave1", true, false),
    ("AbortSignal", "Wave1", true, false),
    ("AbortController", "Wave1", true, false),
    ("URL", "Wave1", true, false),
    ("URLSearchParams", "Wave1", true, false),
    ("TextEncoder", "Wave1", true, false),
    ("TextDecoder", "Wave1", true, false),
    ("Blob", "Wave1", true, false),
    ("File", "Wave1", true, false),
    ("FileReader", "Wave1", true, false),
    ("FormData", "Wave1", true, false),
    ("Headers", "Wave1", true, false),
    ("Request", "Wave1", true, false),
    ("Response", "Wave1", true, false),
    // Wave 2 (28 standard + 2 Window-only aliases)
    ("DOMRectReadOnly", "Wave2", true, false),
    ("DOMRect", "Wave2", true, false),
    ("DOMPointReadOnly", "Wave2", true, false),
    ("DOMPoint", "Wave2", true, false),
    ("DOMMatrixReadOnly", "Wave2", true, false),
    ("DOMMatrix", "Wave2", true, false),
    ("DOMQuad", "Wave2", true, false),
    ("WebKitCSSMatrix", "Wave2", false, true),
    ("MessageChannel", "Wave2", true, false),
    ("MessagePort", "Wave2", true, false),
    ("History", "Wave2", false, false),
    ("Location", "Wave2", false, false),
    ("Storage", "Wave2", false, false),
    ("StorageEvent", "Wave2", false, false),
    ("MutationObserver", "Wave2", false, false),
    ("MutationRecord", "Wave2", false, false),
    ("WebKitMutationObserver", "Wave2", false, true),
    ("ResizeObserver", "Wave2", false, false),
    ("ResizeObserverEntry", "Wave2", false, false),
    ("ResizeObserverSize", "Wave2", false, false),
    ("IntersectionObserver", "Wave2", false, false),
    ("IntersectionObserverEntry", "Wave2", false, false),
    ("Performance", "Wave2", true, false),
    ("PerformanceEntry", "Wave2", true, false),
    ("PerformanceMark", "Wave2", true, false),
    ("PerformanceMeasure", "Wave2", true, false),
    ("PerformanceResourceTiming", "Wave2", true, false),
    ("PerformanceNavigationTiming", "Wave2", false, false),
    ("PerformanceObserver", "Wave2", true, false),
    ("PerformanceObserverEntryList", "Wave2", true, false),
    // Wave 3A (36 standard + 2 Window-only webkit Audio aliases)
    ("DOMTokenList", "Wave3A", false, false),
    ("NodeList", "Wave3A", false, false),
    ("HTMLCollection", "Wave3A", false, false),
    ("AbstractRange", "Wave3A", false, false),
    ("StaticRange", "Wave3A", false, false),
    ("Range", "Wave3A", false, false),
    ("DOMRectList", "Wave3A", false, false),
    ("Selection", "Wave3A", false, false),
    ("CSSStyleDeclaration", "Wave3A", false, false),
    ("StyleSheet", "Wave3A", false, false),
    ("CSSStyleSheet", "Wave3A", false, false),
    ("StyleSheetList", "Wave3A", false, false),
    ("CSSRule", "Wave3A", false, false),
    ("CSSStyleRule", "Wave3A", false, false),
    ("CSSRuleList", "Wave3A", false, false),
    ("MediaQueryList", "Wave3A", false, false),
    ("MediaQueryListEvent", "Wave3A", false, false),
    ("AudioBuffer", "Wave3A", false, false),
    ("AudioParam", "Wave3A", false, false),
    ("AudioNode", "Wave3A", false, false),
    ("AudioDestinationNode", "Wave3A", false, false),
    ("GainNode", "Wave3A", false, false),
    ("DynamicsCompressorNode", "Wave3A", false, false),
    ("BiquadFilterNode", "Wave3A", false, false),
    ("AnalyserNode", "Wave3A", false, false),
    ("AudioScheduledSourceNode", "Wave3A", false, false),
    ("OscillatorNode", "Wave3A", false, false),
    ("AudioBufferSourceNode", "Wave3A", false, false),
    ("BaseAudioContext", "Wave3A", false, false),
    ("AudioContext", "Wave3A", false, false),
    ("OfflineAudioContext", "Wave3A", false, false),
    ("OfflineAudioCompletionEvent", "Wave3A", false, false),
    ("webkitAudioContext", "Wave3A", false, true),
    ("webkitOfflineAudioContext", "Wave3A", false, true),
    ("SpeechSynthesis", "Wave3A", false, false),
    ("SpeechSynthesisUtterance", "Wave3A", false, false),
    ("SpeechSynthesisVoice", "Wave3A", false, false),
    ("SpeechSynthesisEvent", "Wave3A", false, false),
    // Wave 3B (17 — all [Exposed=Window])
    ("Node", "Wave3B", false, false),
    ("Attr", "Wave3B", false, false),
    ("NamedNodeMap", "Wave3B", false, false),
    ("CharacterData", "Wave3B", false, false),
    ("Text", "Wave3B", false, false),
    ("Comment", "Wave3B", false, false),
    ("DocumentType", "Wave3B", false, false),
    ("DocumentFragment", "Wave3B", false, false),
    ("ShadowRoot", "Wave3B", false, false),
    ("Element", "Wave3B", false, false),
    ("DOMStringMap", "Wave3B", false, false),
    ("HTMLElement", "Wave3B", false, false),
    ("SVGElement", "Wave3B", false, false),
    ("Document", "Wave3B", false, false),
    ("HTMLDocument", "Wave3B", false, false),
    ("HTMLTemplateElement", "Wave3B", false, false),
    ("HTMLIFrameElement", "Wave3B", false, false),
    // Wave 4 (18 — all [Exposed=(Window,Worker)])
    ("ReadableStream", "Wave4", true, false),
    ("ReadableStreamDefaultReader", "Wave4", true, false),
    ("ReadableStreamBYOBReader", "Wave4", true, false),
    ("ReadableStreamDefaultController", "Wave4", true, false),
    ("ReadableByteStreamController", "Wave4", true, false),
    ("ReadableStreamBYOBRequest", "Wave4", true, false),
    ("WritableStream", "Wave4", true, false),
    ("WritableStreamDefaultWriter", "Wave4", true, false),
    ("WritableStreamDefaultController", "Wave4", true, false),
    ("TransformStream", "Wave4", true, false),
    ("TransformStreamDefaultController", "Wave4", true, false),
    ("ByteLengthQueuingStrategy", "Wave4", true, false),
    ("CountQueuingStrategy", "Wave4", true, false),
    ("CompressionStream", "Wave4", true, false),
    ("DecompressionStream", "Wave4", true, false),
    ("Crypto", "Wave4", true, false),
    ("SubtleCrypto", "Wave4", true, false),
    ("CryptoKey", "Wave4", true, false),
];

const SCORECARD_HTML: &str = r#"<!doctype html><html><body><pre id="parity"></pre><script>
(async () => {
    const winCtors = Object.getOwnPropertyNames(window).filter(k => {
        const c = k.charCodeAt(0);
        return ((c >= 65 && c <= 90) || k.startsWith('webkit')) && typeof window[k] === 'function';
    }).sort();

    const probeNames = __NATIVE_LIST__;
    const nativeAudit = {};
    for (const n of probeNames) {
        const C = globalThis[n];
        if (typeof C !== 'function') { nativeAudit[n] = null; continue; }
        const p = C.prototype;
        const parentProto = p ? Object.getPrototypeOf(p) : null;
        const parentName = parentProto && parentProto.constructor ? parentProto.constructor.name : null;
        nativeAudit[n] = {
            ctorNative: Function.prototype.toString.call(C) === `function ${C.name}() { [native code] }`,
            len: C.length,
            tag: p ? p[Symbol.toStringTag] : null,
            parentName,
        };
    }

    const workerSrc = `
        const ctors = Object.getOwnPropertyNames(self).filter(k => {
            const c = k.charCodeAt(0);
            return ((c >= 65 && c <= 90) || k.startsWith('webkit')) && typeof self[k] === 'function';
        }).sort();
        postMessage(JSON.stringify({ ctors }));
    `;
    const wUrl = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
    const worker = await new Promise((resolve, reject) => {
        const w = new Worker(wUrl);
        w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(wUrl); resolve(JSON.parse(e.data)); };
        w.onerror = (e) => { w.terminate(); URL.revokeObjectURL(wUrl); reject(new Error(e.message || 'worker error')); };
    });

    const out = document.getElementById('parity');
    out.textContent = JSON.stringify({ winCtors, workerCtors: worker.ctors, nativeAudit });
    out.setAttribute('data-ready', '1');
})().catch((e) => {
    const out = document.getElementById('parity');
    out.textContent = JSON.stringify({ err: String(e && e.stack || e) });
    out.setAttribute('data-ready', '1');
});
</script></body></html>"#;

fn classify_domain(name: &str) -> &'static str {
    if name.starts_with("GPU") || name.starts_with("WGSL") {
        "WebGPU"
    } else if name.starts_with("XR") {
        "WebXR"
    } else if name.starts_with("RTC") {
        "WebRTC"
    } else if name.starts_with("SVG") {
        "SVG"
    } else if name.starts_with("HTML") {
        "HTML Elements"
    } else if name.starts_with("CSS") || name.starts_with("Style") {
        "CSS / Houdini"
    } else if name.starts_with("IDB")
        || name.starts_with("FileSystem")
        || name.starts_with("Storage")
        || name.starts_with("Cache")
    {
        "Storage / FS / IDB"
    } else if name.starts_with("USB")
        || name.starts_with("HID")
        || name.starts_with("Serial")
        || name.starts_with("Bluetooth")
        || name.starts_with("Gamepad")
        || name.contains("Sensor")
    {
        "Device / Hardware / Sensors"
    } else if name.starts_with("Media")
        || name.starts_with("Audio")
        || name.starts_with("Video")
        || name.starts_with("Image")
        || name.starts_with("TextTrack")
        || name.starts_with("Canvas")
        || name.starts_with("WebGL")
    {
        "Media / Audio / Graphics"
    } else if name.contains("Credential")
        || name.starts_with("Payment")
        || name.starts_with("Authenticator")
        || name.starts_with("Identity")
        || name.starts_with("Trusted")
    {
        "Auth / Payment / Security"
    } else if name.starts_with("Navigation")
        || name.starts_with("Performance")
        || name.starts_with("ServiceWorker")
    {
        "Navigation / Perf / SW"
    } else if name.ends_with("Event") {
        "Events"
    } else {
        "Other"
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_full_webidl_surface_scorecard() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    if !std::path::Path::new(&chrome).exists() {
        eprintln!("skipping chrome_full_webidl_surface_scorecard: {chrome} not found");
        return;
    }

    let std_count = ALL_123_NATIVE_GLOBALS.iter().filter(|x| !x.3).count();
    assert_eq!(std_count, 119, "expected 119 standard native interfaces");
    assert_eq!(
        ALL_123_NATIVE_GLOBALS.len(),
        123,
        "expected 123 native globals"
    );

    let list_json = serde_json::to_string(
        &ALL_123_NATIVE_GLOBALS
            .iter()
            .map(|(n, _, _, _)| *n)
            .collect::<Vec<_>>(),
    )
    .expect("serialize native list");
    let html_owned = SCORECARD_HTML.replace("__NATIVE_LIST__", &list_json);

    let base = spawn_fixture_server(&[("/", "text/html; charset=utf-8", html_owned.as_str())]);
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
        .expect("read BrowserOxide scorecard");
    let oxide: Value = serde_json::from_str(&oxide_raw).expect("parse BrowserOxide JSON");
    drop(page);

    let chrome_dom = dump_chrome_dom(&chrome, &url, "scorecard", Some(5000)).await;
    let chrome_val = extract_parity_json(&chrome_dom, "scorecard");

    // 1. Assert 100% parity on ALL 123 native V8 WebIDL globals (Waves 1–4)
    let oxide_worker: BTreeSet<String> = oxide["workerCtors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let chrome_worker: BTreeSet<String> = chrome_val["workerCtors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();

    let mut mismatches = Vec::new();
    for &(name, wave, in_worker, is_alias) in ALL_123_NATIVE_GLOBALS {
        let ox = &oxide["nativeAudit"][name];
        let ch = &chrome_val["nativeAudit"][name];
        if is_alias && ch.is_null() {
            // Safari/WebKit-compat aliases (webkitAudioContext / webkitOfflineAudioContext)
            // removed in Chrome 148 Linux: assert they remain native Window-only aliases here.
            if ox["ctorNative"] != Value::Bool(true) {
                mismatches.push(format!(
                    "[{wave}] {name} WebKit alias not native: oxide={ox}"
                ));
            }
        } else if ox != ch {
            mismatches.push(format!(
                "[{wave}] {name} Window mismatch: oxide={ox} chrome={ch}"
            ));
        }
        let ox_w = oxide_worker.contains(name);
        let ch_w = chrome_worker.contains(name);
        if ox_w != in_worker || (!is_alias && ox_w != ch_w) {
            mismatches.push(format!(
                "[{wave}] {name} Worker exposure mismatch: oxide={ox_w} expected={in_worker} chrome={ch_w}"
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "Full Waves 1–4 WebIDL parity mismatches ({}):\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );

    // 2. Compute & print Full Chrome 148 Surface Coverage Scorecard
    let oxide_win: BTreeSet<String> = oxide["winCtors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let chrome_win: BTreeSet<String> = chrome_val["winCtors"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let native_set: BTreeSet<&str> = ALL_123_NATIVE_GLOBALS
        .iter()
        .map(|(n, _, _, _)| *n)
        .collect();

    let win_covered = chrome_win.iter().filter(|k| oxide_win.contains(*k)).count();
    let win_native = chrome_win
        .iter()
        .filter(|k| native_set.contains(k.as_str()))
        .count();
    let win_js_or_v8 = win_covered.saturating_sub(win_native);
    let worker_covered = chrome_worker
        .iter()
        .filter(|k| oxide_worker.contains(*k))
        .count();
    let worker_native = chrome_worker
        .iter()
        .filter(|k| native_set.contains(k.as_str()))
        .count();

    let mut missing_by_domain: BTreeMap<&'static str, usize> = BTreeMap::new();
    for k in &chrome_win {
        if !oxide_win.contains(k) {
            *missing_by_domain.entry(classify_domain(k)).or_default() += 1;
        }
    }

    eprintln!("\n=== FULL CHROME 148 WEBIDL SURFACE DIFFERENTIAL SCORECARD (WAVES 1–4) ===");
    eprintln!("Cumulative Native V8 WebIDL Globals: 119 standard + 4 aliases = 123 (100% parity vs Chrome 148)");
    eprintln!(
        "Window Surface : Chrome={} | Oxide Covered={} ({:.1}%) [Native V8={}, JS/V8-Builtin={}] | Missing={}",
        chrome_win.len(),
        win_covered,
        (win_covered as f64 / chrome_win.len().max(1) as f64) * 100.0,
        win_native,
        win_js_or_v8,
        chrome_win.len().saturating_sub(win_covered),
    );
    eprintln!(
        "Worker Surface : Chrome={} | Oxide Covered={} ({:.1}%) [Native V8={}] | Missing={}",
        chrome_worker.len(),
        worker_covered,
        (worker_covered as f64 / chrome_worker.len().max(1) as f64) * 100.0,
        worker_native,
        chrome_worker.len().saturating_sub(worker_covered),
    );
    eprintln!("Missing Window Chrome Interfaces by Domain:");
    for (dom, cnt) in &missing_by_domain {
        eprintln!("  - {dom:26}: {cnt}");
    }
    eprintln!("=========================================================================\n");
}
