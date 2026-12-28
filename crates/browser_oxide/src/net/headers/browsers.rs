//! Firefox 135 and Safari iOS 18 ordered HTTP header builders.
//!
//! Separated from Chrome header builders (`net/headers/mod.rs`) to keep each
//! browser family's wire-order specification self-contained and easy to audit.

use super::{build_accept_language, compute_sec_fetch_site};
use crate::stealth::StealthProfile;

// ============================================================================
// Firefox 135 header builder
// ----------------------------------------------------------------------------
// Empirical Firefox 135 header order from a real Firefox network capture.
// Firefox sends a distinctly different header set than Chrome:
//   - NO sec-ch-ua / sec-ch-ua-mobile / sec-ch-ua-platform — these are
//     Chrome-only (User Agent Client Hints aren't implemented in Firefox).
//   - NO `priority` header.
//   - `accept` is shorter: no avif/webp/apng/signed-exchange.
//   - `accept-language` quality values: q=0.5 not q=0.9.
//   - HTTP/1-style headers (`connection: keep-alive`, explicit `host:`)
//     surface in the request capture; over the wire on H2 they
//     become pseudo-headers that the HTTP/2 stack handles automatically.
//
// Header order (from capture):
// 1. host
// 2. user-agent
// 3. accept
// 4. accept-language
// 5. accept-encoding
// 6. connection
// 7. upgrade-insecure-requests
// 8. sec-fetch-dest
// 9. sec-fetch-mode
// 10. sec-fetch-site
// 11. sec-fetch-user
//
// `host` and `connection` are connection-level — most HTTP/2 clients write
// them as pseudo-headers, but listing them here ensures byte-equivalence
// with the reference capture if we ever serialize for diagnostic comparison.

/// Build ordered Firefox 135 nav headers from a stealth profile.
pub fn firefox_headers(profile: &StealthProfile) -> Vec<(String, String)> {
    firefox_headers_impl(profile, "none", true)
}

/// Same-origin reload variant — sec-fetch-site flips to "same-origin" and
/// sec-fetch-user is omitted (no user gesture).
pub fn firefox_headers_reload(profile: &StealthProfile, referer: &str) -> Vec<(String, String)> {
    let mut hdrs = firefox_headers_impl(profile, "same-origin", false);
    hdrs.push(("referer".to_string(), referer.to_string()));
    hdrs
}

/// Build headers for a `window.fetch()` request from JS (Firefox-class).
pub fn firefox_headers_fetch(
    profile: &StealthProfile,
    target_url: &str,
    origin: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(10);

    headers.push(("user-agent".to_string(), profile.user_agent.clone()));
    headers.push(("accept".to_string(), "*/*".to_string()));
    headers.push((
        "accept-language".to_string(),
        build_firefox_accept_language(&profile.languages),
    ));
    headers.push((
        "accept-encoding".to_string(),
        "gzip, deflate, br, zstd".to_string(),
    ));

    let site = compute_sec_fetch_site(target_url, origin);
    headers.push(("sec-fetch-dest".to_string(), "empty".to_string()));
    headers.push(("sec-fetch-mode".to_string(), "cors".to_string()));
    headers.push(("sec-fetch-site".to_string(), site.to_string()));

    if let Some(o) = origin {
        headers.push(("origin".to_string(), o.to_string()));
        headers.push((
            "referer".to_string(),
            format!("{}/", o.trim_end_matches('/')),
        ));
    }

    headers
}

fn firefox_headers_impl(
    profile: &StealthProfile,
    sec_fetch_site: &str,
    include_sec_fetch_user: bool,
) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(9);

    // user-agent
    headers.push(("user-agent".to_string(), profile.user_agent.clone()));

    // accept — Firefox shorter form (no avif/webp/apng/signed-exchange)
    headers.push((
        "accept".to_string(),
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_string(),
    ));

    // accept-language — Firefox uses q=0.5 not q=0.9
    headers.push((
        "accept-language".to_string(),
        build_firefox_accept_language(&profile.languages),
    ));

    // accept-encoding (Firefox 135+ includes zstd)
    headers.push((
        "accept-encoding".to_string(),
        "gzip, deflate, br, zstd".to_string(),
    ));

    // NOTE: `connection: keep-alive` appeared in the reference Firefox
    // capture, but it's a connection-specific header forbidden in
    // HTTP/2 (RFC 7540 §8.1.2.2). The HTTP/2 stack strips it before
    // sending, but our http2 lib rejects it as malformed at insertion
    // time. Omit it here. Same for `host` — pseudo-header on HTTP/2.

    // upgrade-insecure-requests
    headers.push(("upgrade-insecure-requests".to_string(), "1".to_string()));

    // sec-fetch-* — Firefox supports these (added in v92).
    headers.push(("sec-fetch-dest".to_string(), "document".to_string()));
    headers.push(("sec-fetch-mode".to_string(), "navigate".to_string()));
    headers.push(("sec-fetch-site".to_string(), sec_fetch_site.to_string()));
    if include_sec_fetch_user {
        headers.push(("sec-fetch-user".to_string(), "?1".to_string()));
    }

    headers
}

// =============================================================================
// Safari iOS 18 header builders
// =============================================================================
//
// Safari does NOT send sec-fetch-*, sec-ch-ua-*, priority, or
// upgrade-insecure-requests. Header set is much shorter than Chrome's.
// Per real iOS Safari 18 captures and reference Safari signatures.
//
// The `Accept` value uses Safari's specific MIME ordering (no avif/webp/apng,
// no signed-exchange). `Accept-Encoding` excludes zstd (Safari has not adopted
// it as of iOS 18).

/// Build Safari headers for a fresh user navigation.
pub fn safari_headers(profile: &StealthProfile) -> Vec<(String, String)> {
    safari_headers_impl(profile, /*referer*/ None)
}

/// Same-origin reload variant — adds Referer header (no other deltas
/// because Safari doesn't have sec-fetch-*).
pub fn safari_headers_reload(profile: &StealthProfile, referer: &str) -> Vec<(String, String)> {
    safari_headers_impl(profile, Some(referer))
}

/// Build headers for a `window.fetch()` request from JS in Safari.
pub fn safari_headers_fetch(
    profile: &StealthProfile,
    target_url: &str,
    origin: Option<&str>,
) -> Vec<(String, String)> {
    let mut headers = Vec::with_capacity(7);
    headers.push(("accept".to_string(), "*/*".to_string()));
    headers.push((
        "accept-language".to_string(),
        build_safari_accept_language(&profile.languages),
    ));
    headers.push((
        "accept-encoding".to_string(),
        "gzip, deflate, br".to_string(),
    ));
    headers.push(("user-agent".to_string(), profile.user_agent.clone()));
    if let Some(o) = origin {
        headers.push(("origin".to_string(), o.to_string()));
        headers.push((
            "referer".to_string(),
            format!("{}/", o.trim_end_matches('/')),
        ));
    }
    let _ = target_url;
    headers
}

fn safari_headers_impl(profile: &StealthProfile, referer: Option<&str>) -> Vec<(String, String)> {
    // Canonical Safari iOS 18.4 header order per reference Safari captures:
    //   1. sec-fetch-dest: document
    //   2. user-agent
    //   3. accept
    //   4. sec-fetch-site: none
    //   5. sec-fetch-mode: navigate
    //   6. accept-language
    //   7. priority: u=0, i
    //   8. accept-encoding
    // (Host is a pseudo-header on h2; Cookie is added by the HttpClient layer.)
    // Note: Safari DOES send sec-fetch-{dest,site,mode} on top-level
    // navigations (since 16.4) but NOT sec-fetch-user. zstd absent (iOS 18
    // hasn't adopted it; iOS 26 ships it).
    let mut headers = Vec::with_capacity(9);

    headers.push(("sec-fetch-dest".to_string(), "document".to_string()));
    headers.push(("user-agent".to_string(), profile.user_agent.clone()));
    headers.push((
        "accept".to_string(),
        // Safari's specific Accept ordering — no avif/webp/apng, no signed-exchange.
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_string(),
    ));
    let site = if referer.is_some() {
        "same-origin"
    } else {
        "none"
    };
    headers.push(("sec-fetch-site".to_string(), site.to_string()));
    headers.push(("sec-fetch-mode".to_string(), "navigate".to_string()));
    headers.push((
        "accept-language".to_string(),
        build_safari_accept_language(&profile.languages),
    ));
    headers.push(("priority".to_string(), "u=0, i".to_string()));
    headers.push((
        "accept-encoding".to_string(),
        "gzip, deflate, br".to_string(),
    ));
    if let Some(r) = referer {
        headers.push(("referer".to_string(), r.to_string()));
    }
    headers
}

/// Safari Accept-Language uses q=0.9 step (same as Chrome) but with a
/// different second-language padding pattern. Conservative impl: same as
/// chrome until we verify the iOS-specific quirk worth modeling.
pub(super) fn build_safari_accept_language(languages: &[String]) -> String {
    build_accept_language(languages)
}

/// Build accept-language Firefox-style — q=0.5 step instead of q=0.9.
/// Verified from real Firefox 135 capture.
pub(super) fn build_firefox_accept_language(languages: &[String]) -> String {
    if languages.is_empty() {
        return "en-US,en;q=0.5".to_string();
    }
    let mut parts = Vec::with_capacity(languages.len());
    for (i, lang) in languages.iter().enumerate() {
        if i == 0 {
            parts.push(lang.clone());
        } else {
            // Firefox uses fixed q=0.5 for the first secondary, q=0.3 for
            // the next, etc. — verified pattern from real Firefox 135.
            let q = 0.5 - ((i - 1) as f64 * 0.2);
            if q > 0.0 {
                parts.push(format!("{};q={:.1}", lang, q));
            }
        }
    }
    parts.join(",")
}
