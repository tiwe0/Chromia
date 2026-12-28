//! 3-layer Chrome 160 User-Agent Client Hints consistency tests.
//!
//! Verifies that HTTP `Sec-CH-UA*` headers, `window.navigator.userAgentData`,
//! and `WorkerNavigator.userAgentData` emit byte-identical brands, versions,
//! GREASE ordering, mobile flag, platform, and formFactors on both Desktop
//! (`chrome_160_macos`) and Android (`pixel_9_pro_chrome_160`), as well as
//! dynamic GREASE on legacy `chrome_148_macos`.

use browser_oxide::net::headers::{chrome_headers_fetch, chrome_headers_with_accept_ch};
use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::{chrome_148_macos, chrome_160_macos, pixel_9_pro_chrome_160};
use browser_oxide::stealth::ua_ch::{
    format_sec_ch_ua, format_sec_ch_ua_full_version_list, CHROME_ANDROID_FULL_VERSION,
    CHROME_DESKTOP_FULL_VERSION, CHROME_MAJOR,
};
use browser_oxide::stealth::StealthProfile;
use browser_oxide::Page;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn format_brands_rfc8941(list: &Value) -> String {
    list.as_array()
        .expect("brand list must be JSON array")
        .iter()
        .map(|entry| {
            format!(
                "\"{}\";v=\"{}\"",
                entry["brand"].as_str().unwrap(),
                entry["version"].as_str().unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

type CapturedHeaders = Arc<Mutex<HashMap<String, HashMap<String, String>>>>;

/// Spawn a dedicated-thread local HTTP server that records incoming request
/// headers for `/` and `/api`, returning minimal HTML that triggers `fetch('/api')`.
fn spawn_header_capture_server() -> (String, CapturedHeaders) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local port");
    let addr = listener.local_addr().unwrap();
    let captured: CapturedHeaders = Arc::new(Mutex::new(HashMap::new()));
    let cap_clone = Arc::clone(&captured);

    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                continue;
            }
            let raw = String::from_utf8_lossy(&buf[..n]);
            let mut lines = raw.lines();
            let path = lines
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/")
                .to_string();
            let mut hdrs = HashMap::new();
            for line in lines {
                if line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                }
            }
            cap_clone.lock().unwrap().insert(path.clone(), hdrs);

            let (ct, body) = if path == "/api" {
                ("application/json", r#"{"ok":true}"#)
            } else {
                (
                    "text/html; charset=utf-8",
                    r#"<!doctype html><html><body><script>fetch('/api');</script></body></html>"#,
                )
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), captured)
}

/// Evaluate `window.navigator.userAgentData` AND `WorkerNavigator.userAgentData`
/// inside a secure-context page configured with `profile`.
async fn capture_window_and_worker_uach(profile: StealthProfile) -> (Value, Value) {
    let mut page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://example.com/",
        profile,
    )
    .await
    .expect("build secure page");

    let probe = r#"
        (async () => {
            const hints = [
                'architecture', 'bitness', 'brands', 'formFactors',
                'fullVersionList', 'mobile', 'model', 'platform',
                'platformVersion', 'uaFullVersion', 'wow64',
            ];
            const winHi = await navigator.userAgentData.getHighEntropyValues(hints);
            const winSnap = {
                ua: navigator.userAgent,
                brands: navigator.userAgentData.brands,
                brandsRepeat: navigator.userAgentData.brands,
                mobile: navigator.userAgentData.mobile,
                platform: navigator.userAgentData.platform,
                toJson: navigator.userAgentData.toJSON(),
                hi: winHi,
            };

            const workerSrc = `
                (async () => {
                    const hints = ${JSON.stringify(hints)};
                    const hi = await navigator.userAgentData.getHighEntropyValues(hints);
                    postMessage(JSON.stringify({
                        ua: navigator.userAgent,
                        brands: navigator.userAgentData.brands,
                        brandsRepeat: navigator.userAgentData.brands,
                        mobile: navigator.userAgentData.mobile,
                        platform: navigator.userAgentData.platform,
                        toJson: navigator.userAgentData.toJSON(),
                        hi,
                    }));
                })();
            `;
            const url = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
            const workerSnap = await new Promise((resolve, reject) => {
                const w = new Worker(url);
                w.onmessage = (e) => {
                    w.terminate();
                    URL.revokeObjectURL(url);
                    resolve(JSON.parse(e.data));
                };
                w.onerror = (e) => reject(e);
            });
            globalThis.__uachRes = JSON.stringify({ win: winSnap, worker: workerSnap });
        })()
    "#;
    page.evaluate(probe).expect("kick UA-CH probe");
    for _ in 0..25 {
        page.evaluate_async("void 0", Duration::from_millis(60))
            .await
            .ok();
        if page
            .evaluate("typeof globalThis.__uachRes === 'string'")
            .unwrap_or_default()
            == "true"
        {
            break;
        }
    }
    let raw = page
        .evaluate("globalThis.__uachRes || ''")
        .expect("read __uachRes");
    let v: Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("worker/window UA-CH probe did not finish ({e}): raw={raw}"));
    (v["win"].clone(), v["worker"].clone())
}

async fn assert_three_layer_consistency(
    profile: StealthProfile,
    expected_major: u32,
    expected_full: &str,
    expected_mobile: bool,
    expected_platform: &str,
    expected_form_factor: &str,
) {
    let expected_sec_ch_ua = format_sec_ch_ua(expected_major);
    let expected_sec_ch_full = format_sec_ch_ua_full_version_list(expected_major, expected_full);
    let expected_sec_ch_full_ver = format!("\"{expected_full}\"");
    let expected_mobile_hdr = if expected_mobile { "?1" } else { "?0" };
    let expected_platform_hdr = format!("\"{expected_platform}\"");

    // Layer 1a: Header builders (navigation + accept-ch + fetch)
    let nav_hdrs: HashMap<String, String> = chrome_headers_with_accept_ch(&profile)
        .into_iter()
        .collect();
    assert_eq!(
        nav_hdrs.get("sec-ch-ua").map(String::as_str),
        Some(expected_sec_ch_ua.as_str())
    );
    assert_eq!(
        nav_hdrs
            .get("sec-ch-ua-full-version-list")
            .map(String::as_str),
        Some(expected_sec_ch_full.as_str())
    );
    assert_eq!(
        nav_hdrs.get("sec-ch-ua-full-version").map(String::as_str),
        Some(expected_sec_ch_full_ver.as_str())
    );
    assert_eq!(
        nav_hdrs.get("sec-ch-ua-mobile").map(String::as_str),
        Some(expected_mobile_hdr)
    );
    assert_eq!(
        nav_hdrs.get("sec-ch-ua-platform").map(String::as_str),
        Some(expected_platform_hdr.as_str())
    );

    let fetch_hdrs: HashMap<String, String> = chrome_headers_fetch(
        &profile,
        "https://example.com/api",
        Some("https://example.com"),
    )
    .into_iter()
    .collect();
    assert_eq!(
        fetch_hdrs.get("sec-ch-ua").map(String::as_str),
        Some(expected_sec_ch_ua.as_str())
    );
    assert_eq!(
        fetch_hdrs.get("sec-ch-ua-mobile").map(String::as_str),
        Some(expected_mobile_hdr)
    );
    assert_eq!(
        fetch_hdrs.get("sec-ch-ua-platform").map(String::as_str),
        Some(expected_platform_hdr.as_str())
    );

    // Layer 1b: Live wire capture via real navigation + in-page fetch()
    let (base, captured) = spawn_header_capture_server();
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let _page = Box::pin(Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/"),
        profile.clone(),
        client,
        None,
        1,
        Some(Duration::from_secs(10)),
        None,
    ))
    .await
    .expect("navigate local capture server");
    let wire = captured.lock().unwrap().clone();
    for route in ["/", "/api"] {
        let hdrs = wire
            .get(route)
            .unwrap_or_else(|| panic!("missing captured HTTP headers for {route}: {wire:?}"));
        assert_eq!(
            hdrs.get("sec-ch-ua").map(String::as_str),
            Some(expected_sec_ch_ua.as_str()),
            "wire {route} sec-ch-ua mismatch"
        );
        assert_eq!(
            hdrs.get("sec-ch-ua-mobile").map(String::as_str),
            Some(expected_mobile_hdr),
            "wire {route} sec-ch-ua-mobile mismatch"
        );
        assert_eq!(
            hdrs.get("sec-ch-ua-platform").map(String::as_str),
            Some(expected_platform_hdr.as_str()),
            "wire {route} sec-ch-ua-platform mismatch"
        );
    }

    // Layers 2 & 3: window.navigator.userAgentData === WorkerNavigator.userAgentData
    let (win, worker) = Box::pin(capture_window_and_worker_uach(profile)).await;
    assert_eq!(
        win, worker,
        "window.navigator.userAgentData and WorkerNavigator.userAgentData diverged!"
    );

    assert_eq!(format_brands_rfc8941(&win["brands"]), expected_sec_ch_ua);
    assert_eq!(
        format_brands_rfc8941(&win["brandsRepeat"]),
        expected_sec_ch_ua
    );
    assert_eq!(
        format_brands_rfc8941(&win["hi"]["fullVersionList"]),
        expected_sec_ch_full
    );
    assert_eq!(win["mobile"], Value::Bool(expected_mobile));
    assert_eq!(win["hi"]["mobile"], Value::Bool(expected_mobile));
    assert_eq!(win["toJson"]["mobile"], Value::Bool(expected_mobile));
    assert_eq!(win["platform"], expected_platform);
    assert_eq!(win["hi"]["uaFullVersion"], expected_full);
    assert_eq!(
        win["hi"]["formFactors"],
        serde_json::json!([expected_form_factor])
    );
    assert!(
        win["ua"]
            .as_str()
            .unwrap()
            .contains(&format!("Chrome/{expected_major}.0.0.0")),
        "unexpected UA: {}",
        win["ua"]
    );
}

#[tokio::test]
async fn desktop_chrome_160_three_layer_uach_consistency() {
    assert_three_layer_consistency(
        chrome_160_macos(),
        CHROME_MAJOR,
        CHROME_DESKTOP_FULL_VERSION,
        false,
        "macOS",
        "Desktop",
    )
    .await;
}

#[tokio::test]
async fn android_pixel_9_pro_chrome_160_three_layer_uach_consistency() {
    assert_three_layer_consistency(
        pixel_9_pro_chrome_160(),
        CHROME_MAJOR,
        CHROME_ANDROID_FULL_VERSION,
        true,
        "Android",
        "Mobile",
    )
    .await;
}

#[tokio::test]
async fn legacy_chrome_148_dynamic_grease_three_layer_consistency() {
    let profile = chrome_148_macos();
    let full = profile.browser_version.clone();
    assert_three_layer_consistency(profile, 148, &full, false, "macOS", "Desktop").await;
}

#[tokio::test]
async fn android_chrome_160_empty_browser_version_three_layer_consistency() {
    let mut profile = pixel_9_pro_chrome_160();
    profile.browser_version.clear();
    assert_three_layer_consistency(
        profile,
        CHROME_MAJOR,
        CHROME_ANDROID_FULL_VERSION,
        true,
        "Android",
        "Mobile",
    )
    .await;
}

#[tokio::test]
async fn legacy_chrome_148_empty_browser_version_three_layer_consistency() {
    let mut profile = chrome_148_macos();
    profile.browser_version.clear();
    assert_three_layer_consistency(profile, 148, "148.0.0.0", false, "macOS", "Desktop").await;
}

#[tokio::test]
async fn browser_version_precedence_matches_http_window_and_worker() {
    let mut profile = chrome_148_macos();
    profile.browser_version = "155.0.7000.1".to_string();

    let expected_sec_ch_ua = format_sec_ch_ua(155);
    let expected_sec_ch_full = format_sec_ch_ua_full_version_list(155, "155.0.7000.1");
    let nav_hdrs: HashMap<String, String> = chrome_headers_with_accept_ch(&profile)
        .into_iter()
        .collect();
    assert_eq!(
        nav_hdrs.get("sec-ch-ua").map(String::as_str),
        Some(expected_sec_ch_ua.as_str())
    );
    assert_eq!(
        nav_hdrs
            .get("sec-ch-ua-full-version-list")
            .map(String::as_str),
        Some(expected_sec_ch_full.as_str())
    );
    assert_eq!(
        nav_hdrs.get("sec-ch-ua-full-version").map(String::as_str),
        Some("\"155.0.7000.1\"")
    );

    let (win, worker) = Box::pin(capture_window_and_worker_uach(profile)).await;
    assert_eq!(win, worker);
    assert_eq!(format_brands_rfc8941(&win["brands"]), expected_sec_ch_ua);
    assert_eq!(
        format_brands_rfc8941(&win["hi"]["fullVersionList"]),
        expected_sec_ch_full
    );
    assert_eq!(win["hi"]["uaFullVersion"], "155.0.7000.1");
}
