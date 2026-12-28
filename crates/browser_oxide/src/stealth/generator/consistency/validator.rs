//! Strict cross-layer validator checking coherence across TLS, HTTP/2 &
//! Sec-CH-UA, Navigator/UA, WebGL/GPU, Screen/Touch, Audio, and Plugin surfaces.

use crate::stealth::profile::{DeviceClass, StealthProfile};

/// Strictly validate cross-layer coherence across TLS, HTTP/2 & Sec-CH-UA,
/// Navigator/UA, WebGL/GPU, Screen/Touch, Audio, and Plugin surfaces.
///
/// Always includes every check from [`StealthProfile::validate`], plus deeper
/// OS↔GPU↔TLS↔UA↔Screen↔Touch invariants.
pub fn validate_cross_layer(profile: &StealthProfile) -> Result<(), Vec<String>> {
    let mut errors = match profile.validate() {
        Ok(()) => Vec::new(),
        Err(e) => e,
    };

    // 1. DeviceClass <-> OS <-> Browser <-> TLS <-> Touch/Plugins
    match profile.device_class {
        DeviceClass::Desktop => {
            if !matches!(profile.os_name.as_str(), "Windows" | "macOS" | "Linux") {
                errors.push(format!(
                    "Desktop DeviceClass incompatible with os_name '{}'",
                    profile.os_name
                ));
            }
            if profile.max_touch_points != 0 {
                errors.push(format!(
                    "Desktop profile must have max_touch_points=0 (got {})",
                    profile.max_touch_points
                ));
            }
            if profile.pointer_type != "fine" || profile.hover_capability != "hover" {
                errors.push(format!(
                    "Desktop profile must have pointer_type='fine' and hover_capability='hover' (got '{}', '{}')",
                    profile.pointer_type, profile.hover_capability
                ));
            }
            if !profile.ua_model.is_empty() {
                errors.push(format!(
                    "Desktop profile must have empty ua_model (got '{}')",
                    profile.ua_model
                ));
            }
            if !profile.pdf_viewer_enabled || profile.plugins_count == 0 {
                errors.push("Desktop profile should expose PDF viewer and desktop plugins".into());
            }
            if profile.screen_width < 1024 {
                errors.push(format!(
                    "Desktop screen_width {} is unrealistically small",
                    profile.screen_width
                ));
            }
        }
        DeviceClass::MobileAndroid => {
            if profile.os_name != "Android" {
                errors.push(format!(
                    "MobileAndroid requires os_name='Android' (got '{}')",
                    profile.os_name
                ));
            }
            if profile.browser_name != "Chrome" {
                errors.push(format!(
                    "MobileAndroid requires browser_name='Chrome' (got '{}')",
                    profile.browser_name
                ));
            }
            if !matches!(
                profile.tls_impersonate.as_str(),
                "chrome_160_android" | "chrome_148_android" | "chrome_147_android"
            ) {
                errors.push(format!(
                    "MobileAndroid requires tls_impersonate in ['chrome_160_android', 'chrome_148_android', 'chrome_147_android'] (got '{}')",
                    profile.tls_impersonate
                ));
            }
            if !profile.platform.starts_with("Linux") {
                errors.push(format!(
                    "Android platform must start with 'Linux' (got '{}')",
                    profile.platform
                ));
            }
            if profile.ua_model.is_empty() {
                errors.push("MobileAndroid must set a non-empty ua_model".into());
            }
            if profile.cpu_architecture != "arm" {
                errors.push(format!(
                    "MobileAndroid must use arm architecture (got '{}')",
                    profile.cpu_architecture
                ));
            }
            validate_mobile_surface(profile, &mut errors);
        }
        DeviceClass::MobileIOS => {
            if profile.os_name != "iOS" {
                errors.push(format!(
                    "MobileIOS requires os_name='iOS' (got '{}')",
                    profile.os_name
                ));
            }
            if profile.browser_name != "Safari" {
                errors.push(format!(
                    "MobileIOS requires browser_name='Safari' (got '{}')",
                    profile.browser_name
                ));
            }
            if profile.tls_impersonate != "safari_18_ios" {
                errors.push(format!(
                    "MobileIOS requires tls_impersonate='safari_18_ios' (got '{}')",
                    profile.tls_impersonate
                ));
            }
            if profile.platform != "iPhone" {
                errors.push(format!(
                    "MobileIOS requires platform='iPhone' (got '{}')",
                    profile.platform
                ));
            }
            if profile.cpu_architecture != "arm" {
                errors.push(format!(
                    "MobileIOS requires cpu_architecture='arm' (got '{}')",
                    profile.cpu_architecture
                ));
            }
            if profile.color_gamut != "p3" {
                errors.push(format!(
                    "MobileIOS requires color_gamut='p3' (got '{}')",
                    profile.color_gamut
                ));
            }
            validate_mobile_surface(profile, &mut errors);
        }
    }

    // 2. Browser <-> TLS <-> Navigator identity
    match profile.browser_name.as_str() {
        "Chrome" => {
            let valid_tls = match profile.device_class {
                DeviceClass::Desktop => matches!(
                    profile.tls_impersonate.as_str(),
                    "chrome_160" | "chrome_148" | "chrome_147"
                ),
                DeviceClass::MobileAndroid => matches!(
                    profile.tls_impersonate.as_str(),
                    "chrome_160_android" | "chrome_148_android" | "chrome_147_android"
                ),
                DeviceClass::MobileIOS => false,
            };
            if !valid_tls {
                errors.push(format!(
                    "Chrome browser_name mismatched with tls_impersonate '{}'",
                    profile.tls_impersonate
                ));
            }
            if !profile.user_agent.contains("Chrome/") {
                errors.push("Chrome profile UA missing 'Chrome/' token".into());
            }
            if profile.vendor != "Google Inc." {
                errors.push(format!(
                    "Chrome vendor must be 'Google Inc.' (got '{}')",
                    profile.vendor
                ));
            }
            if profile.product_sub != "20030107" {
                errors.push(format!(
                    "Chrome product_sub must be '20030107' (got '{}')",
                    profile.product_sub
                ));
            }
        }
        "Firefox" => {
            if profile.tls_impersonate != "firefox_135" {
                errors.push(format!(
                    "Firefox browser_name mismatched with tls_impersonate '{}'",
                    profile.tls_impersonate
                ));
            }
            if !profile.user_agent.contains("Firefox/") || profile.user_agent.contains("Chrome/") {
                errors.push(format!(
                    "Firefox UA must contain 'Firefox/' and not 'Chrome/': '{}'",
                    profile.user_agent
                ));
            }
            if !profile.vendor.is_empty() {
                errors.push(format!(
                    "Firefox vendor must be empty (got '{}')",
                    profile.vendor
                ));
            }
            if profile.product_sub != "20100101" {
                errors.push(format!(
                    "Firefox product_sub must be '20100101' (got '{}')",
                    profile.product_sub
                ));
            }
            if profile.webgl_vendor != "Mozilla" || profile.webgl_renderer != "Mozilla" {
                errors.push(format!(
                    "Firefox WebGL strings must be masked to 'Mozilla' (got '{}', '{}')",
                    profile.webgl_vendor, profile.webgl_renderer
                ));
            }
        }
        "Safari" => {
            if profile.tls_impersonate != "safari_18_ios" {
                errors.push(format!(
                    "Safari browser_name mismatched with tls_impersonate '{}'",
                    profile.tls_impersonate
                ));
            }
            if !profile.user_agent.contains("Safari/") || profile.user_agent.contains("Chrome/") {
                errors.push(format!(
                    "Safari UA must contain 'Safari/' and not 'Chrome/': '{}'",
                    profile.user_agent
                ));
            }
            if profile.vendor != "Apple Computer, Inc." {
                errors.push(format!(
                    "Safari vendor must be 'Apple Computer, Inc.' (got '{}')",
                    profile.vendor
                ));
            }
        }
        other => {
            errors.push(format!("Unsupported browser_name '{other}'"));
        }
    }

    // 3. UA <-> OS token consistency
    let ua = &profile.user_agent;
    match profile.os_name.as_str() {
        "Windows" => {
            if !ua.contains("Windows NT")
                || ua.contains("Macintosh")
                || ua.contains("X11; Linux")
                || ua.contains("Android")
                || ua.contains("iPhone")
            {
                errors.push(format!("Windows OS contradicts UA '{ua}'"));
            }
        }
        "macOS" => {
            if !ua.contains("Macintosh")
                || ua.contains("Windows NT")
                || ua.contains("X11; Linux")
                || ua.contains("Android")
                || ua.contains("iPhone")
            {
                errors.push(format!("macOS contradicts UA '{ua}'"));
            }
        }
        "Linux" => {
            if !ua.contains("X11; Linux")
                || ua.contains("Windows NT")
                || ua.contains("Macintosh")
                || ua.contains("Android")
                || ua.contains("iPhone")
            {
                errors.push(format!("Linux OS contradicts UA '{ua}'"));
            }
        }
        "Android" => {
            if !ua.contains("Android")
                || !ua.contains("Mobile")
                || ua.contains("Windows NT")
                || ua.contains("Macintosh")
                || ua.contains("iPhone")
            {
                errors.push(format!("Android OS contradicts UA '{ua}'"));
            }
        }
        "iOS" => {
            if !ua.contains("iPhone")
                || ua.contains("Windows NT")
                || ua.contains("X11; Linux")
                || ua.contains("Android")
            {
                errors.push(format!("iOS contradicts UA '{ua}'"));
            }
        }
        other => errors.push(format!("Unsupported os_name '{other}'")),
    }

    // 4. OS <-> GPU / WebGL consistency
    if profile.browser_name != "Firefox" {
        if profile.webgl_vendor != profile.gpu_profile.unmasked_vendor {
            errors.push(format!(
                "webgl_vendor '{}' differs from gpu_profile.unmasked_vendor '{}'",
                profile.webgl_vendor, profile.gpu_profile.unmasked_vendor
            ));
        }
        if profile.webgl_renderer != profile.gpu_profile.unmasked_renderer {
            errors.push(format!(
                "webgl_renderer '{}' differs from gpu_profile.unmasked_renderer '{}'",
                profile.webgl_renderer, profile.gpu_profile.unmasked_renderer
            ));
        }
    }

    let r = &profile.gpu_profile.unmasked_renderer;
    match profile.os_name.as_str() {
        "Windows" => {
            if r.contains("Apple")
                || r.contains("Metal")
                || r.contains("Mesa")
                || r.contains("Adreno")
                || r.contains("Mali")
            {
                errors.push(format!("Windows profile paired with non-Windows GPU '{r}'"));
            }
            if profile.screen_avail_top != 0 {
                errors.push(format!(
                    "Windows profile must have screen_avail_top=0 (got {})",
                    profile.screen_avail_top
                ));
            }
            if profile.color_gamut != "srgb" {
                errors.push(format!(
                    "Windows profile expected color_gamut='srgb' (got '{}')",
                    profile.color_gamut
                ));
            }
        }
        "macOS" => {
            if r.contains("Direct3D11")
                || r.contains("D3D11")
                || r.contains("Mesa")
                || r.contains("Adreno")
                || r.contains("Mali")
            {
                errors.push(format!("macOS profile paired with non-macOS GPU '{r}'"));
            }
            if profile.cpu_architecture == "arm" && !r.contains("Apple") {
                errors.push(format!(
                    "macOS arm profile must pair with Apple Silicon GPU (got '{r}')"
                ));
            }
            if profile.cpu_architecture == "x86" && r.contains("Apple M") {
                errors.push(format!(
                    "macOS x86 Intel profile cannot pair with Apple Silicon GPU '{r}'"
                ));
            }
            if profile.device_pixel_ratio < 2.0 {
                errors.push(format!(
                    "macOS Retina profile must have DPR >= 2.0 (got {})",
                    profile.device_pixel_ratio
                ));
            }
            if profile.screen_avail_top == 0 {
                errors.push("macOS profile must have screen_avail_top > 0 (menu bar)".into());
            }
            if profile.color_gamut != "p3" {
                errors.push(format!(
                    "macOS profile must have color_gamut='p3' (got '{}')",
                    profile.color_gamut
                ));
            }
        }
        "Linux" => {
            if r.contains("Direct3D11")
                || r.contains("D3D11")
                || r.contains("Metal")
                || r.contains("Apple")
                || r.contains("Adreno")
                || r.contains("Mali")
            {
                errors.push(format!("Linux profile paired with non-Linux GPU '{r}'"));
            }
            if profile.screen_avail_top != 0 {
                errors.push(format!(
                    "Linux profile must have screen_avail_top=0 (got {})",
                    profile.screen_avail_top
                ));
            }
            if profile.has_platform_authenticator {
                errors.push("Linux desktop should have has_platform_authenticator=false".into());
            }
        }
        "Android" => {
            if !(r.contains("Adreno") || r.contains("Mali"))
                || r.contains("Direct3D11")
                || r.contains("Metal")
                || r.contains("Apple")
            {
                errors.push(format!("Android profile paired with non-Android GPU '{r}'"));
            }
        }
        "iOS" => {
            if r != "Apple GPU" || profile.gpu_profile.unmasked_vendor != "Apple Inc." {
                errors.push(format!(
                    "iOS profile must pair with 'Apple Inc.' / 'Apple GPU' (got '{}', '{r}')",
                    profile.gpu_profile.unmasked_vendor
                ));
            }
        }
        _ => {}
    }

    // 5. Window/Screen geometry & general invariants
    if profile.screen_avail_width > profile.screen_width
        || profile.screen_avail_height > profile.screen_height
    {
        errors.push("screen_avail dimensions exceed screen dimensions".into());
    }
    if profile.inner_height > profile.screen_height || profile.outer_height < profile.inner_height {
        errors.push("window inner/outer height inconsistency".into());
    }
    if let Some(expected_app) = profile.user_agent.strip_prefix("Mozilla/") {
        if profile.app_version != expected_app {
            errors.push("app_version does not match user_agent without 'Mozilla/' prefix".into());
        }
    }
    if profile.allow_http3 {
        errors.push("allow_http3 must remain false (quinn TP order is randomized)".into());
    }
    if profile.canvas_seed == 0 || profile.audio_seed == 0 {
        errors.push("canvas_seed and audio_seed must be non-zero".into());
    }
    if profile.canvas_seed == profile.audio_seed {
        errors.push("canvas_seed and audio_seed must be distinct".into());
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn validate_mobile_surface(profile: &StealthProfile, errors: &mut Vec<String>) {
    if profile.max_touch_points == 0 {
        errors.push("Mobile profile must have max_touch_points > 0".into());
    }
    if profile.pointer_type != "coarse" || profile.hover_capability != "none" {
        errors.push(format!(
            "Mobile profile must have pointer_type='coarse' and hover_capability='none' (got '{}', '{}')",
            profile.pointer_type, profile.hover_capability
        ));
    }
    if profile.pdf_viewer_enabled || profile.plugins_count != 0 || profile.mime_types_count != 0 {
        errors.push("Mobile profile must have empty plugins/mimeTypes and no PDF viewer".into());
    }
    if profile.screen_width > 600 {
        errors.push(format!(
            "Mobile screen_width {} exceeds smartphone CSS width range",
            profile.screen_width
        ));
    }
}
