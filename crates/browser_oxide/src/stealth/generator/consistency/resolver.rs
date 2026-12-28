//! Cross-layer profile resolver assembling a coherent [`StealthProfile`] and
//! [`FingerprintMetadata`] from sampled Bayesian network nodes and a master seed.

use std::collections::BTreeMap;

use rand::RngExt;
use rand_chacha::rand_core::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde_json::Value;

use crate::stealth::generator::consistency::apify::{
    first_non_empty, infer_browser_from_ua, infer_os_from_ua, parse_apify_json, resolve_gpu,
    resolve_screen,
};
use crate::stealth::generator::consistency::{
    canonical_browser, canonical_device, canonical_os, validate_cross_layer,
};
use crate::stealth::generator::dataset::{self, LocaleSpec, ScreenSpec};
use crate::stealth::generator::{FingerprintMetadata, GeneratorError};
use crate::stealth::profile::{DeviceClass, MediaDeviceInfo, StealthProfile};
use crate::stealth::ua_ch::{
    CHROME_ANDROID_FULL_VERSION, CHROME_DESKTOP_FULL_VERSION, CHROME_MAJOR,
};

/// Domain-separation mixing constant used to derive `canvas_seed`, `audio_seed`,
/// and media device IDs independently from the Bayesian sampling RNG stream.
const SEED_DERIVATION_MIX: u64 = 0x9E37_79B9_7F4A_7C15;

const FIREFOX_VERSION: &str = "135.0";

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
                "chrome_160".into(),
                "Chrome".into(),
                CHROME_DESKTOP_FULL_VERSION.into(),
                "Windows".into(),
                "10.0".into(),
                "Win32".into(),
                platform_version.into(),
                "Google Inc.".into(),
                "20030107".into(),
                String::new(),
                format!(
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Safari/537.36"
                ),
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
                "chrome_160".into(),
                "Chrome".into(),
                CHROME_DESKTOP_FULL_VERSION.into(),
                "macOS".into(),
                os_version_token.into(),
                "MacIntel".into(),
                platform_version,
                "Google Inc.".into(),
                "20030107".into(),
                String::new(),
                format!(
                    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Safari/537.36"
                ),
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
            "chrome_160".into(),
            "Chrome".into(),
            CHROME_DESKTOP_FULL_VERSION.into(),
            "Linux".into(),
            os_version_token.into(),
            "Linux x86_64".into(),
            String::new(),
            "Google Inc.".into(),
            "20030107".into(),
            String::new(),
            format!(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Safari/537.36"
            ),
        ),
        ("android", _) => {
            let model = screen.mobile_model.unwrap_or("Pixel 9 Pro");
            let build = screen.android_build.unwrap_or("AP4A.250105.002");
            let platform_version = zero_pad_triple(os_version_token);
            (
                DeviceClass::MobileAndroid,
                "chrome_160_android".into(),
                "Chrome".into(),
                CHROME_ANDROID_FULL_VERSION.into(),
                "Android".into(),
                os_version_token.into(),
                "Linux armv81".into(),
                platform_version,
                "Google Inc.".into(),
                "20030107".into(),
                model.into(),
                format!(
                    "Mozilla/5.0 (Linux; Android {os_version_token}; {model} Build/{build}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{CHROME_MAJOR}.0.0.0 Mobile Safari/537.36"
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
