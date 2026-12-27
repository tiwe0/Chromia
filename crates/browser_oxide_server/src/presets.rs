//! Built-in stealth preset resolver for REST / WebSocket creation requests.

use browser_oxide::stealth::presets;
use browser_oxide::stealth::StealthProfile;

/// Canonical list of preset names accepted by `POST /api/v1/profiles` and `POST /api/v1/instances`.
pub const KNOWN_PRESETS: &[&str] = &[
    "chrome_148_windows",
    "chrome_148_macos",
    "chrome_148_linux",
    "chrome_148_ru",
    "chrome_148_cn",
    "chrome_148_de",
    "chrome_148_jp",
    "firefox_135_macos",
    "firefox_135_windows",
    "firefox_135_linux",
    "pixel_9_pro_chrome_148",
    "iphone_15_pro_safari_18",
];

/// Resolves a preset name (case-insensitive, supports convenient aliases) into a [`StealthProfile`].
pub fn resolve_preset(name: &str) -> Option<StealthProfile> {
    let normalized = name.trim().to_ascii_lowercase().replace('-', "_");
    match normalized.as_str() {
        "chrome_148_windows" | "chrome_windows" | "windows" | "win" => {
            Some(presets::chrome_148_windows())
        }
        "chrome_148_macos" | "chrome_macos" | "macos" | "mac" | "chrome" => {
            Some(presets::chrome_148_macos())
        }
        "chrome_148_linux" | "chrome_linux" | "linux" => Some(presets::chrome_148_linux()),
        "chrome_148_ru" | "ru" => Some(presets::chrome_148_ru()),
        "chrome_148_cn" | "cn" => Some(presets::chrome_148_cn()),
        "chrome_148_de" | "de" => Some(presets::chrome_148_de()),
        "chrome_148_jp" | "jp" => Some(presets::chrome_148_jp()),
        "firefox_135_macos" | "firefox_macos" | "firefox" => Some(presets::firefox_135_macos()),
        "firefox_135_windows" | "firefox_windows" => Some(presets::firefox_135_windows()),
        "firefox_135_linux" | "firefox_linux" => Some(presets::firefox_135_linux()),
        "pixel_9_pro_chrome_148" | "pixel" | "android" | "chrome_android" => {
            Some(presets::pixel_9_pro_chrome_148())
        }
        "iphone_15_pro_safari_18" | "iphone" | "ios" | "safari_ios" => {
            Some(presets::iphone_15_pro_safari_18())
        }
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
        }
    }

    #[test]
    fn aliases_and_unknown_preset() {
        assert_eq!(resolve_preset("Chrome-MacOS").unwrap().os_name, "macOS");
        assert_eq!(resolve_preset("firefox").unwrap().browser_name, "Firefox");
        assert!(resolve_preset("nonexistent_preset").is_none());
    }
}
