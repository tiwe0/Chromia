//! Cross-layer fingerprint consistency resolver and strict validator.
//!
//! Translates raw Bayesian network samples (from either our bundled dataset or
//! external Apify / `veilus/fingerprint-generator` networks) into a fully
//! coherent [`StealthProfile`] where TLS/JA4, HTTP/2 & Sec-CH-UA client hints,
//! User-Agent, Navigator properties, WebGL/GPU surfaces, screen geometry, audio
//! sample rate, and deterministic fingerprint seeds agree across every layer.

use std::collections::BTreeMap;

use rand::RngExt;
use rand_chacha::rand_core::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde_json::Value;

use crate::stealth::generator::dataset::{self, GpuSpec, LocaleSpec, ScreenSpec};
use crate::stealth::generator::{FingerprintMetadata, GeneratorError};
use crate::stealth::profile::{DeviceClass, MediaDeviceInfo, StealthProfile};

/// Domain-separation mixing constant used to derive `canvas_seed`, `audio_seed`,
/// and media device IDs independently from the Bayesian sampling RNG stream.
const SEED_DERIVATION_MIX: u64 = 0x9E37_79B9_7F4A_7C15;

/// Prefix Apify's `fingerprint-generator` uses for JSON-encoded node values.
const APIFY_STRINGIFIED_PREFIX: &str = "*STRINGIFIED*";

/// Latest stable Chrome 148 versions matching `stealth::presets` and `net::tls`.
const CHROME_FULL_VERSION_WIN_MAC_ANDROID: &str = "148.0.7778.168";
const CHROME_FULL_VERSION_LINUX: &str = "148.0.7778.167";
const FIREFOX_VERSION: &str = "135.0";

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

/// Build a completely consistent [`StealthProfile`] and [`FingerprintMetadata`]
/// from a raw Bayesian node assignment and deterministic `master_seed`.
pub fn resolve_profile(
    sampled: &BTreeMap<String, String>,
    master_seed: u64,
    network_source: &str,
    locale_override: Option<&str>,
) -> Result<(StealthProfile, FingerprintMetadata), GeneratorError> {
    let mut deriv_rng = ChaCha8Rng::seed_from_u64(master_seed ^ SEED_DERIVATION_MIX);

    // 1. Extract and canonicalize primary identity dimensions (supporting both
    //    native node names and Apify / veilus `fingerprint-network` node names).
    let nav_json = sampled.get("navigator").and_then(|s| parse_apify_json(s));

    let raw_ua =
        first_non_empty(sampled, &["User-Agent", "userAgent", "user_agent"]).or_else(|| {
            nav_json
                .as_ref()
                .and_then(|v| v.get("userAgent"))
                .and_then(Value::as_str)
        });

    let os_family = first_non_empty(sampled, &["os", "*OPERATING_SYSTEM", "operatingSystem"])
        .and_then(canonical_os)
        .or_else(|| raw_ua.and_then(infer_os_from_ua))
        .or_else(|| {
            first_non_empty(sampled, &["device", "*DEVICE", "deviceType"])
                .and_then(canonical_device)
                .map(|d| if d == "mobile" { "android" } else { "windows" })
        })
        .unwrap_or("windows");

    let device_category = match os_family {
        "android" | "ios" => "mobile",
        _ => "desktop",
    };

    let raw_browser = first_non_empty(sampled, &["browser", "*BROWSER", "browserName"])
        .and_then(canonical_browser)
        .or_else(|| raw_ua.and_then(infer_browser_from_ua));

    // Align browser family with what `browser_oxide`'s TLS + header stack can
    // faithfully impersonate for this OS without cross-layer JA4 contradictions.
    let browser_family = match (os_family, raw_browser) {
        ("ios", _) => "safari",
        ("android", _) => "chrome",
        (_, Some("firefox")) => "firefox",
        _ => "chrome",
    };

    // 2. Resolve OS version.
    let raw_os_ver = first_non_empty(sampled, &["os_version", "osVersion"]);
    let os_version_token = resolve_os_version(os_family, raw_os_ver);

    // 3. Resolve CPU architecture (strictly valid for OS).
    let raw_arch = first_non_empty(sampled, &["cpu_arch", "cpuArchitecture", "architecture"]);
    let cpu_arch = match os_family {
        "windows" | "linux" => "x86",
        "android" | "ios" => "arm",
        "macos" => match raw_arch.map(str::to_ascii_lowercase).as_deref() {
            Some("x86" | "x86_64" | "intel") => "x86",
            _ => "arm",
        },
        _ => "x86",
    };

    // 4. Resolve GPU strictly matching `(os_family, cpu_arch)`.
    let gpu_spec = resolve_gpu(sampled, os_family, cpu_arch);

    // 5. Resolve screen geometry strictly matching `os_family` (and mobile model).
    let screen = resolve_screen(sampled, os_family);

    // 6. Resolve hardware `(cpu_cores, device_memory)`.
    let (cpu_cores, device_memory) =
        resolve_hardware(sampled, nav_json.as_ref(), os_family, cpu_arch, gpu_spec.id);

    // 7. Resolve locale & timezone.
    let locale_spec = resolve_locale(sampled, nav_json.as_ref(), locale_override);
    let tz_idx = if locale_spec.timezones.len() <= 1 {
        0
    } else {
        deriv_rng.random_range(0..locale_spec.timezones.len())
    };
    let timezone = locale_spec.timezones[tz_idx].to_string();

    // 8. Resolve color scheme and connection parameters.
    let prefers_color_scheme = match first_non_empty(sampled, &["color_scheme", "colorScheme"])
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("dark") => "dark".to_string(),
        _ => "light".to_string(),
    };
    let conn = dataset::connection_spec(
        first_non_empty(sampled, &["connection", "connectionType"]).unwrap_or("fast"),
    );

    // 9. Derive deterministic canvas_seed, audio_seed, and media_devices from master_seed.
    let canvas_seed = next_nonzero_u64(&mut deriv_rng);
    let mut audio_seed = next_nonzero_u64(&mut deriv_rng);
    while audio_seed == canvas_seed {
        audio_seed = next_nonzero_u64(&mut deriv_rng);
    }
    let media_devices = deterministic_media_devices(&mut deriv_rng, device_category == "mobile");

    // 10. Assemble coherent OS/Browser/TLS/UA/Navigator/WebGL/Screen fields.
    let (
        device_class,
        tls_impersonate,
        browser_name,
        browser_version,
        os_name,
        os_version,
        platform,
        platform_version,
        vendor,
        product_sub,
        ua_model,
        user_agent,
    ) = build_identity(os_family, &os_version_token, browser_family, &screen);

    let app_version = user_agent
        .strip_prefix("Mozilla/")
        .unwrap_or(&user_agent)
        .to_string();

    let (webgl_vendor, webgl_renderer) = if browser_family == "firefox" {
        ("Mozilla".to_string(), "Mozilla".to_string())
    } else {
        (
            gpu_spec.profile.unmasked_vendor.clone(),
            gpu_spec.profile.unmasked_renderer.clone(),
        )
    };

    let is_mobile = device_category == "mobile";
    let (max_touch_points, pointer_type, hover_capability) = if is_mobile {
        (5u8, "coarse".to_string(), "none".to_string())
    } else {
        (0u8, "fine".to_string(), "hover".to_string())
    };

    let (pdf_viewer_enabled, plugins_count, mime_types_count) = if is_mobile {
        (false, 0u32, 0u32)
    } else {
        (true, 5u32, 2u32)
    };

    let color_gamut = match os_family {
        "macos" | "ios" => "p3".to_string(),
        _ => "srgb".to_string(),
    };

    let audio_sample_rate = match (os_family, cpu_arch) {
        ("macos", "arm") | ("ios", _) => 48_000,
        _ => 44_100,
    };

    let has_platform_authenticator = matches!(os_family, "windows" | "macos");

    let (inner_width, inner_height, outer_width, outer_height) = if is_mobile {
        (screen.width, screen.height, screen.width, screen.height)
    } else {
        // Real desktop Chrome/Firefox toolbar + tab strip + bookmarks bar height.
        let chrome_ui_height: u32 = match os_family {
            "macos" => 86,
            "linux" => 84,
            _ => 71,
        };
        let inner_h = screen
            .avail_height
            .saturating_sub(chrome_ui_height)
            .max(400);
        (screen.width, inner_h, screen.width, screen.height)
    };

    let profile = StealthProfile {
        user_agent,
        browser_name,
        browser_version,
        os_name,
        os_version,
        platform,
        vendor,
        vendor_sub: String::new(),
        product_sub,
        app_version,

        screen_width: screen.width,
        screen_height: screen.height,
        screen_avail_width: screen.avail_width,
        screen_avail_height: screen.avail_height,
        screen_avail_top: screen.avail_top,
        screen_color_depth: screen.color_depth,
        device_pixel_ratio: screen.dpr,
        cpu_cores,
        device_memory,
        max_touch_points,

        webgl_vendor,
        webgl_renderer,
        gpu_profile: gpu_spec.profile,

        language: locale_spec.language.to_string(),
        languages: locale_spec
            .languages
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        timezone,

        cpu_architecture: cpu_arch.to_string(),
        cpu_bitness: "64".to_string(),
        platform_version,
        ua_model,
        ua_wow64: false,

        device_class,
        tls_impersonate,
        connection_effective_type: conn.effective_type.to_string(),
        connection_rtt: conn.rtt,
        connection_downlink: conn.downlink,

        pdf_viewer_enabled,
        plugins_count,
        mime_types_count,

        canvas_seed,
        audio_seed,
        audio_sample_rate,

        has_platform_authenticator,
        conditional_mediation: true,
        allow_http3: false,

        prefers_color_scheme,
        pointer_type,
        hover_capability,
        color_gamut,

        inner_width,
        inner_height,
        outer_width,
        outer_height,

        proxy: None,
        media_devices,
        enforce_csp: true,
    };

    // Enforce both StealthProfile::validate() and our stricter cross-layer checks.
    profile
        .validate()
        .map_err(GeneratorError::ProfileValidation)?;
    validate_cross_layer(&profile).map_err(GeneratorError::ConsistencyViolation)?;

    let metadata = FingerprintMetadata {
        network_source: network_source.to_string(),
        sampled_nodes: sampled.clone(),
        device_category: device_category.to_string(),
        browser_family: browser_family.to_string(),
        os_family: os_family.to_string(),
        gpu_family: gpu_spec.family.to_string(),
    };

    Ok((profile, metadata))
}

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
            if profile.tls_impersonate != "chrome_147_android" {
                errors.push(format!(
                    "MobileAndroid requires tls_impersonate='chrome_147_android' (got '{}')",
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
            if !profile.tls_impersonate.starts_with("chrome_") {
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

type IdentityTuple = (
    DeviceClass,
    String, // tls_impersonate
    String, // browser_name
    String, // browser_version
    String, // os_name
    String, // os_version
    String, // platform
    String, // platform_version
    String, // vendor
    String, // product_sub
    String, // ua_model
    String, // user_agent
);

fn build_identity(
    os_family: &str,
    os_version_token: &str,
    browser_family: &str,
    screen: &ScreenSpec,
) -> IdentityTuple {
    match (os_family, browser_family) {
        ("windows", "firefox") => {
            let platform_version = if os_version_token == "10" {
                "10.0.0"
            } else {
                "15.0.0"
            };
            (
                DeviceClass::Desktop,
                "firefox_135".into(),
                "Firefox".into(),
                FIREFOX_VERSION.into(),
                "Windows".into(),
                "10.0".into(),
                "Win32".into(),
                platform_version.into(),
                String::new(),
                "20100101".into(),
                String::new(),
                format!(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:{FIREFOX_VERSION}) Gecko/20100101 Firefox/{FIREFOX_VERSION}"
                ),
            )
        }
        ("windows", _) => {
            let platform_version = if os_version_token == "10" {
                "10.0.0"
            } else {
                "15.0.0"
            };
            (
                DeviceClass::Desktop,
                "chrome_147".into(),
                "Chrome".into(),
                CHROME_FULL_VERSION_WIN_MAC_ANDROID.into(),
                "Windows".into(),
                "10.0".into(),
                "Win32".into(),
                platform_version.into(),
                "Google Inc.".into(),
                "20030107".into(),
                String::new(),
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36".into(),
            )
        }
        ("macos", "firefox") => {
            let platform_version = zero_pad_triple(os_version_token);
            (
                DeviceClass::Desktop,
                "firefox_135".into(),
                "Firefox".into(),
                FIREFOX_VERSION.into(),
                "macOS".into(),
                os_version_token.into(),
                "MacIntel".into(),
                platform_version,
                String::new(),
                "20100101".into(),
                String::new(),
                format!(
                    "Mozilla/5.0 (Macintosh; Intel Mac OS X {os_version_token}; rv:{FIREFOX_VERSION}) Gecko/20100101 Firefox/{FIREFOX_VERSION}"
                ),
            )
        }
        ("macos", _) => {
            let platform_version = zero_pad_triple(os_version_token);
            (
                DeviceClass::Desktop,
                "chrome_147".into(),
                "Chrome".into(),
                CHROME_FULL_VERSION_WIN_MAC_ANDROID.into(),
                "macOS".into(),
                os_version_token.into(),
                "MacIntel".into(),
                platform_version,
                "Google Inc.".into(),
                "20030107".into(),
                String::new(),
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36".into(),
            )
        }
        ("linux", "firefox") => (
            DeviceClass::Desktop,
            "firefox_135".into(),
            "Firefox".into(),
            FIREFOX_VERSION.into(),
            "Linux".into(),
            os_version_token.into(),
            "Linux x86_64".into(),
            String::new(),
            String::new(),
            "20100101".into(),
            String::new(),
            format!(
                "Mozilla/5.0 (X11; Linux x86_64; rv:{FIREFOX_VERSION}) Gecko/20100101 Firefox/{FIREFOX_VERSION}"
            ),
        ),
        ("linux", _) => (
            DeviceClass::Desktop,
            "chrome_147".into(),
            "Chrome".into(),
            CHROME_FULL_VERSION_LINUX.into(),
            "Linux".into(),
            os_version_token.into(),
            "Linux x86_64".into(),
            String::new(),
            "Google Inc.".into(),
            "20030107".into(),
            String::new(),
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36".into(),
        ),
        ("android", _) => {
            let model = screen.mobile_model.unwrap_or("Pixel 9 Pro");
            let build = screen.android_build.unwrap_or("AP4A.250105.002");
            let platform_version = zero_pad_triple(os_version_token);
            (
                DeviceClass::MobileAndroid,
                "chrome_147_android".into(),
                "Chrome".into(),
                CHROME_FULL_VERSION_WIN_MAC_ANDROID.into(),
                "Android".into(),
                os_version_token.into(),
                "Linux armv81".into(),
                platform_version,
                "Google Inc.".into(),
                "20030107".into(),
                model.into(),
                format!(
                    "Mozilla/5.0 (Linux; Android {os_version_token}; {model} Build/{build}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Mobile Safari/537.36"
                ),
            )
        }
        ("ios", _) => {
            let ua_os_ver = os_version_token.replace('.', "_");
            (
                DeviceClass::MobileIOS,
                "safari_18_ios".into(),
                "Safari".into(),
                os_version_token.into(),
                "iOS".into(),
                os_version_token.into(),
                "iPhone".into(),
                os_version_token.into(),
                "Apple Computer, Inc.".into(),
                "20030107".into(),
                "iPhone".into(),
                format!(
                    "Mozilla/5.0 (iPhone; CPU iPhone OS {ua_os_ver} like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{os_version_token} Mobile/15E148 Safari/604.1"
                ),
            )
        }
        _ => build_identity("windows", "11", "chrome", screen),
    }
}

fn zero_pad_triple(ver: &str) -> String {
    let parts: Vec<&str> = ver.split('.').collect();
    match parts.len() {
        1 => format!("{}.0.0", parts[0]),
        2 => format!("{}.{}.0", parts[0], parts[1]),
        _ => ver.to_string(),
    }
}

fn resolve_os_version(os_family: &str, raw: Option<&str>) -> String {
    match os_family {
        "windows" => match raw {
            Some("10" | "10.0") => "10".into(),
            _ => "11".into(),
        },
        "macos" => match raw {
            Some(v) if v.starts_with("14.") || v.starts_with("15.") => v.to_string(),
            _ => "15.2".into(),
        },
        "linux" => match raw {
            Some(v)
                if !v.trim().is_empty() && v.chars().next().is_some_and(|c| c.is_ascii_digit()) =>
            {
                v.to_string()
            }
            _ => "6.8".into(),
        },
        "android" => match raw {
            Some(v @ ("13" | "14" | "15")) => v.to_string(),
            _ => "15".into(),
        },
        "ios" => match raw {
            Some("18.0") => "18.0".into(),
            _ => "18.0.1".into(),
        },
        _ => "11".into(),
    }
}

fn resolve_gpu(sampled: &BTreeMap<String, String>, os_family: &str, cpu_arch: &str) -> GpuSpec {
    if let Some(raw_gpu) = first_non_empty(sampled, &["gpu", "videoCard", "webgl"]) {
        // 1. Direct bundled catalog ID.
        if let Some(spec) = dataset::gpu_spec(raw_gpu) {
            if spec.os_family == os_family && spec.cpu_arch == cpu_arch {
                return spec;
            }
        }
        // 2. Apify `*STRINGIFIED*{"vendor":"...","renderer":"..."}` videoCard node.
        if let Some(val) = parse_apify_json(raw_gpu) {
            if let (Some(vendor), Some(renderer)) = (
                val.get("vendor").and_then(Value::as_str),
                val.get("renderer").and_then(Value::as_str),
            ) {
                if let Some(matched) = match_external_gpu(vendor, renderer, os_family, cpu_arch) {
                    return matched;
                }
            }
        }
    }
    dataset::default_gpu_for(os_family, cpu_arch)
}

/// Safely map an external Apify/veilus `videoCard` string pair to a verified
/// OS-compatible [`GpuSpec`] so external networks can never inject cross-OS GPU
/// contradictions (like NVIDIA D3D11 on macOS or Apple Metal on Windows).
fn match_external_gpu(
    vendor: &str,
    renderer: &str,
    os_family: &str,
    cpu_arch: &str,
) -> Option<GpuSpec> {
    let r_lower = renderer.to_ascii_lowercase();
    let v_lower = vendor.to_ascii_lowercase();
    match os_family {
        "windows" => {
            if r_lower.contains("nvidia") || v_lower.contains("nvidia") {
                if r_lower.contains("4070") {
                    dataset::gpu_spec("win_nvidia_rtx_4070")
                } else if r_lower.contains("3080") {
                    dataset::gpu_spec("win_nvidia_rtx_3080")
                } else if r_lower.contains("1660") {
                    dataset::gpu_spec("win_nvidia_gtx_1660s")
                } else {
                    dataset::gpu_spec("win_nvidia_rtx_3060")
                }
            } else if r_lower.contains("amd")
                || r_lower.contains("radeon")
                || v_lower.contains("amd")
            {
                dataset::gpu_spec("win_amd_rx_6700_xt")
            } else if r_lower.contains("intel") || v_lower.contains("intel") {
                dataset::gpu_spec("win_intel_iris_xe")
            } else {
                None
            }
        }
        "macos" if cpu_arch == "arm" => {
            if r_lower.contains("m3 max") {
                dataset::gpu_spec("mac_apple_m3_max")
            } else if r_lower.contains("m3 pro") {
                dataset::gpu_spec("mac_apple_m3_pro")
            } else if r_lower.contains("m2 pro") {
                dataset::gpu_spec("mac_apple_m2_pro")
            } else if r_lower.contains("m2") {
                dataset::gpu_spec("mac_apple_m2")
            } else if r_lower.contains("m1") {
                dataset::gpu_spec("mac_apple_m1")
            } else {
                dataset::gpu_spec("mac_apple_m3")
            }
        }
        "macos" => {
            if r_lower.contains("intel") || v_lower.contains("intel") {
                dataset::gpu_spec("mac_intel_iris_plus_655")
            } else {
                dataset::gpu_spec("mac_amd_radeon_pro_5500m")
            }
        }
        "linux" => {
            if r_lower.contains("nvidia") || v_lower.contains("nvidia") {
                dataset::gpu_spec("linux_nvidia_rtx_3060")
            } else if r_lower.contains("amd") || r_lower.contains("radeon") {
                dataset::gpu_spec("linux_amd_radeon_rx_6600")
            } else {
                dataset::gpu_spec("linux_intel_uhd_630")
            }
        }
        "android" => {
            if r_lower.contains("adreno") || v_lower.contains("qualcomm") {
                dataset::gpu_spec("android_adreno_750")
            } else {
                dataset::gpu_spec("android_mali_g715_mp7")
            }
        }
        "ios" => dataset::gpu_spec("ios_apple_gpu"),
        _ => None,
    }
}

fn resolve_screen(sampled: &BTreeMap<String, String>, os_family: &str) -> ScreenSpec {
    if let Some(raw_screen) = first_non_empty(sampled, &["screen", "screenResolution"]) {
        // 1. Direct catalog ID (must belong to the resolved OS family).
        if let Some(spec) = dataset::screen_spec(raw_screen) {
            let os_prefix = match os_family {
                "windows" => "win_",
                "macos" => "mac_",
                "linux" => "linux_",
                "android" => "android_",
                "ios" => "ios_",
                _ => "win_",
            };
            if spec.id.starts_with(os_prefix) {
                return spec;
            }
        }
        // 2. Apify `*STRINGIFIED*{"width":...,"height":...}` or plain `"WxH"` string.
        if let Some((w, h, dpr)) = parse_external_screen_dims(raw_screen) {
            return normalize_external_screen(w, h, dpr, os_family);
        }
    }
    dataset::default_screen_for_os(os_family)
}

fn parse_external_screen_dims(raw: &str) -> Option<(u32, u32, Option<f64>)> {
    if let Some(val) = parse_apify_json(raw) {
        let w = val.get("width").and_then(Value::as_u64)? as u32;
        let h = val.get("height").and_then(Value::as_u64)? as u32;
        let dpr = val
            .get("devicePixelRatio")
            .or_else(|| val.get("dpr"))
            .and_then(Value::as_f64);
        if w > 0 && h > 0 {
            return Some((w, h, dpr));
        }
    }
    // Plain `"1920x1080"` or `"1920x1080@1.25"` form.
    let (dims, dpr_str) = match raw.split_once('@') {
        Some((a, b)) => (a, Some(b)),
        None => (raw, None),
    };
    let (w_str, h_str) = dims.split_once('x').or_else(|| dims.split_once('X'))?;
    let w: u32 = w_str.trim().parse().ok()?;
    let h: u32 = h_str.trim().parse().ok()?;
    let dpr = dpr_str.and_then(|s| s.trim().parse::<f64>().ok());
    if w > 0 && h > 0 {
        Some((w, h, dpr))
    } else {
        None
    }
}

fn normalize_external_screen(w: u32, h: u32, dpr: Option<f64>, os_family: &str) -> ScreenSpec {
    let fallback = dataset::default_screen_for_os(os_family);
    let is_mobile = matches!(os_family, "android" | "ios");
    if is_mobile && !(320..=500).contains(&w) {
        return fallback;
    }
    if !is_mobile && !(1024..=5120).contains(&w) {
        return fallback;
    }
    if !(480..=3200).contains(&h) {
        return fallback;
    }

    match os_family {
        "macos" => ScreenSpec {
            id: "external_macos",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h.saturating_sub(25),
            avail_top: 25,
            color_depth: 30,
            dpr: dpr.filter(|&d| (2.0..=3.0).contains(&d)).unwrap_or(2.0),
            mobile_model: None,
            android_build: None,
        },
        "windows" => ScreenSpec {
            id: "external_windows",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h.saturating_sub(40),
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (1.0..=2.5).contains(&d)).unwrap_or(1.0),
            mobile_model: None,
            android_build: None,
        },
        "linux" => ScreenSpec {
            id: "external_linux",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h.saturating_sub(27),
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (1.0..=2.5).contains(&d)).unwrap_or(1.0),
            mobile_model: None,
            android_build: None,
        },
        "android" => ScreenSpec {
            id: "external_android",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h,
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (2.0..=4.0).contains(&d)).unwrap_or(2.625),
            mobile_model: fallback.mobile_model,
            android_build: fallback.android_build,
        },
        "ios" => ScreenSpec {
            id: "external_ios",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h,
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (2.0..=3.0).contains(&d)).unwrap_or(3.0),
            mobile_model: Some("iPhone"),
            android_build: None,
        },
        _ => fallback,
    }
}

fn resolve_hardware(
    sampled: &BTreeMap<String, String>,
    nav_json: Option<&Value>,
    os_family: &str,
    cpu_arch: &str,
    gpu_id: &str,
) -> (u8, u8) {
    // 1. Native `"<cores>c_<ram>g"` token from bundled CPT.
    if let Some(hw) = first_non_empty(sampled, &["hardware"]) {
        if let Some((c, m)) = parse_hw_token(hw) {
            return clamp_hardware(c, m, os_family);
        }
    }
    // 2. Apify `navigator` JSON object.
    if let Some(nav) = nav_json {
        let cores = nav
            .get("hardwareConcurrency")
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok());
        let mem = nav
            .get("deviceMemory")
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok());
        if let (Some(c), Some(m)) = (cores, mem) {
            return clamp_hardware(c, m, os_family);
        }
    }
    // 3. Sensible defaults matched to OS/GPU.
    match (os_family, cpu_arch, gpu_id) {
        ("ios", _, _) => (2, 4),
        ("android", _, _) => (8, 8),
        ("macos", "arm", "mac_apple_m3_max") => (14, 36),
        ("macos", "arm", "mac_apple_m3_pro") => (12, 18),
        ("macos", "arm", "mac_apple_m2_pro") => (10, 16),
        ("macos", "arm", _) => (8, 16),
        _ => (8, 16),
    }
}

fn parse_hw_token(token: &str) -> Option<(u8, u8)> {
    let (c_part, m_part) = token.split_once('_')?;
    let cores: u8 = c_part.strip_suffix('c')?.parse().ok()?;
    let mem: u8 = m_part.strip_suffix('g')?.parse().ok()?;
    Some((cores, mem))
}

fn clamp_hardware(cores: u8, mem: u8, os_family: &str) -> (u8, u8) {
    match os_family {
        "ios" => (cores.clamp(2, 4), mem.clamp(4, 8)),
        "android" => (cores.clamp(4, 8), mem.clamp(4, 8)),
        _ => (cores.clamp(4, 32), mem.clamp(4, 64)),
    }
}

fn resolve_locale(
    sampled: &BTreeMap<String, String>,
    nav_json: Option<&Value>,
    locale_override: Option<&str>,
) -> LocaleSpec {
    if let Some(ov) = locale_override {
        if let Some(spec) = dataset::locale_spec(ov) {
            return spec;
        }
    }
    if let Some(raw) = first_non_empty(
        sampled,
        &["locale", "language", "Accept-Language", "accept-language"],
    ) {
        let primary = raw
            .split(',')
            .next()
            .unwrap_or(raw)
            .split(';')
            .next()
            .unwrap_or(raw);
        if let Some(spec) = dataset::locale_spec(primary) {
            return spec;
        }
    }
    if let Some(nav) = nav_json {
        if let Some(lang) = nav.get("language").and_then(Value::as_str) {
            if let Some(spec) = dataset::locale_spec(lang) {
                return spec;
            }
        }
    }
    dataset::locale_spec("en-US").expect("en-US must exist in locale catalog")
}

fn first_non_empty<'a>(sampled: &'a BTreeMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    for &key in keys {
        if let Some(v) = sampled.get(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn parse_apify_json(raw: &str) -> Option<Value> {
    let body = raw
        .strip_prefix(APIFY_STRINGIFIED_PREFIX)
        .unwrap_or(raw)
        .trim();
    if body.starts_with('{') {
        serde_json::from_str(body).ok()
    } else {
        None
    }
}

fn infer_os_from_ua(ua: &str) -> Option<&'static str> {
    if ua.contains("iPhone") || ua.contains("iPad") {
        Some("ios")
    } else if ua.contains("Android") {
        Some("android")
    } else if ua.contains("Windows NT") {
        Some("windows")
    } else if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        Some("macos")
    } else if ua.contains("Linux") {
        Some("linux")
    } else {
        None
    }
}

fn infer_browser_from_ua(ua: &str) -> Option<&'static str> {
    if ua.contains("Firefox/") {
        Some("firefox")
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") {
        Some("chrome")
    } else if ua.contains("Safari/") {
        Some("safari")
    } else {
        None
    }
}

fn next_nonzero_u64(rng: &mut ChaCha8Rng) -> u64 {
    loop {
        let v: u64 = rng.random();
        if v != 0 {
            return v;
        }
    }
}

fn deterministic_media_devices(rng: &mut ChaCha8Rng, is_mobile: bool) -> Vec<MediaDeviceInfo> {
    let mut hex32 = || -> String {
        let hi: u64 = rng.random();
        let lo: u64 = rng.random();
        format!("{hi:016x}{lo:016x}")
    };
    let group_audio = hex32();
    let group_video = hex32();
    let cam_label = if is_mobile {
        "Front Camera"
    } else {
        "Integrated Camera"
    };
    vec![
        MediaDeviceInfo {
            device_id: hex32(),
            kind: "audioinput".into(),
            label: "Default".into(),
            group_id: group_audio.clone(),
        },
        MediaDeviceInfo {
            device_id: hex32(),
            kind: "audiooutput".into(),
            label: "Default".into(),
            group_id: group_audio,
        },
        MediaDeviceInfo {
            device_id: hex32(),
            kind: "videoinput".into(),
            label: cam_label.into(),
            group_id: group_video,
        },
    ]
}
