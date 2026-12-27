//! Cross-layer fingerprint consistency resolver and strict validator.
//!
//! Translates raw Bayesian network samples (from either our bundled dataset or
//! external Apify / `veilus/fingerprint-generator` networks) into a fully
//! coherent [`crate::stealth::StealthProfile`] where TLS/JA4, HTTP/2 &
//! Sec-CH-UA client hints, User-Agent, Navigator properties, WebGL/GPU
//! surfaces, screen geometry, audio sample rate, and deterministic fingerprint
//! seeds agree across every layer.

mod apify;
mod resolver;
mod validator;

pub use resolver::resolve_profile;
pub use validator::validate_cross_layer;

/// Canonicalize a user or external-network OS string into one of
/// `"windows" | "macos" | "linux" | "android" | "ios"`.
pub fn canonical_os(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower == "windows"
        || lower == "win"
        || lower.starts_with("win1")
        || lower.contains("windows")
    {
        Some("windows")
    } else if lower == "macos"
        || lower == "mac"
        || lower == "osx"
        || lower == "darwin"
        || lower.contains("mac os")
        || lower.contains("macintosh")
    {
        Some("macos")
    } else if lower == "android" || lower.contains("android") {
        Some("android")
    } else if lower == "ios" || lower == "iphone" || lower == "ipad" || lower.contains("iphone os")
    {
        Some("ios")
    } else if lower == "linux" || lower == "ubuntu" || lower == "fedora" || lower.contains("linux")
    {
        Some("linux")
    } else {
        None
    }
}

/// Canonicalize a user or external-network browser string into one of
/// `"chrome" | "firefox" | "safari"`.
pub fn canonical_browser(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("firefox") || lower == "ff" || lower == "gecko" {
        Some("firefox")
    } else if lower.contains("chrome") || lower.contains("chromium") || lower.contains("crios") {
        Some("chrome")
    } else if lower.contains("safari") {
        Some("safari")
    } else {
        None
    }
}

/// Canonicalize a device string into `"desktop"` or `"mobile"`.
pub fn canonical_device(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "desktop" | "pc" | "laptop" => Some("desktop"),
        "mobile" | "phone" | "smartphone" | "mobile_android" | "mobileandroid" | "mobile_ios"
        | "mobileios" => Some("mobile"),
        _ => None,
    }
}
