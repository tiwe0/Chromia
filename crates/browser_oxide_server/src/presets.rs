//! Built-in stealth preset resolver for REST / WebSocket creation requests.

use browser_oxide::stealth::presets;
use browser_oxide::stealth::StealthProfile;

/// Canonical list of preset names accepted by `POST /api/v1/profiles` and `POST /api/v1/instances`.
pub const KNOWN_PRESETS: &[&str] = &[
    "chrome_160_windows",
    "chrome_160_macos",
    "chrome_160_linux",
    "chrome_160_ru",
    "chrome_160_cn",
    "chrome_160_de",
    "chrome_160_jp",
    "firefox_135_macos",
    "firefox_135_windows",
    "firefox_135_linux",
    "pixel_9_pro_chrome_160",
    "iphone_15_pro_safari_18",
];

/// Backwards-compatible legacy Chrome 148 preset aliases still accepted by [`resolve_preset`].
pub const LEGACY_PRESETS: &[&str] = &[
    "chrome_148_windows",
    "chrome_148_macos",
    "chrome_148_linux",
    "chrome_148_ru",
    "chrome_148_cn",
    "chrome_148_de",
    "chrome_148_jp",
    "pixel_9_pro_chrome_148",
];

/// Resolves a preset name (case-insensitive, supports convenient aliases) into a [`StealthProfile`].
pub fn resolve_preset(name: &str) -> Option<StealthProfile> {
    let normalized = name.trim().to_ascii_lowercase().replace('-', "_");
    match normalized.as_str() {
        // Primary Chrome 160 desktop & regional presets + generic/default aliases
        "chrome_160_windows" | "chrome_windows" | "windows" | "win" => {
            Some(presets::chrome_160_windows())
        }
        "chrome_160_macos" | "chrome_macos" | "macos" | "mac" | "chrome" | "default" => {
            Some(presets::chrome_160_macos())
        }
        "chrome_160_linux" | "chrome_linux" | "linux" => Some(presets::chrome_160_linux()),
        "chrome_160_ru" | "ru" => Some(presets::chrome_160_ru()),
        "chrome_160_cn" | "cn" => Some(presets::chrome_160_cn()),
        "chrome_160_de" | "de" => Some(presets::chrome_160_de()),
        "chrome_160_jp" | "jp" => Some(presets::chrome_160_jp()),
        // Firefox & Safari presets
        "firefox_135_macos" | "firefox_macos" | "firefox" => Some(presets::firefox_135_macos()),
        "firefox_135_windows" | "firefox_windows" => Some(presets::firefox_135_windows()),
        "firefox_135_linux" | "firefox_linux" => Some(presets::firefox_135_linux()),
        "pixel_9_pro_chrome_160" | "pixel_9_pro" | "pixel" | "android" | "chrome_android" => {
            Some(presets::pixel_9_pro_chrome_160())
        }
        "iphone_15_pro_safari_18" | "iphone" | "ios" | "safari_ios" => {
            Some(presets::iphone_15_pro_safari_18())
        }
        // Backwards-compatible legacy Chrome 148 presets
        "chrome_148_windows" => Some(presets::chrome_148_windows()),
        "chrome_148_macos" => Some(presets::chrome_148_macos()),
        "chrome_148_linux" => Some(presets::chrome_148_linux()),
        "chrome_148_ru" => Some(presets::chrome_148_ru()),
        "chrome_148_cn" => Some(presets::chrome_148_cn()),
        "chrome_148_de" => Some(presets::chrome_148_de()),
        "chrome_148_jp" => Some(presets::chrome_148_jp()),
        "pixel_9_pro_chrome_148" => Some(presets::pixel_9_pro_chrome_148()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_known_presets_resolve_and_validate() {
        for name in KNOWN_PRESETS {
            let profile = resolve_preset(name)
                .unwrap_or_else(|| panic!("expected preset '{name}' to resolve"));
            assert!(
                profile.validate().is_ok(),
                "expected preset '{name}' to pass StealthProfile::validate(), got {:?}",
                profile.validate()
            );
            if name.contains("chrome_160") {
                assert!(
                    profile.browser_version.starts_with("160."),
                    "expected Chrome 160 version for '{name}', got '{}'",
                    profile.browser_version
                );
                assert!(
                    profile.user_agent.contains("Chrome/160.0.0.0"),
                    "expected Chrome/160.0.0.0 UA for '{name}', got '{}'",
                    profile.user_agent
                );
            }
        }
    }

    #[test]
    fn legacy_chrome_148_presets_resolve_and_validate() {
        for name in LEGACY_PRESETS {
            let profile = resolve_preset(name)
                .unwrap_or_else(|| panic!("expected legacy preset '{name}' to resolve"));
            assert!(
                profile.validate().is_ok(),
                "expected legacy preset '{name}' to pass StealthProfile::validate(), got {:?}",
                profile.validate()
            );
            assert!(
                profile.browser_version.starts_with("148."),
                "expected Chrome 148 version for legacy '{name}', got '{}'",
                profile.browser_version
            );
            assert!(
                profile.user_agent.contains("Chrome/148.0.0.0"),
                "expected Chrome/148.0.0.0 UA for legacy '{name}', got '{}'",
                profile.user_agent
            );
        }
    }

    #[test]
    fn aliases_and_unknown_preset() {
        for alias in [
            "default",
            "chrome",
            "Chrome-MacOS",
            "chrome_windows",
            "chrome_linux",
            "ru",
            "cn",
            "de",
            "jp",
            "pixel",
            "pixel_9_pro",
            "android",
            "chrome_android",
        ] {
            let profile = resolve_preset(alias)
                .unwrap_or_else(|| panic!("expected alias '{alias}' to resolve"));
            assert!(
                profile.browser_version.starts_with("160."),
                "expected alias '{alias}' to point to Chrome 160, got '{}'",
                profile.browser_version
            );
        }

        assert_eq!(resolve_preset("Chrome-MacOS").unwrap().os_name, "macOS");
        assert_eq!(resolve_preset("pixel_9_pro").unwrap().os_name, "Android");
        assert_eq!(resolve_preset("firefox").unwrap().browser_name, "Firefox");
        assert!(resolve_preset("nonexistent_preset").is_none());
    }
}
