//! Mobile stealth presets (Pixel 9 Pro Chrome 160 / legacy 148 and iPhone 15 Pro Safari 18).

use crate::stealth::presets::default_media_devices;
use crate::stealth::profile::{DeviceClass, StealthProfile};
use crate::stealth::ua_ch::CHROME_ANDROID_FULL_VERSION;

/// Chrome 160 on Pixel 9 Pro (Android 15). Phase 2 mobile profile.
/// TLS deltas vs desktop:
///   - elliptic curves: X25519_KYBER768_DRAFT00 instead of MLKEM768
///     (Android Chrome lags desktop on PQ rollout; verify against fresh
///     M160 Pixel capture if a recent rollout is suspected)
/// Header / UA-CH deltas:
///   - UA: Pixel-flavored mobile string with "Mobile" token
///   - Sec-CH-UA-Mobile: ?1
///   - Sec-CH-UA-Platform: "Android"
///   - Sec-CH-UA-Model: "Pixel 9 Pro" (display name, not codename `tokay`)
///   - Sec-CH-UA-Form-Factors: "Mobile"
/// Hardware / JS-surface deltas (Pixel 9 Pro specs):
///   - 412×870 viewport, devicePixelRatio = 2.625 (fractional!)
///   - maxTouchPoints: 5
///   - platform: "Linux armv81"
///   - hardwareConcurrency: 8 (Tensor G4 reports 8 from 9 actual cores)
///   - deviceMemory: 8 (Chrome rounds to spec set {0.25, 0.5, 1, 2, 4, 8})
///   - WebGL renderer: "ANGLE (Google, Mali-G715 MP7, OpenGL ES 3.2)"
pub fn pixel_9_pro_chrome_160() -> StealthProfile {
    StealthProfile {
        enforce_csp: true,
        user_agent: "Mozilla/5.0 (Linux; Android 15; Pixel 9 Pro Build/AP4A.250105.002) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Mobile Safari/537.36".into(),
        browser_name: "Chrome".into(),
        browser_version: CHROME_ANDROID_FULL_VERSION.into(),
        os_name: "Android".into(),
        os_version: "15".into(),
        platform: "Linux armv81".into(),
        vendor: "Google Inc.".into(),
        vendor_sub: "".into(),
        product_sub: "20030107".into(),
        app_version: "5.0 (Linux; Android 15; Pixel 9 Pro Build/AP4A.250105.002) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/160.0.0.0 Mobile Safari/537.36".into(),

        // Pixel 9 Pro: 412 × 870 CSS px, fractional DPR 2.625
        screen_width: 412,
        screen_height: 870,
        screen_avail_width: 412,
        screen_avail_height: 870,
        screen_avail_top: 0,
        screen_color_depth: 24,
        device_pixel_ratio: 2.625,
        cpu_cores: 8,
        device_memory: 8,
        // Real Pixel reports 5 simultaneous touch points
        max_touch_points: 5,

        // ANGLE-wrapped renderer string (Pixel 9 Tensor G4 has Mali-G715 MP7)
        webgl_vendor: "Google Inc. (Google)".into(),
        webgl_renderer: "ANGLE (Google, Mali-G715 MP7, OpenGL ES 3.2)".into(),

        language: "en-US".into(),
        languages: vec!["en-US".into(), "en".into()],
        timezone: "America/Los_Angeles".into(),

        // Empty cpu_architecture on Android per UA reduction
        cpu_architecture: "".into(),
        cpu_bitness: "64".into(),
        platform_version: "15.0.0".into(),
        ua_model: "Pixel 9 Pro".into(),
        ua_wow64: false,

        device_class: DeviceClass::MobileAndroid,
        tls_impersonate: "chrome_160_android".into(),
        connection_effective_type: "4g".into(),
        connection_rtt: 50,
        connection_downlink: 10.0,

        // Android Chrome has an EMPTY plugin array — not the 5-plugin
        // desktop set. This is the single biggest mobile-vs-desktop tell
        // on Chromium that anti-bot stacks key off.
        pdf_viewer_enabled: false,
        plugins_count: 0,
        mime_types_count: 0,

        canvas_seed: 0xa5a5_d5d5_3c3c_e6e6,
        audio_seed: 0x9c9c_5e5e_4040_b1b1,
        audio_sample_rate: 44100,

        // No Touch ID / Windows Hello on stock Android; Passkeys via Play
        // Services exist but isUserVerifyingPlatformAuthenticatorAvailable
        // returns false on a fresh profile.
        has_platform_authenticator: false,
        conditional_mediation: true,
        allow_http3: false,

        prefers_color_scheme: "light".into(),
        color_gamut: "srgb".into(),
        // Touch pointer on phones, not fine mouse
        pointer_type: "coarse".into(),
        // Phones don't hover
        hover_capability: "none".into(),

        // Match screen dimensions for inner/outer (no browser chrome distinction)
        inner_width: 412,
        inner_height: 870,
        outer_width: 412,
        outer_height: 870,

        proxy: None,
        media_devices: default_media_devices("android"),
        gpu_profile: crate::stealth::gpu::apple_m3_macos(), // TODO: add android_mali_g715 GPU profile
    }
}

/// Chrome 148 on Pixel 9 Pro (Android 15; backwards-compatible legacy preset).
pub fn pixel_9_pro_chrome_148() -> StealthProfile {
    let mut profile = pixel_9_pro_chrome_160();
    profile.user_agent = profile
        .user_agent
        .replace("Chrome/160.0.0.0", "Chrome/148.0.0.0");
    profile.app_version = profile
        .app_version
        .replace("Chrome/160.0.0.0", "Chrome/148.0.0.0");
    profile.browser_version = "148.0.7778.168".into();
    profile.tls_impersonate = "chrome_147_android".into();
    profile
}

/// Mobile Safari 18 on iPhone 15 Pro (iOS 18.0). Phase 3 mobile profile.
/// Requires Phase 3 TLS work (separate cipher list / sigalgs / no ECH-ALPS
/// / zlib cert) — without it the profile produces a Chrome-flavored
/// ClientHello + Safari UA, which is the #1 instant flag on every
/// anti-bot stack. Use only after Phase 3 lands.
///
/// JS surface deltas (per the audit + Apple's "16 declined APIs" list):
///   - UA: `Mozilla/5.0 (iPhone; CPU iPhone OS 18_0_1 ...) Version/18.0.1 Mobile/15E148 Safari/604.1`
///   - `navigator.platform: "iPhone"`, `maxTouchPoints: 5`
///   - `navigator.deviceMemory: undefined` (WebKit doesn't expose it)
///   - `navigator.hardwareConcurrency: 2` (Safari intentionally caps)
///   - `navigator.userAgentData: undefined` (Safari has no UA-CH at all)
///   - `navigator.connection: undefined` (no NetworkInformation)
///   - No Bluetooth/USB/Serial/HID/Sensor/Battery/MIDI/IdleDetector/WebGPU
///   - No `PaymentRequest.prototype.hasEnrolledInstrument` (Chrome/Edge-only)
///   - WebGL renderer: literal `"Apple GPU"` constant (Apple strips model info)
///   - `window.orientation`: 0 (legacy iOS-only — desktop browsers do NOT have it)
///   - `DeviceMotionEvent.requestPermission`: present static (iOS 13+)
///   - `'ontouchstart' in window`: true
///   - AudioContext sampleRate: 48000
///   - Screen: 393×852 @ DPR 3 (iPhone 15 Pro)
pub fn iphone_15_pro_safari_18() -> StealthProfile {
    StealthProfile {
        enforce_csp: true,
        user_agent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0.1 Mobile/15E148 Safari/604.1".into(),
        browser_name: "Safari".into(),
        browser_version: "18.0.1".into(),
        os_name: "iOS".into(),
        os_version: "18.0.1".into(),
        platform: "iPhone".into(),
        vendor: "Apple Computer, Inc.".into(),
        vendor_sub: "".into(),
        product_sub: "20030107".into(),
        app_version: "5.0 (iPhone; CPU iPhone OS 18_0_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0.1 Mobile/15E148 Safari/604.1".into(),

        // iPhone 15 Pro: 393 × 852 CSS px @ DPR 3 (integer)
        screen_width: 393,
        screen_height: 852,
        screen_avail_width: 393,
        screen_avail_height: 852,
        screen_avail_top: 0,
        screen_color_depth: 24,
        device_pixel_ratio: 3.0,
        // Safari intentionally caps reported cores to limit fingerprint entropy
        cpu_cores: 2,
        // iOS Safari does NOT expose deviceMemory at all — set to 0 here as
        // a sentinel; the JS bootstrap will return undefined for iOS profiles
        // regardless of this value.
        device_memory: 0,
        max_touch_points: 5,

        // Apple intentionally returns the literal string "Apple GPU" (no model)
        webgl_vendor: "Apple Inc.".into(),
        webgl_renderer: "Apple GPU".into(),

        language: "en-US".into(),
        languages: vec!["en-US".into(), "en".into()],
        timezone: "America/Los_Angeles".into(),

        // Safari does not send Sec-CH-UA-* at all; these fields are unused
        // for iOS profiles but kept non-empty for serde compatibility.
        cpu_architecture: "arm".into(),
        cpu_bitness: "64".into(),
        platform_version: "18.0.1".into(),
        ua_model: "iPhone".into(),
        ua_wow64: false,

        device_class: DeviceClass::MobileIOS,
        tls_impersonate: "safari_18_ios".into(), // Phase 3 will wire this up
        connection_effective_type: "4g".into(),
        connection_rtt: 50,
        connection_downlink: 10.0,

        // Mobile Safari has empty plugin array
        pdf_viewer_enabled: false,
        plugins_count: 0,
        mime_types_count: 0,

        canvas_seed: 0xa1b2_c3d4_e5f6_0708,
        audio_seed: 0x0807_0605_0403_0201,
        audio_sample_rate: 44100,

        // Touch ID / Face ID exists but isUserVerifyingPlatformAuthenticatorAvailable
        // returns false on a fresh iOS Safari profile (per Apple privacy default)
        has_platform_authenticator: false,
        conditional_mediation: true,
        allow_http3: false,

        prefers_color_scheme: "light".into(),
        color_gamut: "p3".into(),
        pointer_type: "coarse".into(),
        hover_capability: "none".into(),

        inner_width: 393,
        inner_height: 852,
        outer_width: 393,
        outer_height: 852,

        proxy: None,
        media_devices: default_media_devices("ios"),
        gpu_profile: crate::stealth::gpu::apple_m3_macos(), // TODO: ios_apple_a17_pro GPU profile
    }
}
