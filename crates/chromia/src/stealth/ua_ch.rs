//! Deterministic Chromium User-Agent Client Hints (`Sec-CH-UA*` and
//! `navigator.userAgentData`) single source of truth.
//!
//! Implements Chromium's `GenerateBrandVersionList(seed)` GREASE algorithm from
//! `components/embedder_support/user_agent_utils.cc` so HTTP headers
//! (`net/headers.rs`), `window.navigator.userAgentData`, and
//! `WorkerNavigator.userAgentData` always emit byte-identical brand strings,
//! GREASE versions, and permutation order for any Chrome major version.

use serde::{Deserialize, Serialize};

/// Primary target Chrome major version across presets, headers, and JS UAData.
pub const CHROME_MAJOR: u32 = 160;

/// Primary Chrome 160 full build version for desktop presets (Windows, macOS,
/// Linux; Chromium Dash M160 branch 8195).
pub const CHROME_DESKTOP_FULL_VERSION: &str = "160.0.8195.45";

/// Primary Chrome 160 full build version for Android presets (Chromium Dash
/// M160 branch 8195 Stable Android).
pub const CHROME_ANDROID_FULL_VERSION: &str = "160.0.8195.60";

/// Chromium `greasey_chars` table (11 entries) from
/// `components/embedder_support/user_agent_utils.cc`.
const GREASE_CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];

/// Chromium `greased_versions` table (3 entries).
const GREASE_VERSIONS: [&str; 3] = ["8", "99", "24"];

/// Chromium 6-entry brand permutation table (`orders[seed % 6]`).
///
/// Applied via **scatter** placement (`out[order[0]] = GREASE`,
/// `out[order[1]] = Chromium`, `out[order[2]] = Google Chrome`), matching
/// Chromium's `greased_brand_version_list[order[i]] = ...`.
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

/// A single `(brand, version)` entry in `Sec-CH-UA`, `Sec-CH-UA-Full-Version-List`,
/// `navigator.userAgentData.brands`, or `fullVersionList`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandVersion {
    pub brand: String,
    pub version: String,
}

/// Deterministic Chromium `GenerateBrandVersionList(seed = major)` with scatter
/// placement.
///
/// Returns `(brands, full_version_list)` in identical spec order:
/// - `brands` carries significant (major) versions (e.g. `"160"`, `"99"`).
/// - `full_version_list` carries `full_version` for Chromium / Google Chrome
///   and `"{grease_sig}.0.0.0"` for the GREASE entry.
pub fn chrome_brand_version_lists(
    major: u32,
    full_version: &str,
) -> (Vec<BrandVersion>, Vec<BrandVersion>) {
    let seed = major as usize;
    let c0 = GREASE_CHARS[seed % GREASE_CHARS.len()];
    let c1 = GREASE_CHARS[(seed + 1) % GREASE_CHARS.len()];
    let grease_brand = format!("Not{c0}A{c1}Brand");
    let grease_sig = GREASE_VERSIONS[seed % GREASE_VERSIONS.len()];
    let grease_full = format!("{grease_sig}.0.0.0");

    let major_str = major.to_string();
    let order = ORDERS[seed % ORDERS.len()];

    let mut sig_slots: [Option<BrandVersion>; 3] = [None, None, None];
    sig_slots[order[0]] = Some(BrandVersion {
        brand: grease_brand.clone(),
        version: grease_sig.to_string(),
    });
    sig_slots[order[1]] = Some(BrandVersion {
        brand: "Chromium".to_string(),
        version: major_str.clone(),
    });
    sig_slots[order[2]] = Some(BrandVersion {
        brand: "Google Chrome".to_string(),
        version: major_str,
    });

    let mut full_slots: [Option<BrandVersion>; 3] = [None, None, None];
    full_slots[order[0]] = Some(BrandVersion {
        brand: grease_brand,
        version: grease_full,
    });
    full_slots[order[1]] = Some(BrandVersion {
        brand: "Chromium".to_string(),
        version: full_version.to_string(),
    });
    full_slots[order[2]] = Some(BrandVersion {
        brand: "Google Chrome".to_string(),
        version: full_version.to_string(),
    });

    (
        sig_slots.into_iter().flatten().collect(),
        full_slots.into_iter().flatten().collect(),
    )
}

/// Format a brand-version list into a RFC 8941 structured-field header value.
fn format_brand_list(list: &[BrandVersion]) -> String {
    list.iter()
        .map(|bv| format!("\"{}\";v=\"{}\"", bv.brand, bv.version))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Format the HTTP `Sec-CH-UA` header value for a given Chrome `major` version.
pub fn format_sec_ch_ua(major: u32) -> String {
    let (brands, _) = chrome_brand_version_lists(major, "");
    format_brand_list(&brands)
}

/// Format the HTTP `Sec-CH-UA-Full-Version-List` header value for a given
/// Chrome `major` and `full_version`.
pub fn format_sec_ch_ua_full_version_list(major: u32, full_version: &str) -> String {
    let (_, full_list) = chrome_brand_version_lists(major, full_version);
    format_brand_list(&full_list)
}

/// Extract the Chrome major version from a `User-Agent` string (e.g.
/// `"Chrome/160.0.0.0"` or `"HeadlessChrome/148.0.0.0"`).
///
/// Returns `None` for non-Chrome user agents (Firefox, Safari, etc.).
pub fn extract_chrome_major(user_agent: &str) -> Option<u32> {
    let pos = user_agent.find("Chrome/")?;
    let rest = &user_agent[pos + "Chrome/".len()..];
    let token = rest.split(['.', ' ', ';', ')']).next()?;
    token.parse::<u32>().ok()
}

/// Resolve `(major, full_version)` consistently across HTTP (`net/headers`),
/// main-frame JS (`navigator.userAgentData`), and Workers.
///
/// Precedence:
/// 1. Leading numeric major component of `browser_version` (trimmed, when
///    non-empty and valid), else `extract_chrome_major(user_agent)`, else
///    [`CHROME_MAJOR`].
/// 2. `full_version` uses `browser_version` verbatim (trimmed) when non-empty;
///    when empty, uses [`CHROME_ANDROID_FULL_VERSION`] /
///    [`CHROME_DESKTOP_FULL_VERSION`] iff `major == CHROME_MAJOR`, else
///    `"{major}.0.0.0"`.
pub fn resolve_chrome_versions(
    browser_version: &str,
    user_agent: &str,
    is_mobile_android: bool,
) -> (u32, String) {
    let trimmed = browser_version.trim();
    let major = trimmed
        .split('.')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| extract_chrome_major(user_agent))
        .unwrap_or(CHROME_MAJOR);
    let full = if !trimmed.is_empty() {
        trimmed.to_string()
    } else if major == CHROME_MAJOR {
        if is_mobile_android {
            CHROME_ANDROID_FULL_VERSION.to_string()
        } else {
            CHROME_DESKTOP_FULL_VERSION.to_string()
        }
    } else {
        format!("{major}.0.0.0")
    };
    (major, full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empirical_chrome_146_grease_and_order() {
        assert_eq!(
            format_sec_ch_ua(146),
            r#""Chromium";v="146", "Not-A.Brand";v="24", "Google Chrome";v="146""#
        );
        assert_eq!(
            format_sec_ch_ua_full_version_list(146, "146.0.7680.178"),
            r#""Chromium";v="146.0.7680.178", "Not-A.Brand";v="24.0.0.0", "Google Chrome";v="146.0.7680.178""#
        );
    }

    #[test]
    fn empirical_chrome_147_grease_and_scatter_order() {
        // 147 % 6 == 3 -> order [1, 2, 0] (non-involution; proves scatter vs gather).
        assert_eq!(
            format_sec_ch_ua(147),
            r#""Google Chrome";v="147", "Not.A/Brand";v="8", "Chromium";v="147""#
        );
        assert_eq!(
            format_sec_ch_ua_full_version_list(147, "147.0.7727.117"),
            r#""Google Chrome";v="147.0.7727.117", "Not.A/Brand";v="8.0.0.0", "Chromium";v="147.0.7727.117""#
        );
    }

    #[test]
    fn empirical_chrome_148_live_capture_grease_and_scatter_order() {
        // 148 % 6 == 4 -> order [2, 0, 1] (verified live against local Chrome 148.0.7778.167).
        assert_eq!(
            format_sec_ch_ua(148),
            r#""Chromium";v="148", "Google Chrome";v="148", "Not/A)Brand";v="99""#
        );
        assert_eq!(
            format_sec_ch_ua_full_version_list(148, "148.0.7778.167"),
            r#""Chromium";v="148.0.7778.167", "Google Chrome";v="148.0.7778.167", "Not/A)Brand";v="99.0.0.0""#
        );
    }

    #[test]
    fn chrome_160_desktop_and_android_exact_values_and_determinism() {
        let expected_sig = r#""Chromium";v="160", "Google Chrome";v="160", "Not)A;Brand";v="99""#;
        let expected_desktop_full = r#""Chromium";v="160.0.8195.45", "Google Chrome";v="160.0.8195.45", "Not)A;Brand";v="99.0.0.0""#;
        let expected_android_full = r#""Chromium";v="160.0.8195.60", "Google Chrome";v="160.0.8195.60", "Not)A;Brand";v="99.0.0.0""#;

        assert_eq!(format_sec_ch_ua(CHROME_MAJOR), expected_sig);
        assert_eq!(
            format_sec_ch_ua_full_version_list(CHROME_MAJOR, CHROME_DESKTOP_FULL_VERSION),
            expected_desktop_full
        );
        assert_eq!(
            format_sec_ch_ua_full_version_list(CHROME_MAJOR, CHROME_ANDROID_FULL_VERSION),
            expected_android_full
        );

        // Brands and fullVersionList must have identical ordering and be deterministic.
        let (brands1, full1) =
            chrome_brand_version_lists(CHROME_MAJOR, CHROME_DESKTOP_FULL_VERSION);
        let (brands2, full2) =
            chrome_brand_version_lists(CHROME_MAJOR, CHROME_DESKTOP_FULL_VERSION);
        assert_eq!(brands1, brands2);
        assert_eq!(full1, full2);
        assert_eq!(brands1.len(), 3);
        assert_eq!(full1.len(), 3);
        for (b, f) in brands1.iter().zip(full1.iter()) {
            assert_eq!(b.brand, f.brand);
        }
        assert_eq!(
            brands1,
            vec![
                BrandVersion {
                    brand: "Chromium".into(),
                    version: "160".into(),
                },
                BrandVersion {
                    brand: "Google Chrome".into(),
                    version: "160".into(),
                },
                BrandVersion {
                    brand: "Not)A;Brand".into(),
                    version: "99".into(),
                },
            ]
        );
    }

    #[test]
    fn extract_chrome_major_parses_chrome_and_ignores_other_browsers() {
        assert_eq!(
            extract_chrome_major(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36"
            ),
            Some(160)
        );
        assert_eq!(
            extract_chrome_major(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/148.0.0.0 Safari/537.36"
            ),
            Some(148)
        );
        assert_eq!(
            extract_chrome_major(
                "Mozilla/5.0 (X11; Linux x86_64; rv:135.0) Gecko/20100101 Firefox/135.0"
            ),
            None
        );
        assert_eq!(
            extract_chrome_major(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0.1 Mobile/15E148 Safari/604.1"
            ),
            None
        );
    }

    #[test]
    fn resolve_chrome_versions_unifies_precedence_and_empty_fallbacks() {
        let ua_160_desk =
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36";
        let ua_160_android =
            "Mozilla/5.0 (Linux; Android 15; Pixel 9 Pro Build/AP4A.250105.002) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Mobile Safari/537.36";
        let ua_148_desk =
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36";

        // Explicit browser_version takes precedence over UA major.
        assert_eq!(
            resolve_chrome_versions("147.0.7727.117", ua_160_desk, false),
            (147, "147.0.7727.117".to_string())
        );

        // Empty browser_version on Chrome 160 desktop & Android uses canonical 160 build.
        assert_eq!(
            resolve_chrome_versions("", ua_160_desk, false),
            (160, CHROME_DESKTOP_FULL_VERSION.to_string())
        );
        assert_eq!(
            resolve_chrome_versions("   ", ua_160_android, true),
            (160, CHROME_ANDROID_FULL_VERSION.to_string())
        );

        // Empty browser_version on legacy Chrome 148 synthesizes "148.0.0.0" (never 160.*).
        assert_eq!(
            resolve_chrome_versions("", ua_148_desk, false),
            (148, "148.0.0.0".to_string())
        );
        assert_eq!(
            resolve_chrome_versions("", ua_148_desk, true),
            (148, "148.0.0.0".to_string())
        );

        // Empty browser_version + non-Chrome UA falls back to CHROME_MAJOR + canonical build.
        assert_eq!(
            resolve_chrome_versions("", "", false),
            (CHROME_MAJOR, CHROME_DESKTOP_FULL_VERSION.to_string())
        );
        assert_eq!(
            resolve_chrome_versions("", "", true),
            (CHROME_MAJOR, CHROME_ANDROID_FULL_VERSION.to_string())
        );
    }
}
