//! Ordered browser header construction for Chrome, Firefox, and Safari.
//!
//! Anti-bot systems check both the presence and order of HTTP headers.
//! Chrome User-Agent Client Hints (`sec-ch-ua`, `sec-ch-ua-full-version-list`)
//! are derived dynamically from [`crate::stealth::ua_ch`] using Chromium's
//! deterministic `GenerateBrandVersionList(seed)` GREASE algorithm so every
//! Chrome major version (including Chrome 160 primary and legacy 146/147/148
//! profiles) matches real Chromium wire bytes and JS `navigator.userAgentData`.

mod browsers;
mod policy;
#[cfg(test)]
mod tests;

pub use browsers::{
    firefox_headers, firefox_headers_fetch, firefox_headers_reload, safari_headers,
    safari_headers_fetch, safari_headers_reload,
};
pub use policy::{
    is_cross_origin_isolated, parse_document_policy, CoepValue, CoopValue, DocumentPolicy,
};

use crate::stealth::ua_ch::{
    format_sec_ch_ua, format_sec_ch_ua_full_version_list,
    resolve_chrome_versions as resolve_chrome_versions_shared,
};
use crate::stealth::{DeviceClass, StealthProfile};
use browsers::{build_firefox_accept_language, build_safari_accept_language};

/// Browser-aware nav header dispatch. Reads `profile.browser_name` and
/// returns the right header set for that browser family. Centralizes the
/// chrome / firefox / safari decision so callers (HttpClient, Page::navigate)
/// don't each need to repeat the match.
///
/// `accept_ch_upgraded` should be `true` only on requests that follow an
/// `Accept-CH` advertisement from the same origin. Chrome upgrades; Safari
/// and Firefox have no Client Hints so the flag is ignored for them.
pub fn nav_headers(profile: &StealthProfile, accept_ch_upgraded: bool) -> Vec<(String, String)> {
    match profile.browser_name.as_str() {
        "Firefox" => firefox_headers(profile),
        "Safari" => safari_headers(profile),
        _ if accept_ch_upgraded => chrome_headers_with_accept_ch(profile),
        _ => chrome_headers(profile),
    }
}

/// URL-aware nav header dispatch with per-region accept-language.
/// Same as `nav_headers` plus an `accept-language` override
/// when the target host's TLD has a well-known regional language
/// expectation (e.g. amazon-fr expects `fr-FR,fr;q=0.9,en-US;q=0.8`).
///
/// The override fires ONLY for TLDs in `region_languages_for_url`; for
/// TLDs without an entry (most), the profile's default accept-language is
/// preserved unchanged. The q-step matches the profile's browser family
/// (Chrome / Safari q=0.9; Firefox q=0.5).
pub fn nav_headers_for_url(
    profile: &StealthProfile,
    url: &str,
    accept_ch_upgraded: bool,
) -> Vec<(String, String)> {
    let mut hdrs = nav_headers(profile, accept_ch_upgraded);
    apply_region_accept_language(&mut hdrs, url, &profile.browser_name);
    hdrs
}

/// Replace `accept-language` in `hdrs` with the region-appropriate value
/// for `url`, using the browser family's q-step convention. No-op if the
/// URL's TLD has no regional override registered.
pub fn apply_region_accept_language(hdrs: &mut [(String, String)], url: &str, browser_name: &str) {
    let Some(langs) = region_languages_for_url(url) else {
        return;
    };
    let value = match browser_name {
        "Firefox" => build_firefox_accept_language(&langs),
        "Safari" => build_safari_accept_language(&langs),
        _ => build_accept_language(&langs),
    };
    for (k, v) in hdrs.iter_mut() {
        if k.eq_ignore_ascii_case("accept-language") {
            *v = value;
            return;
        }
    }
}

/// Per-TLD regional language list. Returns the language preference list
/// a real browser in that region would be expected to send.
///
/// Source of truth: real-Chrome captures from each region (e.g.
/// amazon.fr from a French Chrome installation sends
/// `fr-FR,fr;q=0.9,en-US;q=0.8,en;q=0.7`). Returning `None` means the
/// TLD has no override — fall back to the profile's `languages` field.
///
/// English-language TLDs (.com, .net, .org, .uk, .com.au, .ca, etc.) are
/// intentionally NOT in this map: their visitors typically send the same
/// `en-US`-derived preference the profile already has, so overriding would
/// be a no-op at best and a profile-inconsistency at worst.
pub fn region_languages_for_url(url: &str) -> Option<Vec<String>> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.trim_start_matches("www.");
    // Compound suffixes first (longest match wins).
    let tld = if host.ends_with(".co.jp") {
        ".co.jp"
    } else if host.ends_with(".com.br") {
        ".com.br"
    } else if host.ends_with(".com.mx") {
        ".com.mx"
    } else if host.ends_with(".com.tr") {
        ".com.tr"
    } else if host.ends_with(".com.cn") {
        ".com.cn"
    } else {
        let dot = host.rfind('.')?;
        &host[dot..]
    };
    let langs: &[&str] = match tld {
        ".fr" => &["fr-FR", "fr", "en-US", "en"],
        ".de" => &["de-DE", "de", "en-US", "en"],
        ".co.jp" | ".jp" => &["ja-JP", "ja", "en-US", "en"],
        ".it" => &["it-IT", "it", "en-US", "en"],
        ".es" => &["es-ES", "es", "en-US", "en"],
        ".nl" => &["nl-NL", "nl", "en-US", "en"],
        ".pl" => &["pl-PL", "pl", "en-US", "en"],
        ".se" => &["sv-SE", "sv", "en-US", "en"],
        ".no" => &["nb-NO", "no", "en-US", "en"],
        ".dk" => &["da-DK", "da", "en-US", "en"],
        ".fi" => &["fi-FI", "fi", "en-US", "en"],
        ".pt" => &["pt-PT", "pt", "en-US", "en"],
        ".com.br" => &["pt-BR", "pt", "en-US", "en"],
        ".com.mx" => &["es-MX", "es", "en-US", "en"],
        ".com.tr" | ".tr" => &["tr-TR", "tr", "en-US", "en"],
        ".com.cn" | ".cn" => &["zh-CN", "zh", "en-US", "en"],
        ".ru" => &["ru-RU", "ru", "en-US", "en"],
        ".kr" => &["ko-KR", "ko", "en-US", "en"],
        ".tw" => &["zh-TW", "zh", "en-US", "en"],
        ".vn" => &["vi-VN", "vi", "en-US", "en"],
        _ => return None,
    };
    Some(langs.iter().map(|s| s.to_string()).collect())
}

/// Browser-aware reload nav header dispatch.
pub fn nav_headers_reload(
    profile: &StealthProfile,
    referer: &str,
    accept_ch_upgraded: bool,
) -> Vec<(String, String)> {
    match profile.browser_name.as_str() {
        "Firefox" => firefox_headers_reload(profile, referer),
        "Safari" => safari_headers_reload(profile, referer),
        _ => chrome_headers_reload(profile, referer, accept_ch_upgraded),
    }
}

/// Browser-aware fetch (XHR/`window.fetch`) header dispatch.
///
/// The accept-language override applies for sub-resource fetches
/// using the **parent doc's origin** when provided (real Chrome sends one
/// accept-language per session, not per-URL — keying sub-resources off
/// the origin keeps a French amazon.fr session consistent on its CDN
/// fetches too).
pub fn nav_headers_fetch(
    profile: &StealthProfile,
    target_url: &str,
    origin: Option<&str>,
) -> Vec<(String, String)> {
    let mut hdrs = match profile.browser_name.as_str() {
        "Firefox" => firefox_headers_fetch(profile, target_url, origin),
        "Safari" => safari_headers_fetch(profile, target_url, origin),
        _ => chrome_headers_fetch(profile, target_url, origin),
    };
    let key_url = origin.unwrap_or(target_url);
    apply_region_accept_language(&mut hdrs, key_url, &profile.browser_name);
    hdrs
}

/// Returns `true` when `profile` represents a mobile device class
/// (`Sec-CH-UA-Mobile: ?1`, `Sec-CH-UA-Form-Factors: "Mobile"`).
#[inline]
fn is_mobile_profile(profile: &StealthProfile) -> bool {
    matches!(
        profile.device_class,
        DeviceClass::MobileAndroid | DeviceClass::MobileIOS
    )
}

/// Build ordered Chrome browser headers from a stealth profile.
///
/// Returns headers as ordered (name, value) pairs matching the exact
/// header set and order real Chrome sends on a first-visit navigation
/// request. **Thirteen headers** — NO high-entropy Client Hints
/// (those only appear on follow-up requests after the server
/// advertises `Accept-CH` in a response).
///
/// Canonical Chrome 133+ order per reference Chrome captures
/// (cross-version consistent for Chrome 133 through Chrome 160):
/// 1. sec-ch-ua
/// 2. sec-ch-ua-mobile
/// 3. sec-ch-ua-platform
/// 4. upgrade-insecure-requests
/// 5. user-agent
/// 6. accept
/// 7. sec-fetch-site
/// 8. sec-fetch-mode
/// 9. sec-fetch-user
/// 10. sec-fetch-dest
/// 11. accept-encoding
/// 12. accept-language
/// 13. priority
///
/// High-entropy Client Hints (when `Accept-CH`-upgraded) splice in
/// between sec-ch-ua-platform and upgrade-insecure-requests.
pub fn chrome_headers(profile: &StealthProfile) -> Vec<(String, String)> {
    chrome_headers_impl(profile, false)
}

/// Build headers that match a JavaScript-initiated `location.reload()` /
/// same-origin assign — NOT a fresh user navigation. Differences from
/// `chrome_headers`:
///   - `sec-fetch-site: same-origin` (was `none`)
///   - `sec-fetch-user` is OMITTED (no user gesture)
///   - `Referer: <current_url>` is added
///
/// Used on post-challenge retries where the challenge engine may be
/// distinguishing fresh user navs from programmatic reloads.
pub fn chrome_headers_reload(
    profile: &StealthProfile,
    referer: &str,
    accept_ch_upgraded: bool,
) -> Vec<(String, String)> {
    // Real Chrome on a same-origin reload sends ONLY low-entropy CH
    // unless the previous response advertised `Accept-CH`. Sending
    // high-entropy hints unconditionally diverges from real Chrome —
    // confirmed by header captures: real Chrome never sends
    // sec-ch-ua-arch/bitness/full-version-list/etc on first visits OR
    // same-origin reloads (only after the server has explicitly opted in
    // via Accept-CH).
    let mut hdrs: Vec<(String, String)> = chrome_headers_impl(profile, accept_ch_upgraded)
        .into_iter()
        .filter(|(k, _)| k != "sec-fetch-user")
        .map(|(k, v)| {
            if k == "sec-fetch-site" {
                (k, "same-origin".to_string())
            } else {
                (k, v)
            }
        })
        .collect();
    hdrs.push(("referer".to_string(), referer.to_string()));
    hdrs
}

/// Build headers that match a `window.fetch()` request from JS, NOT a
/// document navigation. Chrome's fetch API and its nav requests send
/// completely different header sets; a "fetch" request that arrives
/// carrying navigation headers is a strong inconsistency that
/// fingerprinting layers key on.
///
/// Differences from navigation headers:
///   - `accept: */*` (not text/html...)
///   - NO `upgrade-insecure-requests`
///   - `sec-fetch-dest: empty` (not `document`)
///   - `sec-fetch-mode: cors` (default; caller can override via extra headers)
///   - `sec-fetch-site`: `same-origin` when target and origin match, else `cross-site`
///   - NO `sec-fetch-user`
///   - `priority: u=1, i` (fetch is default-interactive but lower priority than nav)
///   - Caller adds `origin` + `referer` separately (they depend on the current page).
pub fn chrome_headers_fetch(
    profile: &StealthProfile,
    target_url: &str,
    origin: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(12);

    headers.push(("user-agent".to_string(), profile.user_agent.clone()));
    headers.push(("accept".to_string(), "*/*".to_string()));

    let sec_ch_ua = build_sec_ch_ua(profile);
    headers.push(("sec-ch-ua".to_string(), sec_ch_ua));
    // sec-ch-ua-mobile is a LOW-entropy hint sent on EVERY request (nav AND
    // fetch/XHR). Hardcoding "?0" here made mobile profiles emit "?1" on the
    // document navigation (chrome_headers) but "?0" on every JS-initiated
    // subresource — a within-session Client-Hints contradiction that
    // edge layers read as inconsistent (on affected sites this stalled
    // hydration and produced an empty/thin body).
    // Mirror the nav path: derive from device_class. (High-entropy hints like
    // sec-ch-ua-model are correctly NOT sent on fetch unless the origin
    // persisted Accept-CH, so we don't add them here.)
    let is_mobile = is_mobile_profile(profile);
    headers.push((
        "sec-ch-ua-mobile".to_string(),
        if is_mobile { "?1" } else { "?0" }.to_string(),
    ));
    headers.push((
        "sec-ch-ua-platform".to_string(),
        format!("\"{}\"", profile.os_name),
    ));

    // Compute sec-fetch-site from target vs origin.
    let site = compute_sec_fetch_site(target_url, origin);
    headers.push(("sec-fetch-site".to_string(), site.to_string()));
    headers.push(("sec-fetch-mode".to_string(), "cors".to_string()));
    headers.push(("sec-fetch-dest".to_string(), "empty".to_string()));

    headers.push((
        "accept-encoding".to_string(),
        "gzip, deflate, br, zstd".to_string(),
    ));
    headers.push((
        "accept-language".to_string(),
        build_accept_language(&profile.languages),
    ));
    headers.push(("priority".to_string(), "u=1, i".to_string()));

    // Origin + Referer — always set for same-site + cross-site fetches
    if let Some(o) = origin {
        headers.push(("origin".to_string(), o.to_string()));
        headers.push((
            "referer".to_string(),
            format!("{}/", o.trim_end_matches('/')),
        ));
    }

    headers
}

pub(super) fn compute_sec_fetch_site(target_url: &str, origin: Option<&str>) -> &'static str {
    match origin {
        Some(origin) => {
            let t = url::Url::parse(target_url).ok();
            let o = url::Url::parse(origin).ok();
            match (t, o) {
                (Some(tu), Some(ou)) => {
                    if tu.host_str() == ou.host_str() {
                        "same-origin"
                    } else if same_site(&tu, &ou) {
                        "same-site"
                    } else {
                        "cross-site"
                    }
                }
                _ => "cross-site",
            }
        }
        None => "cross-site",
    }
}

/// Heuristic same-site comparison: registered domain (eTLD+1) would be the
/// correct implementation; as a proxy, compare the last two labels.
fn same_site(a: &url::Url, b: &url::Url) -> bool {
    fn tail2(u: &url::Url) -> Option<String> {
        let host = u.host_str()?;
        let mut parts: Vec<&str> = host.rsplit('.').collect();
        if parts.len() < 2 {
            return Some(host.to_string());
        }
        parts.truncate(2);
        parts.reverse();
        Some(parts.join("."))
    }
    tail2(a) == tail2(b)
}

/// Build headers for a request that should include the high-entropy
/// Client Hints (sec-ch-ua-arch, -bitness, -full-version-list, -model,
/// -platform-version, -wow64). Only applicable on a follow-up request
/// AFTER the server sent `Accept-CH` in a previous response — real
/// Chrome does NOT send these on the first visit.
///
/// Sending them when the server didn't ask for them diverges from real
/// Chrome and is a known fingerprint inconsistency.
pub fn chrome_headers_with_accept_ch(profile: &StealthProfile) -> Vec<(String, String)> {
    chrome_headers_impl(profile, true)
}

fn chrome_headers_impl(
    profile: &StealthProfile,
    include_high_entropy: bool,
) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(if include_high_entropy { 20 } else { 13 });

    // 1. sec-ch-ua (Client Hints, low-entropy — always sent, FIRST per Chrome 133+)
    let sec_ch_ua = build_sec_ch_ua(profile);
    headers.push(("sec-ch-ua".to_string(), sec_ch_ua));
    let is_mobile = is_mobile_profile(profile);
    // 2. sec-ch-ua-mobile
    headers.push((
        "sec-ch-ua-mobile".to_string(),
        if is_mobile { "?1" } else { "?0" }.to_string(),
    ));
    // 3. sec-ch-ua-platform
    headers.push((
        "sec-ch-ua-platform".to_string(),
        format!("\"{}\"", profile.os_name),
    ));

    if include_high_entropy {
        let (_, full_version) = resolve_chrome_versions(profile);
        // High-entropy hints. Order matches Chrome's actual emission
        // order observed via tls.peet.ws + browserleaks.com captures.
        //
        // Arch and bitness MUST come from profile fields, not be derived
        // from `platform`. `navigator.platform` is "MacIntel" on both
        // Intel Macs (arch=x86) and Apple Silicon Macs (arch=arm) — a
        // legacy fossil. Real Chrome on M3 reports `Sec-CH-UA-Arch: arm`
        // while keeping `navigator.platform: MacIntel`. Deriving from
        // platform here would emit "x86" and contradict the JS-side
        // `navigator.userAgentData.getHighEntropyValues({hints:['architecture']})`
        // which reads `profile.cpu_architecture` directly — fingerprinting
        // scripts cross-check these and reject on mismatch.
        headers.push((
            "sec-ch-ua-arch".to_string(),
            format!("\"{}\"", profile.cpu_architecture),
        ));
        headers.push((
            "sec-ch-ua-bitness".to_string(),
            format!("\"{}\"", profile.cpu_bitness),
        ));
        headers.push((
            "sec-ch-ua-full-version-list".to_string(),
            build_sec_ch_ua_full_version_list(profile),
        ));
        // sec-ch-ua-full-version (singular) is deprecated in favor of
        // -full-version-list, but some servers still list it in
        // critical-ch. Send it for compatibility — Chrome still emits
        // it when servers ask. Confirmed against live server responses.
        headers.push((
            "sec-ch-ua-full-version".to_string(),
            format!("\"{}\"", full_version),
        ));
        // sec-ch-ua-model: empty on desktop, real model name on mobile.
        // Profile field `ua_model` is the source of truth — desktop presets
        // leave it empty; Pixel/Galaxy presets set it to "Pixel 9 Pro" etc.
        headers.push((
            "sec-ch-ua-model".to_string(),
            format!("\"{}\"", profile.ua_model),
        ));
        headers.push((
            "sec-ch-ua-platform-version".to_string(),
            format!(
                "\"{}\"",
                chrome_platform_version(&profile.os_name, &profile.os_version)
            ),
        ));
        headers.push((
            "sec-ch-ua-wow64".to_string(),
            if profile.ua_wow64 { "?1" } else { "?0" }.to_string(),
        ));
        // sec-ch-ua-form-factors: Chrome 130+ added this hint. "Mobile"
        // on phones, "Desktop" on PC.
        headers.push((
            "sec-ch-ua-form-factors".to_string(),
            if is_mobile {
                "\"Mobile\""
            } else {
                "\"Desktop\""
            }
            .to_string(),
        ));
        // sec-ch-device-memory — some servers demand it via accept-ch.
        // Per the W3 Device Memory spec
        // (https://www.w3.org/TR/device-memory/) the value MUST be one of
        // {0.25, 0.5, 1, 2, 4, 8}. Chrome's GetApproximateDeviceMemory
        // (third_party/blink/renderer/core/frame/navigator_device_memory.cc)
        // rounds the OS's reported RAM DOWN to the largest spec value ≤
        // the reported amount (so 16 GB → 8; 6 GB → 4; 0.7 GB → 0.5).
        // Sending an unquantized value (e.g. "6" or "16") is a tell.
        headers.push((
            "sec-ch-device-memory".to_string(),
            format!("{}", quantize_device_memory(profile.device_memory as f64)),
        ));
    }

    // 4. upgrade-insecure-requests
    headers.push(("upgrade-insecure-requests".to_string(), "1".to_string()));

    // 5. user-agent
    headers.push(("user-agent".to_string(), profile.user_agent.clone()));

    // 6. accept
    headers.push((
        "accept".to_string(),
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7".to_string(),
    ));

    // 7. sec-fetch headers
    headers.push(("sec-fetch-site".to_string(), "none".to_string()));
    headers.push(("sec-fetch-mode".to_string(), "navigate".to_string()));
    headers.push(("sec-fetch-user".to_string(), "?1".to_string()));
    headers.push(("sec-fetch-dest".to_string(), "document".to_string()));

    // 8. accept-encoding (Chrome 124+ includes zstd)
    headers.push((
        "accept-encoding".to_string(),
        "gzip, deflate, br, zstd".to_string(),
    ));

    // 9. accept-language
    let accept_language = build_accept_language(&profile.languages);
    headers.push(("accept-language".to_string(), accept_language));

    // 10. priority (Chrome 130+)
    headers.push(("priority".to_string(), "u=0, i".to_string()));

    headers
}

/// Quantize a RAM value (in GB) to the W3 Device Memory spec set
/// `{0.25, 0.5, 1, 2, 4, 8}` GB. Returns the largest spec value
/// that is ≤ `gb` (matches Chrome's `GetApproximateDeviceMemory`).
/// `gb` below 0.25 quantizes to 0.25 (the spec floor).
fn quantize_device_memory(gb: f64) -> f64 {
    const SPEC: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
    if gb < SPEC[0] {
        return SPEC[0];
    }
    let mut out = SPEC[0];
    for &v in &SPEC {
        if v <= gb {
            out = v;
        }
    }
    out
}

/// Chrome platform-version string for `Sec-CH-UA-Platform-Version`.
/// Chrome uses a zero-padded triple even when the OS version is a single
/// number (e.g., Windows 10.0.0 → "10.0.0"; macOS 15.2 → "15.2.0").
fn chrome_platform_version(os_name: &str, os_version: &str) -> String {
    // If the profile's os_version already has enough components, use it verbatim.
    let parts: Vec<&str> = os_version.split('.').collect();
    if parts.len() >= 3 {
        return os_version.to_string();
    }
    match os_name {
        // Chrome on Windows uses the Windows "releaseId" as the major and
        // reports the full triple.
        "Windows" => {
            // "10.0" → "10.0.0", "11" → "11.0.0"
            match parts.len() {
                1 => format!("{}.0.0", parts[0]),
                2 => format!("{}.{}.0", parts[0], parts[1]),
                _ => os_version.to_string(),
            }
        }
        "macOS" => {
            // "15.2" → "15.2.0"
            match parts.len() {
                1 => format!("{}.0.0", parts[0]),
                2 => format!("{}.{}.0", parts[0], parts[1]),
                _ => os_version.to_string(),
            }
        }
        // Linux: Chrome typically reports "" (empty) for platform version on
        // Linux, since there's no canonical release number. Match that.
        "Linux" => String::new(),
        _ => os_version.to_string(),
    }
}

/// Resolve `(chrome_major, chrome_full_version)` from `profile` via the
/// shared single source of truth in [`crate::stealth::ua_ch::resolve_chrome_versions`]
/// so HTTP Client Hints, `window.navigator.userAgentData`, and
/// `WorkerNavigator.userAgentData` always agree identically.
fn resolve_chrome_versions(profile: &StealthProfile) -> (u32, String) {
    resolve_chrome_versions_shared(
        &profile.browser_version,
        &profile.user_agent,
        matches!(profile.device_class, DeviceClass::MobileAndroid),
    )
}

/// Build the `Sec-CH-UA-Full-Version-List` header value dynamically from
/// `profile`'s Chrome major & full version via Chromium's deterministic
/// `GenerateBrandVersionList(seed)` algorithm (`crate::stealth::ua_ch`).
///
/// Brand strings, GREASE version, and permutation order always match
/// [`build_sec_ch_ua`] and JS `navigator.userAgentData` byte-for-byte.
fn build_sec_ch_ua_full_version_list(profile: &StealthProfile) -> String {
    let (major, full_version) = resolve_chrome_versions(profile);
    format_sec_ch_ua_full_version_list(major, &full_version)
}

/// Build the `Sec-CH-UA` header value dynamically from `profile`'s Chrome
/// major version via Chromium's deterministic `GenerateBrandVersionList(seed)`
/// algorithm (`crate::stealth::ua_ch`).
///
/// Emits exact Chromium GREASE brand/version and scatter permutation for any
/// major version (e.g. Chrome 160: `"Chromium";v="160", "Google Chrome";v="160",
/// "Not)A;Brand";v="99"`).
fn build_sec_ch_ua(profile: &StealthProfile) -> String {
    let (major, _) = resolve_chrome_versions(profile);
    format_sec_ch_ua(major)
}

/// Build accept-language with quality values.
pub(super) fn build_accept_language(languages: &[String]) -> String {
    if languages.is_empty() {
        return "en-US,en;q=0.9".to_string();
    }

    let mut parts = Vec::with_capacity(languages.len());
    for (i, lang) in languages.iter().enumerate() {
        if i == 0 {
            parts.push(lang.clone());
        } else {
            // Decrease quality: 0.9, 0.8, 0.7, ...
            let q = 1.0 - (i as f64 * 0.1);
            if q > 0.0 {
                parts.push(format!("{};q={:.1}", lang, q));
            }
        }
    }

    parts.join(",")
}
