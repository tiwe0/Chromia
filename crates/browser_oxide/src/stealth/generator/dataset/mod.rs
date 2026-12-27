//! Bundled real-world Bayesian CPT dataset and hardware catalogs.
//!
//! Models realistic joint distributions across desktop and mobile browser
//! environments supported by `browser_oxide`'s TLS, HTTP/2, Client Hints,
//! WebGL, and JS shims:
//! - Desktop Chrome 148 on Windows 10/11 (`x86_64`, NVIDIA/AMD/Intel ANGLE D3D11)
//! - Desktop Chrome 148 on macOS (`arm` Apple Silicon & `x86` Intel, Metal GPUs, Retina DPR 2.0)
//! - Desktop Chrome 148 on Linux (`x86_64`, Mesa Intel / AMD / NVIDIA OpenGL 4.6)
//! - Desktop Firefox 135 on Windows / macOS / Linux (`firefox_135` TLS + Gecko UA/WebGL)
//! - Mobile Chrome 148 on Android (`DeviceClass::MobileAndroid`, Pixel & Samsung, Adreno/Mali)
//! - Mobile Safari 18 on iOS (`DeviceClass::MobileIOS`, iPhone 14/15/16 family, Apple GPU)

mod catalogs;
mod gpus;
mod network;

use crate::stealth::gpu::GpuProfile;

pub use catalogs::{connection_spec, default_screen_for_os, locale_spec, screen_spec};
pub use gpus::{default_gpu_for, gpu_spec};
pub use network::default_network;

/// Canonical bundled dataset version tag stored in [`super::FingerprintMetadata::network_source`].
pub const BUNDLED_NETWORK_SOURCE: &str = "bundled-bayesian-v1";

/// Concrete specification for a sampled screen geometry entry.
#[derive(Debug, Clone, Copy)]
pub struct ScreenSpec {
    pub id: &'static str,
    pub width: u32,
    pub height: u32,
    pub avail_width: u32,
    pub avail_height: u32,
    pub avail_top: u32,
    pub color_depth: u32,
    pub dpr: f64,
    /// Optional mobile device display model for `Sec-CH-UA-Model` and UA string.
    pub mobile_model: Option<&'static str>,
    /// Optional Android build fingerprint token (e.g. `AP4A.250105.002`).
    pub android_build: Option<&'static str>,
}

/// Concrete specification for a sampled GPU catalog entry.
#[derive(Debug, Clone)]
pub struct GpuSpec {
    pub id: &'static str,
    pub family: &'static str,
    pub os_family: &'static str,
    pub cpu_arch: &'static str,
    pub profile: GpuProfile,
}

/// Concrete specification for a sampled locale entry.
#[derive(Debug, Clone, Copy)]
pub struct LocaleSpec {
    pub language: &'static str,
    pub languages: &'static [&'static str],
    pub timezones: &'static [&'static str],
}

/// Concrete specification for a sampled network connection profile.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionSpec {
    pub effective_type: &'static str,
    pub rtt: u32,
    pub downlink: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_network_is_valid_and_covers_all_platforms() {
        let net = default_network();
        assert_eq!(net.len(), 11);
        let os_node = net.node("os").expect("os node");
        for expected in ["windows", "macos", "linux", "android", "ios"] {
            assert!(
                os_node.possible_values.iter().any(|v| v == expected),
                "missing OS '{expected}'"
            );
        }
        let browser_node = net.node("browser").expect("browser node");
        for expected in ["chrome", "firefox", "safari"] {
            assert!(
                browser_node.possible_values.iter().any(|v| v == expected),
                "missing browser '{expected}'"
            );
        }
    }

    #[test]
    fn all_bundled_gpu_and_screen_ids_resolve() {
        let net = default_network();
        for gpu_id in &net.node("gpu").expect("gpu node").possible_values {
            assert!(gpu_spec(gpu_id).is_some(), "unmapped GPU id '{gpu_id}'");
        }
        for screen_id in &net.node("screen").expect("screen node").possible_values {
            assert!(
                screen_spec(screen_id).is_some(),
                "unmapped screen id '{screen_id}'"
            );
        }
        for locale_id in &net.node("locale").expect("locale node").possible_values {
            assert!(
                locale_spec(locale_id).is_some(),
                "unmapped locale id '{locale_id}'"
            );
        }
    }
}
