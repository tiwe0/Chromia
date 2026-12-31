//! Desktop Chrome stealth presets (Chrome 160 primary + Chrome 148 backwards-compatible).

use crate::stealth::presets::default_media_devices;
use crate::stealth::profile::{DeviceClass, StealthProfile};
use crate::stealth::ua_ch::CHROME_DESKTOP_FULL_VERSION;

/// Legacy Chrome 148 full build version retained for backwards-compatible presets.
const CHROME_148_FULL_VERSION: &str = "148.0.7778.168";

/// Retarget a Chrome 160 desktop preset to the backwards-compatible Chrome 148
/// identity (`Chrome/148.0.0.0`, `148.0.7778.168`, `tls_impersonate = "chrome_147"`).
fn as_chrome_148_desktop(mut profile: StealthProfile) -> StealthProfile {
    profile.user_agent = profile
        .user_agent
        .replace("Chrome/160.0.0.0", "Chrome/148.0.0.0");
    profile.app_version = profile
        .app_version
        .replace("Chrome/160.0.0.0", "Chrome/148.0.0.0");
    profile.browser_version = CHROME_148_FULL_VERSION.into();
    profile.tls_impersonate = "chrome_147".into();
    profile
}

/// Chrome 160 on Windows 10.
pub fn chrome_160_windows() -> StealthProfile {
    StealthProfile {
        enforce_csp: true,
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),
        browser_name: "Chrome".into(),
        browser_version: CHROME_DESKTOP_FULL_VERSION.into(),
        os_name: "Windows".into(),
        os_version: "10.0".into(),
        platform: "Win32".into(),
        vendor: "Google Inc.".into(),
        vendor_sub: "".into(),
        product_sub: "20030107".into(),
        app_version: "5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),

        screen_width: 1920,
        screen_height: 1080,
        screen_avail_width: 1920,
        screen_avail_height: 1040,
        screen_avail_top: 0,
        screen_color_depth: 24,
        device_pixel_ratio: 1.0,
        cpu_cores: 8,
        device_memory: 8,
        max_touch_points: 0,

        webgl_vendor: "Google Inc. (NVIDIA)".into(),
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3080 Direct3D11 vs_5_0 ps_5_0, D3D11)".into(),

        language: "en-US".into(),
        languages: vec!["en-US".into(), "en".into()],
        timezone: "America/New_York".into(),

        cpu_architecture: "x86".into(),
        cpu_bitness: "64".into(),
        platform_version: "15.0.0".into(),
        ua_model: "".into(),
        ua_wow64: false,

        device_class: DeviceClass::Desktop,
        tls_impersonate: "chrome_160".into(),
        connection_effective_type: "4g".into(),
        connection_rtt: 50,
        connection_downlink: 10.0,

        pdf_viewer_enabled: true,
        plugins_count: 5,
        mime_types_count: 2,

        canvas_seed: 0x1234567890abcdef,
        audio_seed: 0xfedcba0987654321,
        audio_sample_rate: 44100,

        has_platform_authenticator: true,
        conditional_mediation: true,
        allow_http3: false,

        prefers_color_scheme: "light".into(),
        color_gamut: "srgb".into(),
        pointer_type: "fine".into(),
        hover_capability: "hover".into(),

        inner_width: 1920,
        inner_height: 969,
        outer_width: 1920,
        outer_height: 1080,

        proxy: None,
        media_devices: default_media_devices("win10"),
        gpu_profile: crate::stealth::gpu::nvidia_rtx_3060_windows(),
    }
}

/// Chrome 160 on macOS 15. Tracking the current stable version (`160.0.8195.45`
/// per `ua_ch::CHROME_DESKTOP_FULL_VERSION`) matters because an outdated Chrome
/// version is itself a reliable signal. The TLS impersonation label is
/// `chrome_160`.
///
/// **CRITICAL**: navigator.userAgent reports `Chrome/160.0.0.0` (FROZEN minor versions
/// per Chrome's User-Agent reduction since March 2023 / Chrome 110+). The full version
/// `160.0.8195.45` is ONLY exposed via sec-ch-ua-full-version-list. Sending the full
/// version in the UA string is a divergence from real Chrome behavior — confirmed by
/// comparing real-browser header captures against our pipeline.
pub fn chrome_160_macos() -> StealthProfile {
    StealthProfile {
        enforce_csp: true,
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),
        browser_name: "Chrome".into(),
        // browser_version stores the FULL version — used by sec-ch-ua-full-version-list
        // and by build_sec_ch_ua's major-version split. The UA string above uses
        // the reduced 160.0.0.0 form per Chrome's UA-reduction policy.
        browser_version: CHROME_DESKTOP_FULL_VERSION.into(),
        os_name: "macOS".into(),
        os_version: "15.2".into(),
        platform: "MacIntel".into(),
        vendor: "Google Inc.".into(),
        vendor_sub: "".into(),
        product_sub: "20030107".into(),
        app_version: "5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),

        // Phase 7 — match real Chrome on macOS arm64 (M3 MacBook Pro):
        // 1512x982 viewport, availHeight 949 (982 - 33 top), colorDepth 30,
        // 8 cpu cores. Verified against a real-browser secure-context probe capture.
        screen_width: 1512,
        screen_height: 982,
        screen_avail_width: 1512,
        screen_avail_height: 949,
        screen_avail_top: 33,
        screen_color_depth: 30,
        device_pixel_ratio: 2.0,
        cpu_cores: 8,
        device_memory: 8,
        max_touch_points: 0,

        webgl_vendor: "Google Inc. (Apple)".into(),
        webgl_renderer: "ANGLE (Apple, ANGLE Metal Renderer: Apple M3, Unspecified Version)".into(),

        language: "en-US".into(),
        languages: vec!["en-US".into(), "en".into()],
        timezone: "America/Los_Angeles".into(),

        cpu_architecture: "arm".into(),
        cpu_bitness: "64".into(),
        platform_version: "15.2.0".into(),
        ua_model: "".into(),
        ua_wow64: false,

        device_class: DeviceClass::Desktop,
        tls_impersonate: "chrome_160".into(),
        connection_effective_type: "4g".into(),
        connection_rtt: 50,
        connection_downlink: 10.0,

        pdf_viewer_enabled: true,
        plugins_count: 5,
        mime_types_count: 2,

        canvas_seed: 0xabcdef1234567890,
        audio_seed: 0x0987654321fedcba,
        // Apple Silicon M3 reports 48000 Hz native; this is the value
        // real Chrome on M3 returns from `new AudioContext().sampleRate`.
        // Held constant across page loads for cross-load consistency.
        audio_sample_rate: 48000,

        has_platform_authenticator: true,
        conditional_mediation: true,
        allow_http3: false,

        prefers_color_scheme: "light".into(),
        color_gamut: "p3".into(),
        pointer_type: "fine".into(),
        hover_capability: "hover".into(),

        // Phase 7 / macOS Chrome viewport geometry:
        // availHeight (949) < screen.height (982) for macOS menu bar;
        // outerHeight (949) <= availHeight (not fullscreen 982, avoiding
        // CreepJS hasVvpScreenRes); innerHeight = outerHeight - 111 (838).
        inner_width: 1512,
        inner_height: 838,
        outer_width: 1512,
        outer_height: 949,

        proxy: None,
        media_devices: default_media_devices("macos"),
        gpu_profile: crate::stealth::gpu::apple_m3_macos(),
    }
}

/// Chrome 160 on Linux.
pub fn chrome_160_linux() -> StealthProfile {
    StealthProfile {
        enforce_csp: true,
        user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),
        browser_name: "Chrome".into(),
        browser_version: CHROME_DESKTOP_FULL_VERSION.into(),
        os_name: "Linux".into(),
        os_version: "6.1".into(),
        platform: "Linux x86_64".into(),
        vendor: "Google Inc.".into(),
        vendor_sub: "".into(),
        product_sub: "20030107".into(),
        app_version: "5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),

        screen_width: 1920,
        screen_height: 1080,
        screen_avail_width: 1920,
        screen_avail_height: 1053,
        screen_avail_top: 0,
        screen_color_depth: 24,
        device_pixel_ratio: 1.0,
        cpu_cores: 8,
        device_memory: 8,
        max_touch_points: 0,

        webgl_vendor: "Google Inc. (Intel)".into(),
        webgl_renderer: "ANGLE (Intel, Mesa Intel(R) UHD Graphics 630 (CFL GT2), OpenGL 4.6)".into(),

        language: "en-US".into(),
        languages: vec!["en-US".into(), "en".into()],
        timezone: "America/Chicago".into(),

        cpu_architecture: "x86".into(),
        cpu_bitness: "64".into(),
        platform_version: "".into(),
        ua_model: "".into(),
        ua_wow64: false,

        device_class: DeviceClass::Desktop,
        tls_impersonate: "chrome_160".into(),
        connection_effective_type: "4g".into(),
        connection_rtt: 50,
        connection_downlink: 10.0,

        pdf_viewer_enabled: true,
        plugins_count: 5,
        mime_types_count: 2,

        canvas_seed: 0x1111222233334444,
        audio_seed: 0x5555666677778888,
        audio_sample_rate: 44100,

        // Linux desktop has no platform authenticator (no Touch ID / Windows Hello).
        has_platform_authenticator: false,
        conditional_mediation: true,
        allow_http3: false,

        prefers_color_scheme: "light".into(),
        color_gamut: "srgb".into(),
        pointer_type: "fine".into(),
        hover_capability: "hover".into(),

        // Linux desktop Chrome viewport geometry (27px top panel):
        // availHeight (1053) < screen.height (1080);
        // outerHeight (1053) <= availHeight (not fullscreen 1080);
        // innerHeight = outerHeight - 87 (966) for Chrome Linux tab/toolbar chrome.
        inner_width: 1920,
        inner_height: 966,
        outer_width: 1920,
        outer_height: 1053,

        proxy: None,
        media_devices: default_media_devices("linux"),
        gpu_profile: crate::stealth::gpu::intel_uhd_630_linux(),
    }
}

/// Chrome 160 on Windows — Russian locale (Moscow).
pub fn chrome_160_ru() -> StealthProfile {
    StealthProfile {
        enforce_csp: true,
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),
        browser_name: "Chrome".into(),
        browser_version: CHROME_DESKTOP_FULL_VERSION.into(),
        os_name: "Windows".into(),
        os_version: "10.0".into(),
        platform: "Win32".into(),
        vendor: "Google Inc.".into(),
        vendor_sub: "".into(),
        product_sub: "20030107".into(),
        app_version: "5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),
        screen_width: 1920, screen_height: 1080,
        screen_avail_width: 1920, screen_avail_height: 1040,
        screen_avail_top: 0,
        screen_color_depth: 24, device_pixel_ratio: 1.0,
        cpu_cores: 8, device_memory: 8, max_touch_points: 0,
        webgl_vendor: "Google Inc. (NVIDIA)".into(),
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce GTX 1660 SUPER Direct3D11 vs_5_0 ps_5_0, D3D11)".into(),
        language: "ru-RU".into(),
        languages: vec!["ru-RU".into(), "ru".into(), "en-US".into(), "en".into()],
        timezone: "Europe/Moscow".into(),
        cpu_architecture: "x86".into(),
        cpu_bitness: "64".into(),
        platform_version: "15.0.0".into(),
        ua_model: "".into(),
        ua_wow64: false,
        device_class: DeviceClass::Desktop,
        tls_impersonate: "chrome_160".into(),
        connection_effective_type: "4g".into(),
        connection_rtt: 100, connection_downlink: 8.0,
        pdf_viewer_enabled: true, plugins_count: 5, mime_types_count: 2,
        canvas_seed: 0xaaaa_bbbb_cccc_dddd, audio_seed: 0xdddd_cccc_bbbb_aaaa,
        audio_sample_rate: 44100,
        has_platform_authenticator: true, conditional_mediation: true, allow_http3: false,
        prefers_color_scheme: "light".into(),
        color_gamut: "srgb".into(),
        pointer_type: "fine".into(), hover_capability: "hover".into(),
        inner_width: 1920, inner_height: 969,
        outer_width: 1920, outer_height: 1080,
        proxy: None,
        media_devices: default_media_devices("ru"),
        gpu_profile: crate::stealth::gpu::nvidia_rtx_3060_windows(),
    }
}

/// Chrome 160 on Windows — Chinese locale (Shanghai).
pub fn chrome_160_cn() -> StealthProfile {
    StealthProfile {
        enforce_csp: true,
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),
        browser_name: "Chrome".into(),
        browser_version: CHROME_DESKTOP_FULL_VERSION.into(),
        os_name: "Windows".into(),
        os_version: "10.0".into(),
        platform: "Win32".into(),
        vendor: "Google Inc.".into(),
        vendor_sub: "".into(),
        product_sub: "20030107".into(),
        app_version: "5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36".into(),
        screen_width: 1920, screen_height: 1080,
        screen_avail_width: 1920, screen_avail_height: 1040,
        screen_avail_top: 0,
        screen_color_depth: 24, device_pixel_ratio: 1.25,
        cpu_cores: 12, device_memory: 16, max_touch_points: 0,
        webgl_vendor: "Google Inc. (NVIDIA)".into(),
        webgl_renderer: "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)".into(),
        language: "zh-CN".into(),
        languages: vec!["zh-CN".into(), "zh".into(), "en-US".into(), "en".into()],
        timezone: "Asia/Shanghai".into(),
        cpu_architecture: "x86".into(),
        cpu_bitness: "64".into(),
        platform_version: "15.0.0".into(),
        ua_model: "".into(),
        ua_wow64: false,
        device_class: DeviceClass::Desktop,
        tls_impersonate: "chrome_160".into(),
        connection_effective_type: "4g".into(),
        connection_rtt: 150, connection_downlink: 6.0,
        pdf_viewer_enabled: true, plugins_count: 5, mime_types_count: 2,
        canvas_seed: 0x1122_3344_5566_7788, audio_seed: 0x8877_6655_4433_2211,
        audio_sample_rate: 44100,
        has_platform_authenticator: true, conditional_mediation: true, allow_http3: false,
        prefers_color_scheme: "light".into(),
        color_gamut: "srgb".into(),
        pointer_type: "fine".into(), hover_capability: "hover".into(),
        inner_width: 1920, inner_height: 969,
        outer_width: 1920, outer_height: 1080,
        proxy: None,
        media_devices: default_media_devices("cn"),
        gpu_profile: crate::stealth::gpu::nvidia_rtx_3060_windows(),
    }
}

/// Chrome 160 on Windows — German locale (Berlin).
pub fn chrome_160_de() -> StealthProfile {
    let mut p = chrome_160_windows();
    p.language = "de-DE".into();
    p.languages = vec!["de-DE".into(), "de".into(), "en-US".into(), "en".into()];
    p.timezone = "Europe/Berlin".into();
    p.canvas_seed = 0xdede_dede_dede_dede;
    p.audio_seed = 0xeded_eded_eded_eded;
    p
}

/// Chrome 160 on Windows — Japanese locale (Tokyo).
pub fn chrome_160_jp() -> StealthProfile {
    let mut p = chrome_160_windows();
    p.language = "ja-JP".into();
    p.languages = vec!["ja".into(), "en-US".into(), "en".into()];
    p.timezone = "Asia/Tokyo".into();
    p.canvas_seed = 0x0a00_0000_0000_0001;
    p.audio_seed = 0x0a00_0000_0000_0002;
    p
}

// ===== Backwards-compatible Chrome 148 desktop presets =====

/// Chrome 148 on Windows 10 (backwards-compatible legacy preset).
pub fn chrome_148_windows() -> StealthProfile {
    as_chrome_148_desktop(chrome_160_windows())
}

/// Chrome 148 on macOS 15 (backwards-compatible legacy preset).
///
/// Real Chrome shipped 148 in early May 2026 (`148.0.7778.168`). Retained so
/// existing callers and fixtures pinned to Chrome 148 continue working without
/// breaking API changes.
pub fn chrome_148_macos() -> StealthProfile {
    as_chrome_148_desktop(chrome_160_macos())
}

/// Chrome 148 on Linux (backwards-compatible legacy preset).
pub fn chrome_148_linux() -> StealthProfile {
    as_chrome_148_desktop(chrome_160_linux())
}

/// Chrome 148 on Windows — Russian locale (Moscow; backwards-compatible legacy preset).
pub fn chrome_148_ru() -> StealthProfile {
    as_chrome_148_desktop(chrome_160_ru())
}

/// Chrome 148 on Windows — Chinese locale (Shanghai; backwards-compatible legacy preset).
pub fn chrome_148_cn() -> StealthProfile {
    as_chrome_148_desktop(chrome_160_cn())
}

/// Chrome 148 on Windows — German locale (Berlin; backwards-compatible legacy preset).
pub fn chrome_148_de() -> StealthProfile {
    as_chrome_148_desktop(chrome_160_de())
}

/// Chrome 148 on Windows — Japanese locale (Tokyo; backwards-compatible legacy preset).
pub fn chrome_148_jp() -> StealthProfile {
    as_chrome_148_desktop(chrome_160_jp())
}
