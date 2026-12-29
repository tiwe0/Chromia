use super::browsers::build_firefox_accept_language;
use super::*;
use std::collections::HashMap;

#[test]
fn accept_language_single() {
    let result = build_accept_language(&["en-US".to_string()]);
    assert_eq!(result, "en-US");
}

#[test]
fn accept_language_multiple() {
    let result = build_accept_language(&["en-US".to_string(), "en".to_string()]);
    assert_eq!(result, "en-US,en;q=0.9");
}

#[test]
fn accept_language_empty() {
    let result = build_accept_language(&[]);
    assert_eq!(result, "en-US,en;q=0.9");
}

#[test]
fn fetch_headers_mobile_flag_matches_nav() {
    // Regression: chrome_headers_fetch hardcoded
    // sec-ch-ua-mobile: ?0, contradicting the ?1 the nav request sends on
    // mobile (a within-session Client-Hints flip = inconsistency). The
    // low-entropy mobile flag MUST agree across nav, reload, accept-ch, and fetch.
    let pixel = crate::stealth::presets::pixel_9_pro_chrome_160();
    let fh: HashMap<_, _> = chrome_headers_fetch(
        &pixel,
        "https://example.com/x.js",
        Some("https://example.com"),
    )
    .into_iter()
    .collect();
    assert_eq!(
        fh.get("sec-ch-ua-mobile").map(String::as_str),
        Some("?1"),
        "mobile profile fetch must emit sec-ch-ua-mobile: ?1 (matches nav)"
    );
    assert_eq!(
        fh.get("sec-ch-ua-platform").map(String::as_str),
        Some("\"Android\""),
        "mobile profile fetch must emit Android platform"
    );
    let reload_h: HashMap<_, _> = chrome_headers_reload(&pixel, "https://example.com/", false)
        .into_iter()
        .collect();
    assert_eq!(
        reload_h.get("sec-ch-ua-mobile").map(String::as_str),
        Some("?1"),
        "mobile profile reload must emit sec-ch-ua-mobile: ?1"
    );
    // Desktop stays ?0 across nav, reload, and fetch.
    let desk = crate::stealth::presets::chrome_160_macos();
    let dfh: HashMap<_, _> = chrome_headers_fetch(
        &desk,
        "https://example.com/x.js",
        Some("https://example.com"),
    )
    .into_iter()
    .collect();
    assert_eq!(
        dfh.get("sec-ch-ua-mobile").map(String::as_str),
        Some("?0"),
        "desktop profile fetch must stay sec-ch-ua-mobile: ?0"
    );
}

#[test]
fn pixel_android_emits_mobile_client_hints() {
    // Verify the pixel_9_pro_chrome_160 preset wires through to
    // mobile-flavored Sec-CH-UA-* headers with exact Chrome 160 Android GREASE.
    let profile = crate::stealth::presets::pixel_9_pro_chrome_160();
    assert_eq!(profile.device_class, DeviceClass::MobileAndroid);
    let headers = chrome_headers_with_accept_ch(&profile);
    let h: HashMap<_, _> = headers.iter().cloned().collect();

    // sec-ch-ua-mobile MUST be ?1 on mobile
    assert_eq!(
        h.get("sec-ch-ua-mobile").map(String::as_str),
        Some("?1"),
        "Pixel preset must emit sec-ch-ua-mobile: ?1"
    );
    // sec-ch-ua-platform MUST be Android
    assert_eq!(
        h.get("sec-ch-ua-platform").map(String::as_str),
        Some("\"Android\""),
        "Pixel preset must emit sec-ch-ua-platform: \"Android\""
    );
    // sec-ch-ua-model MUST be the Pixel display name (not codename)
    assert_eq!(
        h.get("sec-ch-ua-model").map(String::as_str),
        Some("\"Pixel 9 Pro\""),
        "Pixel preset must emit sec-ch-ua-model: \"Pixel 9 Pro\""
    );
    // sec-ch-ua-form-factors MUST be Mobile (Chrome 130+ adds this)
    assert_eq!(
        h.get("sec-ch-ua-form-factors").map(String::as_str),
        Some("\"Mobile\""),
        "Pixel preset must emit sec-ch-ua-form-factors: \"Mobile\""
    );
    // Chrome 160 Android deterministic GREASE brand lists
    assert_eq!(
        h.get("sec-ch-ua").map(String::as_str),
        Some(r#""Chromium";v="160", "Google Chrome";v="160", "Not)A;Brand";v="99""#)
    );
    assert_eq!(
        h.get("sec-ch-ua-full-version-list").map(String::as_str),
        Some(
            r#""Chromium";v="160.0.8195.60", "Google Chrome";v="160.0.8195.60", "Not)A;Brand";v="99.0.0.0""#
        )
    );
    // UA string MUST contain "Mobile" token
    assert!(
        profile.user_agent.contains("Mobile"),
        "Pixel UA must contain Mobile token, got: {}",
        profile.user_agent
    );
}

#[test]
fn desktop_chrome_emits_desktop_client_hints() {
    // Sanity gate: desktop Chrome 160 Client Hints stay coherent.
    let profile = crate::stealth::presets::chrome_160_macos();
    assert_eq!(profile.device_class, DeviceClass::Desktop);
    let headers = chrome_headers_with_accept_ch(&profile);
    let h: HashMap<_, _> = headers.iter().cloned().collect();

    assert_eq!(
        h.get("sec-ch-ua-mobile").map(String::as_str),
        Some("?0"),
        "Desktop must keep emitting sec-ch-ua-mobile: ?0"
    );
    assert_eq!(
        h.get("sec-ch-ua-form-factors").map(String::as_str),
        Some("\"Desktop\"")
    );
    // Model is empty on desktop (it's "" in the profile)
    assert_eq!(h.get("sec-ch-ua-model").map(String::as_str), Some("\"\""));
    assert_eq!(
        h.get("sec-ch-ua").map(String::as_str),
        Some(r#""Chromium";v="160", "Google Chrome";v="160", "Not)A;Brand";v="99""#)
    );
    assert_eq!(
        h.get("sec-ch-ua-full-version-list").map(String::as_str),
        Some(
            r#""Chromium";v="160.0.8195.45", "Google Chrome";v="160.0.8195.45", "Not)A;Brand";v="99.0.0.0""#
        )
    );
}

#[test]
fn dynamic_grease_matches_empirical_chrome_146_147_148_and_160() {
    // Every Chrome major version must compute its exact Chromium
    // GenerateBrandVersionList(seed) GREASE brand, version, and scatter order
    // dynamically rather than hardcoding Chrome 147's "Not.A/Brand";v="8".
    let cases: &[(u32, &str, &str, &str)] = &[
        (
            146,
            "146.0.7680.178",
            r#""Chromium";v="146", "Not-A.Brand";v="24", "Google Chrome";v="146""#,
            r#""Chromium";v="146.0.7680.178", "Not-A.Brand";v="24.0.0.0", "Google Chrome";v="146.0.7680.178""#,
        ),
        (
            147,
            "147.0.7727.117",
            r#""Google Chrome";v="147", "Not.A/Brand";v="8", "Chromium";v="147""#,
            r#""Google Chrome";v="147.0.7727.117", "Not.A/Brand";v="8.0.0.0", "Chromium";v="147.0.7727.117""#,
        ),
        (
            148,
            "148.0.7778.168",
            r#""Chromium";v="148", "Google Chrome";v="148", "Not/A)Brand";v="99""#,
            r#""Chromium";v="148.0.7778.168", "Google Chrome";v="148.0.7778.168", "Not/A)Brand";v="99.0.0.0""#,
        ),
        (
            160,
            "160.0.8195.45",
            r#""Chromium";v="160", "Google Chrome";v="160", "Not)A;Brand";v="99""#,
            r#""Chromium";v="160.0.8195.45", "Google Chrome";v="160.0.8195.45", "Not)A;Brand";v="99.0.0.0""#,
        ),
    ];

    for &(major, full_ver, expected_sig, expected_full) in cases {
        let mut profile = crate::stealth::presets::chrome_160_linux();
        profile.browser_version = full_ver.to_string();
        profile.user_agent = format!(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
        );
        assert_eq!(
            build_sec_ch_ua(&profile),
            expected_sig,
            "sec-ch-ua mismatch for Chrome {major}"
        );
        assert_eq!(
            build_sec_ch_ua_full_version_list(&profile),
            expected_full,
            "sec-ch-ua-full-version-list mismatch for Chrome {major}"
        );
    }

    // Legacy Chrome 148 preset must also dynamically emit Chrome 148's
    // "Not/A)Brand";v="99" instead of Chrome 147's "Not.A/Brand";v="8".
    let legacy_148 = crate::stealth::presets::chrome_148_macos();
    assert_eq!(
        build_sec_ch_ua(&legacy_148),
        r#""Chromium";v="148", "Google Chrome";v="148", "Not/A)Brand";v="99""#
    );

    // Fallback when `browser_version` is empty derives major from User-Agent
    // and full version from CHROME_{DESKTOP,ANDROID}_FULL_VERSION.
    let mut empty_ver_desk = crate::stealth::presets::chrome_160_macos();
    empty_ver_desk.browser_version.clear();
    assert_eq!(
        build_sec_ch_ua(&empty_ver_desk),
        r#""Chromium";v="160", "Google Chrome";v="160", "Not)A;Brand";v="99""#
    );
    assert_eq!(
        build_sec_ch_ua_full_version_list(&empty_ver_desk),
        r#""Chromium";v="160.0.8195.45", "Google Chrome";v="160.0.8195.45", "Not)A;Brand";v="99.0.0.0""#
    );

    let mut empty_ver_android = crate::stealth::presets::pixel_9_pro_chrome_160();
    empty_ver_android.browser_version.clear();
    assert_eq!(
        build_sec_ch_ua_full_version_list(&empty_ver_android),
        r#""Chromium";v="160.0.8195.60", "Google Chrome";v="160.0.8195.60", "Not)A;Brand";v="99.0.0.0""#
    );

    // Legacy Chrome 148 profile with empty `browser_version` stays coherent on
    // major=148 / full="148.0.0.0" (matching JS/Worker via shared `ua_ch`).
    let mut empty_ver_148 = crate::stealth::presets::chrome_148_macos();
    empty_ver_148.browser_version.clear();
    assert_eq!(
        build_sec_ch_ua(&empty_ver_148),
        r#""Chromium";v="148", "Google Chrome";v="148", "Not/A)Brand";v="99""#
    );
    assert_eq!(
        build_sec_ch_ua_full_version_list(&empty_ver_148),
        r#""Chromium";v="148.0.0.0", "Google Chrome";v="148.0.0.0", "Not/A)Brand";v="99.0.0.0""#
    );
}

#[test]
fn firefox_headers_have_no_sec_ch_ua() {
    // Firefox doesn't implement User Agent Client Hints — no
    // sec-ch-ua* headers should appear.
    let profile = crate::stealth::presets::firefox_135_macos();
    let headers = firefox_headers(&profile);
    for (k, _) in &headers {
        assert!(
            !k.starts_with("sec-ch-ua"),
            "Firefox headers must not contain {k}"
        );
    }
    // Also no `priority` header (Chrome-only).
    assert!(
        !headers.iter().any(|(k, _)| k == "priority"),
        "Firefox should not emit `priority` header"
    );
}

#[test]
fn firefox_headers_have_correct_accept() {
    let profile = crate::stealth::presets::firefox_135_macos();
    let headers = firefox_headers(&profile);
    let accept = headers.iter().find(|(k, _)| k == "accept").unwrap();
    // Firefox's accept lacks avif/webp/apng/signed-exchange that Chrome includes.
    assert_eq!(
        accept.1,
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
    );
}

#[test]
fn firefox_accept_language_uses_q_05() {
    let result = build_firefox_accept_language(&["en-US".to_string(), "en".to_string()]);
    // Firefox uses q=0.5 for the secondary language, not q=0.9.
    assert_eq!(result, "en-US,en;q=0.5");
}

#[test]
fn firefox_headers_count_is_nine() {
    // 9 headers: user-agent, accept, accept-language, accept-encoding,
    // upgrade-insecure-requests, sec-fetch-dest/mode/site/user.
    // `host` and `connection` are HTTP/1-style — both are pseudo-headers
    // / forbidden in HTTP/2 (RFC 7540 §8.1.2.2), the HTTP/2 stack
    // handles them automatically. Omitting them avoids "malformed
    // headers" errors at the http2 lib insertion layer.
    let profile = crate::stealth::presets::firefox_135_macos();
    let headers = firefox_headers(&profile);
    assert_eq!(headers.len(), 9);
}

#[test]
fn chrome_headers_first_visit_is_low_entropy_only() {
    // Real Chrome first-visit navigation has 13 headers and
    // does NOT include the high-entropy Client Hints. Those only
    // appear on requests that follow an `Accept-CH` advertisement.
    let profile = crate::stealth::chrome_160_windows();
    let headers = chrome_headers(&profile);
    let names: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        headers.len(),
        13,
        "first-visit headers must match Chrome's count (13), got {}",
        headers.len()
    );

    // Low-entropy basics are present.
    for required in &["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"] {
        assert!(
            names.contains(required),
            "expected header '{required}' missing",
        );
    }

    // High-entropy hints must NOT be present.
    for forbidden in &[
        "sec-ch-ua-arch",
        "sec-ch-ua-bitness",
        "sec-ch-ua-full-version-list",
        "sec-ch-ua-model",
        "sec-ch-ua-platform-version",
        "sec-ch-ua-wow64",
    ] {
        assert!(
            !names.contains(forbidden),
            "header '{forbidden}' leaked onto first-visit request — Chrome only sends this after Accept-CH",
        );
    }
}

#[test]
fn chrome_headers_with_accept_ch_includes_high_entropy() {
    // After the server advertises Accept-CH in a prior response,
    // Chrome upgrades subsequent requests on the same origin with
    // the full high-entropy client-hint set. This is the variant
    // callers reach for when they see `Accept-CH` in a response.
    let profile = crate::stealth::chrome_160_windows();
    let headers = chrome_headers_with_accept_ch(&profile);
    let names: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
    for required in &[
        "sec-ch-ua",
        "sec-ch-ua-mobile",
        "sec-ch-ua-platform",
        "sec-ch-ua-arch",
        "sec-ch-ua-bitness",
        "sec-ch-ua-full-version-list",
        "sec-ch-ua-model",
        "sec-ch-ua-platform-version",
        "sec-ch-ua-wow64",
    ] {
        assert!(
            names.contains(required),
            "expected header '{required}' missing from accept-ch variant",
        );
    }
}

#[test]
fn sec_ch_ua_full_version_list_has_chrome_version() {
    // Chrome 160 deterministic Chromium GREASE format:
    //   "Chromium";v="<ver>", "Google Chrome";v="<ver>", "Not)A;Brand";v="99.0.0.0"
    let profile = crate::stealth::chrome_160_linux();
    let value = build_sec_ch_ua_full_version_list(&profile);
    assert!(value.contains("Chromium"));
    assert!(value.contains("Google Chrome"));
    assert!(value.contains(&profile.browser_version));
    assert!(value.contains(r#""Not)A;Brand";v="99.0.0.0""#));
    // Brand order for seed 160 (160 % 6 == 4 -> [2, 0, 1]):
    // Chromium first, Google Chrome middle, Not)A;Brand last.
    let chromium_idx = value.find("Chromium").unwrap();
    let google_idx = value.find("Google Chrome").unwrap();
    let not_idx = value.find("Not)A;Brand").unwrap();
    assert!(chromium_idx < google_idx);
    assert!(google_idx < not_idx);
}

#[test]
fn platform_version_triple_padded() {
    assert_eq!(chrome_platform_version("Windows", "10.0"), "10.0.0");
    assert_eq!(chrome_platform_version("Windows", "11"), "11.0.0");
    assert_eq!(chrome_platform_version("macOS", "15.2"), "15.2.0");
    assert_eq!(chrome_platform_version("Linux", "anything"), "");
}

#[test]
fn device_memory_quantizes_to_w3_spec_set() {
    // Spec values must round-trip exactly
    assert_eq!(quantize_device_memory(8.0), 8.0);
    assert_eq!(quantize_device_memory(4.0), 4.0);
    assert_eq!(quantize_device_memory(2.0), 2.0);
    assert_eq!(quantize_device_memory(1.0), 1.0);
    assert_eq!(quantize_device_memory(0.5), 0.5);
    assert_eq!(quantize_device_memory(0.25), 0.25);
    // Above 8 quantizes down to 8 (Chrome caps at 8 even on 16/32 GB)
    assert_eq!(quantize_device_memory(16.0), 8.0);
    assert_eq!(quantize_device_memory(32.0), 8.0);
    // Non-spec intermediate values round DOWN to the next spec value
    assert_eq!(quantize_device_memory(6.0), 4.0);
    assert_eq!(quantize_device_memory(3.0), 2.0);
    assert_eq!(quantize_device_memory(1.5), 1.0);
    assert_eq!(quantize_device_memory(0.7), 0.5);
    assert_eq!(quantize_device_memory(0.3), 0.25);
    // Below spec floor → spec floor (Chrome reports 0.25 on a 256MB device)
    assert_eq!(quantize_device_memory(0.1), 0.25);
    assert_eq!(quantize_device_memory(0.0), 0.25);
}

#[test]
fn sec_ch_device_memory_emits_quantized_value() {
    let mut profile = crate::stealth::chrome_160_macos();
    profile.device_memory = 16; // common Apple Silicon spec
    let headers = chrome_headers_with_accept_ch(&profile);
    let dm = headers
        .iter()
        .find(|(k, _)| k == "sec-ch-device-memory")
        .expect("sec-ch-device-memory present in accept-ch variant");
    // 16 GB → quantized to 8
    assert_eq!(dm.1, "8");

    profile.device_memory = 6; // pretend mid-range
    let headers = chrome_headers_with_accept_ch(&profile);
    let dm = headers
        .iter()
        .find(|(k, _)| k == "sec-ch-device-memory")
        .unwrap();
    // 6 GB → quantized DOWN to 4 (Chrome rounds down to nearest spec value)
    assert_eq!(dm.1, "4");
}

#[test]
fn sec_ch_ua_arch_reads_profile_cpu_architecture() {
    // Apple Silicon macOS: platform="MacIntel" (legacy fossil) but
    // cpu_architecture="arm". Real Chrome on M3 emits
    // `sec-ch-ua-arch: "arm"`, NOT "x86" — and the JS-side
    // `navigator.userAgentData.architecture` reads profile.cpu_architecture
    // directly. The HTTP header must agree with JS or fingerprinting scripts reject.
    let mut profile = crate::stealth::chrome_160_macos();
    profile.cpu_architecture = "arm".into();
    let headers = chrome_headers_with_accept_ch(&profile);
    let arch = headers
        .iter()
        .find(|(k, _)| k == "sec-ch-ua-arch")
        .expect("sec-ch-ua-arch present in accept-ch variant");
    assert_eq!(
        arch.1, "\"arm\"",
        "arch must reflect profile.cpu_architecture"
    );

    // Intel Mac path:
    profile.cpu_architecture = "x86".into();
    let headers = chrome_headers_with_accept_ch(&profile);
    let arch = headers.iter().find(|(k, _)| k == "sec-ch-ua-arch").unwrap();
    assert_eq!(arch.1, "\"x86\"");
}

#[test]
fn sec_ch_ua_bitness_reads_profile_cpu_bitness() {
    let mut profile = crate::stealth::chrome_160_windows();
    profile.cpu_bitness = "32".into();
    // wow64 only valid when cpu_bitness=32 + os=Windows.
    profile.ua_wow64 = true;
    let headers = chrome_headers_with_accept_ch(&profile);
    let bitness = headers
        .iter()
        .find(|(k, _)| k == "sec-ch-ua-bitness")
        .unwrap();
    assert_eq!(bitness.1, "\"32\"");
    let wow = headers
        .iter()
        .find(|(k, _)| k == "sec-ch-ua-wow64")
        .unwrap();
    assert_eq!(wow.1, "?1", "wow64 hint must reflect profile.ua_wow64");
}

// ============================================================
// COOP / COEP / cross-origin isolation tests
// ============================================================

#[test]
fn coi_default_when_headers_absent() {
    let headers: HashMap<String, String> = HashMap::new();
    let policy = parse_document_policy(&headers);
    assert_eq!(policy.coop, CoopValue::UnsafeNone);
    assert_eq!(policy.coep, CoepValue::UnsafeNone);
    assert!(!is_cross_origin_isolated(&policy));
}

#[test]
fn coi_true_with_same_origin_and_require_corp() {
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert("cross-origin-opener-policy".into(), "same-origin".into());
    headers.insert("cross-origin-embedder-policy".into(), "require-corp".into());
    let policy = parse_document_policy(&headers);
    assert!(is_cross_origin_isolated(&policy));
}

#[test]
fn coi_true_with_same_origin_and_credentialless() {
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert("cross-origin-opener-policy".into(), "same-origin".into());
    headers.insert(
        "cross-origin-embedder-policy".into(),
        "credentialless".into(),
    );
    let policy = parse_document_policy(&headers);
    assert!(is_cross_origin_isolated(&policy));
}

#[test]
fn coi_false_with_only_coop() {
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert("cross-origin-opener-policy".into(), "same-origin".into());
    let policy = parse_document_policy(&headers);
    assert!(!is_cross_origin_isolated(&policy));
}

#[test]
fn coi_false_with_same_origin_allow_popups() {
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert(
        "cross-origin-opener-policy".into(),
        "same-origin-allow-popups".into(),
    );
    headers.insert("cross-origin-embedder-policy".into(), "require-corp".into());
    let policy = parse_document_policy(&headers);
    // same-origin-allow-popups does NOT qualify per spec.
    assert!(!is_cross_origin_isolated(&policy));
}

#[test]
fn coi_parser_strips_directives_and_quotes() {
    // "same-origin"; report-to=foo  --> CoopValue::SameOrigin
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert(
        "cross-origin-opener-policy".into(),
        "\"same-origin\"; report-to=\"foo\"".into(),
    );
    headers.insert("cross-origin-embedder-policy".into(), "require-corp".into());
    let policy = parse_document_policy(&headers);
    assert_eq!(policy.coop, CoopValue::SameOrigin);
    assert!(is_cross_origin_isolated(&policy));
}

#[test]
fn coi_case_insensitive_header_lookup() {
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert("Cross-Origin-Opener-Policy".into(), "same-origin".into());
    headers.insert("Cross-Origin-Embedder-Policy".into(), "require-corp".into());
    let policy = parse_document_policy(&headers);
    assert!(is_cross_origin_isolated(&policy));
}

#[test]
fn client_hints_match_profile_version() {
    // Invariant: the sec-ch-ua value and the sec-ch-ua-full-version-list value
    // must both reference the same major version and brand order, otherwise
    // detection scripts that cross-check the two get a free signal. Checked
    // against the Accept-CH variant because that's the one carrying both.
    let profile = crate::stealth::chrome_160_windows();
    let headers = chrome_headers_with_accept_ch(&profile);
    let sec_ch_ua = headers
        .iter()
        .find(|(k, _)| k == "sec-ch-ua")
        .unwrap()
        .1
        .clone();
    let fvl = headers
        .iter()
        .find(|(k, _)| k == "sec-ch-ua-full-version-list")
        .unwrap()
        .1
        .clone();
    let major = profile.browser_version.split('.').next().unwrap();
    assert!(sec_ch_ua.contains(major));
    assert!(fvl.contains(&profile.browser_version));
    assert_eq!(
        sec_ch_ua,
        r#""Chromium";v="160", "Google Chrome";v="160", "Not)A;Brand";v="99""#
    );
    assert_eq!(
        fvl,
        r#""Chromium";v="160.0.8195.45", "Google Chrome";v="160.0.8195.45", "Not)A;Brand";v="99.0.0.0""#
    );
}

// ===== per-region accept-language =====

#[test]
fn region_languages_amazon_fr() {
    let langs = region_languages_for_url("https://www.amazon.fr/").unwrap();
    assert_eq!(langs, vec!["fr-FR", "fr", "en-US", "en"]);
}

#[test]
fn region_languages_amazon_jp_compound_tld() {
    let langs = region_languages_for_url("https://www.amazon.co.jp/").unwrap();
    assert_eq!(langs, vec!["ja-JP", "ja", "en-US", "en"]);
}

#[test]
fn region_languages_amazon_com_no_override() {
    // .com has no regional override — profile's default carries.
    assert!(region_languages_for_url("https://www.amazon.com/").is_none());
}

#[test]
fn region_languages_amazon_co_uk_no_override() {
    // English-language TLDs intentionally omitted — they share en-US.
    assert!(region_languages_for_url("https://www.amazon.co.uk/").is_none());
}

#[test]
fn nav_headers_for_url_overrides_amazon_fr() {
    let profile = crate::stealth::chrome_160_macos();
    let hdrs = nav_headers_for_url(&profile, "https://www.amazon.fr/", false);
    let al = hdrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("accept-language"))
        .expect("accept-language present");
    assert_eq!(al.1, "fr-FR,fr;q=0.9,en-US;q=0.8,en;q=0.7");
}

#[test]
fn nav_headers_for_url_overrides_amazon_de_with_firefox_q_step() {
    let profile = crate::stealth::firefox_135_macos();
    let hdrs = nav_headers_for_url(&profile, "https://www.amazon.de/", false);
    let al = hdrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("accept-language"))
        .expect("accept-language present");
    // Firefox q-step: 0.5, 0.3, 0.1 — verified `build_firefox_accept_language`.
    assert_eq!(al.1, "de-DE,de;q=0.5,en-US;q=0.3,en;q=0.1");
}

#[test]
fn nav_headers_for_url_no_change_on_amazon_com() {
    let profile = crate::stealth::chrome_160_macos();
    let hdrs = nav_headers_for_url(&profile, "https://www.amazon.com/", false);
    let al = hdrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("accept-language"))
        .expect("accept-language present");
    // Profile default — must match what nav_headers produces directly.
    let baseline = nav_headers(&profile, false);
    let baseline_al = baseline
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("accept-language"))
        .unwrap();
    assert_eq!(al.1, baseline_al.1);
}
