//! Built-in stealth fingerprint presets organized by browser family.
//!
//! Primary desktop and Android Chrome presets target Chrome 160 (via
//! [`crate::stealth::ua_ch`]); legacy Chrome 148 presets remain available for
//! backwards compatibility alongside Firefox 135 and iOS Safari 18 presets.

mod chrome;
mod firefox;
mod mobile;
mod samplers;

pub use chrome::*;
pub use firefox::*;
pub use mobile::*;
pub use samplers::*;

use crate::stealth::profile::{MediaDeviceInfo, StealthProfile};

pub(super) fn default_media_devices(seed: &str) -> Vec<MediaDeviceInfo> {
    // Deterministic device IDs based on a seed string
    let hash = |s: &str| -> String {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        s.hash(&mut h);
        format!(
            "{:016x}{:016x}",
            h.finish(),
            h.finish().wrapping_mul(0x9e3779b97f4a7c15)
        )
    };
    vec![
        MediaDeviceInfo {
            device_id: hash(&format!("{}-audio-in", seed)),
            kind: "audioinput".into(),
            label: "Default".into(),
            group_id: hash(&format!("{}-group-a", seed)),
        },
        MediaDeviceInfo {
            device_id: hash(&format!("{}-audio-out", seed)),
            kind: "audiooutput".into(),
            label: "Default".into(),
            group_id: hash(&format!("{}-group-a", seed)),
        },
        MediaDeviceInfo {
            device_id: hash(&format!("{}-video-in", seed)),
            kind: "videoinput".into(),
            label: "Integrated Camera".into(),
            group_id: hash(&format!("{}-group-v", seed)),
        },
    ]
}

/// Create a profile with custom locale/timezone from a base profile.
pub fn with_locale(
    mut base: StealthProfile,
    language: &str,
    languages: &[&str],
    timezone: &str,
) -> StealthProfile {
    base.language = language.into();
    base.languages = languages.iter().map(|s| s.to_string()).collect();
    base.timezone = timezone.into();
    base
}

/// Random desktop profile (picks randomly from Chrome 160 desktop presets).
pub fn random_desktop() -> StealthProfile {
    use rand::RngExt;
    let mut rng = rand::rng();
    let mut profile = match rng.random_range(0..3) {
        0 => chrome_160_windows(),
        1 => chrome_160_macos(),
        _ => chrome_160_linux(),
    };
    // Randomize seeds
    profile.canvas_seed = rng.random();
    profile.audio_seed = rng.random();
    profile
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stealth::ua_ch::{CHROME_ANDROID_FULL_VERSION, CHROME_DESKTOP_FULL_VERSION};

    #[test]
    fn chrome_160_desktop_and_android_presets_validate() {
        for (name, profile) in [
            ("chrome_160_windows", chrome_160_windows()),
            ("chrome_160_macos", chrome_160_macos()),
            ("chrome_160_linux", chrome_160_linux()),
            ("chrome_160_ru", chrome_160_ru()),
            ("chrome_160_cn", chrome_160_cn()),
            ("chrome_160_de", chrome_160_de()),
            ("chrome_160_jp", chrome_160_jp()),
        ] {
            assert!(
                profile.validate().is_ok(),
                "{name} failed validate: {:?}",
                profile.validate()
            );
            assert!(
                profile.user_agent.contains("Chrome/160.0.0.0"),
                "{name} UA missing Chrome/160.0.0.0"
            );
            assert!(
                profile.app_version.contains("Chrome/160.0.0.0"),
                "{name} app_version missing Chrome/160.0.0.0"
            );
            assert_eq!(profile.browser_version, CHROME_DESKTOP_FULL_VERSION);
            assert_eq!(profile.tls_impersonate, "chrome_160");
        }

        // macOS & Linux Chrome viewport coherence: availHeight < screen.height,
        // outerHeight <= availHeight, innerHeight < outerHeight, innerWidth <= outerWidth.
        for desktop in [
            chrome_160_macos(),
            chrome_148_macos(),
            firefox_135_macos(),
            chrome_160_linux(),
            chrome_148_linux(),
        ] {
            assert!(desktop.screen_avail_height < desktop.screen_height);
            assert!(desktop.outer_height <= desktop.screen_avail_height);
            assert!(desktop.inner_height < desktop.outer_height);
            assert!(desktop.inner_width <= desktop.outer_width);
            assert!(desktop.outer_width <= desktop.screen_avail_width);
        }

        let pixel = pixel_9_pro_chrome_160();
        assert!(pixel.validate().is_ok(), "{:?}", pixel.validate());
        assert!(pixel.user_agent.contains("Chrome/160.0.0.0"));
        assert!(pixel.app_version.contains("Chrome/160.0.0.0"));
        assert_eq!(pixel.browser_version, CHROME_ANDROID_FULL_VERSION);
        assert_eq!(pixel.tls_impersonate, "chrome_160_android");
    }

    #[test]
    fn chrome_148_windows_validates() {
        let profile = chrome_148_windows();
        assert!(profile.validate().is_ok(), "{:?}", profile.validate());
    }

    #[test]
    fn http3_disabled_by_default_on_all_presets() {
        // vanilla quinn-proto emits randomized transport_parameters
        // per handshake; advertising h3 is worse than not speaking it. All
        // shipped presets must default allow_http3 to false until we
        // vendor-fork quinn with a Chrome-fixed-order patch.
        for profile in [
            chrome_160_windows(),
            chrome_160_macos(),
            chrome_160_linux(),
            chrome_160_ru(),
            chrome_160_cn(),
            chrome_160_de(),
            chrome_160_jp(),
            pixel_9_pro_chrome_160(),
            chrome_148_windows(),
            chrome_148_macos(),
            chrome_148_linux(),
            chrome_148_ru(),
            chrome_148_cn(),
            chrome_148_de(),
            chrome_148_jp(),
            pixel_9_pro_chrome_148(),
            firefox_135_macos(),
            firefox_135_windows(),
            firefox_135_linux(),
            iphone_15_pro_safari_18(),
        ] {
            assert!(
                !profile.allow_http3,
                "Profile {} sets allow_http3=true, which is not supported",
                profile.user_agent
            );
        }
    }

    #[test]
    fn chrome_148_macos_validates() {
        let profile = chrome_148_macos();
        assert!(profile.validate().is_ok(), "{:?}", profile.validate());
    }

    #[test]
    fn chrome_148_linux_validates() {
        let profile = chrome_148_linux();
        assert!(profile.validate().is_ok(), "{:?}", profile.validate());
        assert!(profile.screen_avail_height < profile.screen_height);
        assert!(profile.outer_height <= profile.screen_avail_height);
        assert!(profile.inner_height < profile.outer_height);
        assert!(profile.inner_width <= profile.outer_width);
        assert!(profile.outer_width <= profile.screen_avail_width);
    }

    #[test]
    fn firefox_135_macos_validates() {
        let profile = firefox_135_macos();
        assert!(profile.validate().is_ok(), "{:?}", profile.validate());
        assert_eq!(profile.browser_name, "Firefox");
        assert_eq!(profile.vendor, "");
        assert_eq!(profile.product_sub, "20100101");
        assert!(profile.user_agent.contains("rv:135.0"));
        assert!(profile.user_agent.contains("Firefox/135.0"));
        assert!(!profile.user_agent.contains("Chrome"));
        assert_eq!(profile.tls_impersonate, "firefox_135");
    }

    #[test]
    fn firefox_135_windows_validates() {
        let profile = firefox_135_windows();
        assert!(profile.validate().is_ok(), "{:?}", profile.validate());
        assert!(profile.user_agent.contains("Windows NT 10.0"));
        assert!(profile.user_agent.contains("Firefox/135.0"));
    }

    #[test]
    fn firefox_135_linux_validates() {
        let profile = firefox_135_linux();
        assert!(profile.validate().is_ok(), "{:?}", profile.validate());
        assert!(profile.user_agent.contains("X11; Linux x86_64"));
        assert!(profile.user_agent.contains("Firefox/135.0"));
    }

    #[test]
    fn firefox_webgl_is_masked() {
        // Firefox 113+ masks WebGL by default — both vendor and renderer
        // report "Mozilla". This is a deliberate fingerprint reduction.
        for profile in [
            firefox_135_macos(),
            firefox_135_windows(),
            firefox_135_linux(),
        ] {
            assert_eq!(profile.webgl_vendor, "Mozilla");
            assert_eq!(profile.webgl_renderer, "Mozilla");
        }
    }

    #[test]
    fn random_desktop_validates() {
        for _ in 0..10 {
            let profile = random_desktop();
            assert!(profile.validate().is_ok());
            assert!(profile.user_agent.contains("Chrome/160.0.0.0"));
            assert_eq!(profile.browser_version, CHROME_DESKTOP_FULL_VERSION);
            assert_eq!(profile.tls_impersonate, "chrome_160");
        }

        // macOS & Linux Chrome viewport coherence: availHeight < screen.height,
        // outerHeight <= availHeight, innerHeight < outerHeight, innerWidth <= outerWidth.
        for desktop in [
            chrome_160_macos(),
            chrome_148_macos(),
            firefox_135_macos(),
            chrome_160_linux(),
            chrome_148_linux(),
        ] {
            assert!(desktop.screen_avail_height < desktop.screen_height);
            assert!(desktop.outer_height <= desktop.screen_avail_height);
            assert!(desktop.inner_height < desktop.outer_height);
            assert!(desktop.inner_width <= desktop.outer_width);
            assert!(desktop.outer_width <= desktop.screen_avail_width);
        }
    }

    #[test]
    fn invalid_profile_detected() {
        let mut profile = chrome_160_windows();
        profile.platform = "MacIntel".into(); // Mismatch: Windows + MacIntel
        assert!(profile.validate().is_err());
    }

    #[test]
    fn invalid_gpu_os_mismatch() {
        let mut profile = chrome_160_windows();
        profile.webgl_renderer =
            "ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)".into();
        profile.webgl_vendor = "Google Inc. (Apple)".into();
        assert!(profile.validate().is_err());
    }

    #[test]
    fn webdriver_not_in_profile() {
        // StealthProfile has no webdriver field — it's undefined by design
        let profile = chrome_160_windows();
        // Just verify the profile doesn't accidentally contain "webdriver"
        assert!(!profile.user_agent.contains("webdriver"));
    }

    #[test]
    fn ua_contains_version() {
        let profile = chrome_160_windows();
        // Chrome UA-reduction freezes minor versions to 0; only major is in the UA string.
        // Full version lives in browser_version for sec-ch-ua-full-version-list.
        assert!(profile.user_agent.contains("160.0.0.0"));
        assert_eq!(profile.browser_version, CHROME_DESKTOP_FULL_VERSION);

        let legacy = chrome_148_windows();
        assert!(legacy.user_agent.contains("148.0.0.0"));
        assert_eq!(legacy.browser_version, "148.0.7778.168");
        assert_eq!(legacy.tls_impersonate, "chrome_147");
    }

    #[test]
    fn serialization_roundtrip() {
        let profile = chrome_160_windows();
        let json = serde_json::to_string(&profile).unwrap();
        let deserialized: StealthProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(profile.user_agent, deserialized.user_agent);
        assert_eq!(profile.screen_width, deserialized.screen_width);
    }

    #[test]
    fn macos_sampler_produces_valid_profiles() {
        // 200 samples — every one must pass validate() and stay within the
        // declared Apple-Silicon M3-family pools.
        for _ in 0..200 {
            let p = chrome_160_macos_sampled();
            p.validate()
                .unwrap_or_else(|e| panic!("invalid sampled profile: {e:?}"));

            assert!(p.user_agent.contains("Chrome/160.0.0.0"));
            assert_eq!(p.browser_version, CHROME_DESKTOP_FULL_VERSION);
            assert_eq!(p.tls_impersonate, "chrome_160");
            assert!(
                matches!(p.screen_width, 1512 | 1728 | 1800 | 2056),
                "screen_width {} not in M3-family pool",
                p.screen_width
            );
            assert!(
                matches!(p.cpu_cores, 8 | 11 | 12 | 14 | 16),
                "cpu_cores {} not in M3-family pool",
                p.cpu_cores
            );
            assert!(
                matches!(p.device_memory, 8 | 16 | 18 | 24 | 36 | 48),
                "device_memory {} not in M3-family pool",
                p.device_memory
            );
            // Apple Silicon Retina invariants
            assert_eq!(p.device_pixel_ratio, 2.0);
            assert_eq!(p.audio_sample_rate, 48000);
            assert_eq!(p.cpu_architecture, "arm");
            assert_eq!(p.platform, "MacIntel");
            // Viewport & arithmetic consistency on macOS:
            // inner_height < outer_height <= screen_avail_height < screen_height.
            assert!(p.screen_avail_height < p.screen_height);
            assert!(p.outer_height <= p.screen_avail_height);
            assert_eq!(p.inner_height + 111, p.outer_height);
            assert!(p.inner_height < p.outer_height);
            assert!(p.inner_width <= p.outer_width);
        }

        // Legacy Chrome 148 sampler stays backwards-compatible and valid.
        for _ in 0..20 {
            let p = chrome_148_macos_sampled();
            p.validate()
                .unwrap_or_else(|e| panic!("invalid legacy sampled profile: {e:?}"));
            assert!(p.user_agent.contains("Chrome/148.0.0.0"));
            assert_eq!(p.browser_version, "148.0.7778.168");
            assert_eq!(p.tls_impersonate, "chrome_147");
        }
    }

    #[test]
    fn macos_sampler_produces_diverse_fingerprints() {
        // 30 samples should hit >=3 chip variants x multiple configs.
        // Statistically: P(missing one chip in 30 trials) = (2/3)^30 ~= 5e-6.
        use std::collections::HashSet;
        let mut chips = HashSet::new();
        let mut tuples = HashSet::new();
        let mut seeds = HashSet::new();
        for _ in 0..30 {
            let p = chrome_160_macos_sampled();
            chips.insert(p.cpu_cores);
            tuples.insert((p.screen_width, p.cpu_cores, p.device_memory));
            seeds.insert(p.canvas_seed);
            seeds.insert(p.audio_seed);
        }
        assert!(
            chips.len() >= 3,
            "expected >=3 distinct cpu_cores values in 30 samples (M3/Pro/Max), got {chips:?}"
        );
        assert!(
            tuples.len() >= 6,
            "expected >=6 distinct (screen, cores, mem) tuples in 30 samples, got {}: {tuples:?}",
            tuples.len()
        );
        // Seeds are u64 — 30 calls = 60 seed values; collisions should be ~impossible
        assert!(
            seeds.len() >= 58,
            "canvas/audio seeds should be near-fully-distinct, got {} unique of 60",
            seeds.len()
        );
    }

    #[test]
    fn macos_sampler_keeps_per_chip_cross_api_consistency() {
        // Cross-API invariant: every sample's (cpu_cores, gpu_renderer,
        // device_memory) tuple must describe ONE real Apple Silicon
        // device. An earlier sampler version that varied cores
        // independently of GPU regressed a multi-site sweep because the
        // cross-API surfaces no longer agreed.
        for _ in 0..50 {
            let p = chrome_160_macos_sampled();
            let r = &p.gpu_profile.unmasked_renderer;
            match p.cpu_cores {
                8 => {
                    assert!(
                        r.contains("Apple M3,"),
                        "8 cores must pair with 'Apple M3' renderer; got '{r}'"
                    );
                    assert!(matches!(p.device_memory, 8 | 16 | 24));
                }
                11 | 12 => {
                    assert!(
                        r.contains("Apple M3 Pro"),
                        "11-12 cores must pair with 'Apple M3 Pro' renderer; got '{r}'"
                    );
                    assert!(matches!(p.device_memory, 18 | 36));
                }
                14 | 16 => {
                    assert!(
                        r.contains("Apple M3 Max"),
                        "14-16 cores must pair with 'Apple M3 Max' renderer; got '{r}'"
                    );
                    assert!(matches!(p.device_memory, 36 | 48));
                }
                other => panic!("unexpected cpu_cores {other} from sampler"),
            }
            // webgl_renderer (legacy single-field) MUST mirror gpu_profile
            // so JS-side reads of either path agree.
            assert_eq!(p.webgl_renderer, *r);
        }
    }
}
