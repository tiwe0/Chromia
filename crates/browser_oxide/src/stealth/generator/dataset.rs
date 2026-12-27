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

use std::collections::BTreeMap;

use serde_json::json;

use crate::stealth::generator::bayesian::{BayesianNetwork, BayesianNode, ConditionalTable};
use crate::stealth::gpu::{self, GpuProfile, WebGL1Surface};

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

/// Helper to build a `BTreeMap<String, f64>` from slice literals.
fn dist(entries: &[(&str, f64)]) -> BTreeMap<String, f64> {
    entries.iter().map(|&(k, v)| (k.to_string(), v)).collect()
}

fn leaf(entries: &[(&str, f64)]) -> ConditionalTable {
    ConditionalTable::Distribution(dist(entries))
}

fn branch(
    entries: Vec<(&str, ConditionalTable)>,
    skip: Option<ConditionalTable>,
) -> ConditionalTable {
    let mut branches = BTreeMap::new();
    for (k, v) in entries {
        branches.insert(k.to_string(), v);
    }
    ConditionalTable::Branch {
        branches,
        skip: skip.map(Box::new),
    }
}

/// Construct the bundled, calibrated real-world Bayesian Network.
///
/// The DAG encodes:
/// - `device` (root) -> `os` -> `os_version`, `cpu_arch`, `color_scheme`
/// - `(device, os)` -> `browser`
/// - `(os, cpu_arch)` -> `gpu`
/// - `(os, gpu)` -> `screen`, `hardware`
/// - `device` -> `connection`
/// - `locale` (root)
pub fn default_network() -> BayesianNetwork {
    let device_node = BayesianNode::root("device", dist(&[("desktop", 0.78), ("mobile", 0.22)]));

    let os_node = BayesianNode::conditional(
        "os",
        vec!["device".into()],
        branch(
            vec![
                (
                    "desktop",
                    leaf(&[("windows", 0.58), ("macos", 0.30), ("linux", 0.12)]),
                ),
                ("mobile", leaf(&[("android", 0.56), ("ios", 0.44)])),
            ],
            None,
        ),
    );

    let os_version_node = BayesianNode::conditional(
        "os_version",
        vec!["os".into()],
        branch(
            vec![
                ("windows", leaf(&[("11", 0.62), ("10", 0.38)])),
                (
                    "macos",
                    leaf(&[
                        ("15.2", 0.38),
                        ("15.1", 0.22),
                        ("14.7", 0.25),
                        ("14.5", 0.15),
                    ]),
                ),
                (
                    "linux",
                    leaf(&[("6.8", 0.40), ("6.6", 0.35), ("6.1", 0.25)]),
                ),
                ("android", leaf(&[("15", 0.45), ("14", 0.40), ("13", 0.15)])),
                ("ios", leaf(&[("18.0.1", 0.58), ("18.0", 0.42)])),
            ],
            None,
        ),
    );

    let browser_node = BayesianNode::conditional(
        "browser",
        vec!["device".into(), "os".into()],
        branch(
            vec![
                (
                    "desktop",
                    branch(
                        vec![
                            ("windows", leaf(&[("chrome", 0.80), ("firefox", 0.20)])),
                            ("macos", leaf(&[("chrome", 0.78), ("firefox", 0.22)])),
                            ("linux", leaf(&[("chrome", 0.70), ("firefox", 0.30)])),
                        ],
                        None,
                    ),
                ),
                (
                    "mobile",
                    branch(
                        vec![
                            ("android", leaf(&[("chrome", 1.0)])),
                            ("ios", leaf(&[("safari", 1.0)])),
                        ],
                        None,
                    ),
                ),
            ],
            None,
        ),
    );

    let cpu_arch_node = BayesianNode::conditional(
        "cpu_arch",
        vec!["os".into()],
        branch(
            vec![
                ("windows", leaf(&[("x86", 1.0)])),
                ("macos", leaf(&[("arm", 0.78), ("x86", 0.22)])),
                ("linux", leaf(&[("x86", 1.0)])),
                ("android", leaf(&[("arm", 1.0)])),
                ("ios", leaf(&[("arm", 1.0)])),
            ],
            None,
        ),
    );

    let gpu_node = BayesianNode::conditional(
        "gpu",
        vec!["os".into(), "cpu_arch".into()],
        branch(
            vec![
                (
                    "windows",
                    branch(
                        vec![(
                            "x86",
                            leaf(&[
                                ("win_nvidia_rtx_3060", 0.24),
                                ("win_nvidia_rtx_4070", 0.14),
                                ("win_nvidia_rtx_3080", 0.12),
                                ("win_nvidia_gtx_1660s", 0.10),
                                ("win_amd_rx_6700_xt", 0.12),
                                ("win_amd_rx_7800_xt", 0.06),
                                ("win_intel_iris_xe", 0.12),
                                ("win_intel_uhd_770", 0.10),
                            ]),
                        )],
                        None,
                    ),
                ),
                (
                    "macos",
                    branch(
                        vec![
                            (
                                "arm",
                                leaf(&[
                                    ("mac_apple_m3", 0.26),
                                    ("mac_apple_m2", 0.22),
                                    ("mac_apple_m1", 0.18),
                                    ("mac_apple_m2_pro", 0.14),
                                    ("mac_apple_m3_pro", 0.12),
                                    ("mac_apple_m3_max", 0.08),
                                ]),
                            ),
                            (
                                "x86",
                                leaf(&[
                                    ("mac_amd_radeon_pro_5500m", 0.45),
                                    ("mac_amd_radeon_pro_5300m", 0.25),
                                    ("mac_intel_iris_plus_655", 0.30),
                                ]),
                            ),
                        ],
                        None,
                    ),
                ),
                (
                    "linux",
                    branch(
                        vec![(
                            "x86",
                            leaf(&[
                                ("linux_intel_uhd_630", 0.35),
                                ("linux_intel_iris_xe", 0.20),
                                ("linux_amd_radeon_rx_6600", 0.20),
                                ("linux_nvidia_rtx_3060", 0.25),
                            ]),
                        )],
                        None,
                    ),
                ),
                (
                    "android",
                    branch(
                        vec![(
                            "arm",
                            leaf(&[
                                ("android_adreno_750", 0.34),
                                ("android_adreno_740", 0.22),
                                ("android_mali_g715_mp7", 0.26),
                                ("android_mali_g715_immortalis", 0.18),
                            ]),
                        )],
                        None,
                    ),
                ),
                (
                    "ios",
                    branch(vec![("arm", leaf(&[("ios_apple_gpu", 1.0)]))], None),
                ),
            ],
            None,
        ),
    );

    // Screen resolutions conditioned on (os, gpu) so high-end GPUs pair with
    // higher-res displays, Apple Pro/Max chips pair with 14"/16" MBP screens,
    // Android GPUs pair with the exact Pixel / Samsung device screens, and
    // iOS Apple GPU pairs with iPhone screens.
    let win_high_screens = leaf(&[
        ("win_2560x1440_100", 0.42),
        ("win_1920x1080_100", 0.36),
        ("win_3840x2160_150", 0.12),
        ("win_2560x1440_125", 0.10),
    ]);
    let win_mid_screens = leaf(&[
        ("win_1920x1080_100", 0.56),
        ("win_1920x1080_125", 0.16),
        ("win_2560x1440_100", 0.18),
        ("win_1536x864_125", 0.10),
    ]);
    let win_igpu_screens = leaf(&[
        ("win_1920x1080_100", 0.44),
        ("win_1920x1080_125", 0.22),
        ("win_1536x864_125", 0.18),
        ("win_1366x768_100", 0.16),
    ]);

    let mac_base_screens = leaf(&[
        ("mac_1512x982_200", 0.38),
        ("mac_1440x900_200", 0.26),
        ("mac_1470x956_200", 0.22),
        ("mac_1728x1117_200", 0.14),
    ]);
    let mac_pro_screens = leaf(&[
        ("mac_1800x1169_200", 0.38),
        ("mac_1728x1117_200", 0.32),
        ("mac_2056x1329_200", 0.30),
    ]);
    let mac_intel_screens = leaf(&[
        ("mac_1440x900_200", 0.35),
        ("mac_1680x1050_200", 0.35),
        ("mac_1792x1120_200", 0.20),
        ("mac_2560x1440_200", 0.10),
    ]);

    let linux_dgpu_screens = leaf(&[
        ("linux_1920x1080_100", 0.48),
        ("linux_2560x1440_100", 0.36),
        ("linux_3840x2160_200", 0.16),
    ]);
    let linux_igpu_screens = leaf(&[
        ("linux_1920x1080_100", 0.64),
        ("linux_2560x1440_100", 0.18),
        ("linux_1600x900_100", 0.10),
        ("linux_1366x768_100", 0.08),
    ]);

    let screen_node = BayesianNode::conditional(
        "screen",
        vec!["os".into(), "gpu".into()],
        branch(
            vec![
                (
                    "windows",
                    branch(
                        vec![
                            ("win_nvidia_rtx_4070", win_high_screens.clone()),
                            ("win_nvidia_rtx_3080", win_high_screens.clone()),
                            ("win_amd_rx_7800_xt", win_high_screens),
                            ("win_nvidia_rtx_3060", win_mid_screens.clone()),
                            ("win_nvidia_gtx_1660s", win_mid_screens.clone()),
                            ("win_amd_rx_6700_xt", win_mid_screens.clone()),
                            ("win_intel_iris_xe", win_igpu_screens.clone()),
                            ("win_intel_uhd_770", win_igpu_screens),
                        ],
                        Some(win_mid_screens),
                    ),
                ),
                (
                    "macos",
                    branch(
                        vec![
                            ("mac_apple_m1", mac_base_screens.clone()),
                            ("mac_apple_m2", mac_base_screens.clone()),
                            ("mac_apple_m3", mac_base_screens.clone()),
                            ("mac_apple_m2_pro", mac_pro_screens.clone()),
                            ("mac_apple_m3_pro", mac_pro_screens.clone()),
                            ("mac_apple_m3_max", mac_pro_screens),
                            ("mac_amd_radeon_pro_5500m", mac_intel_screens.clone()),
                            ("mac_amd_radeon_pro_5300m", mac_intel_screens.clone()),
                            ("mac_intel_iris_plus_655", mac_intel_screens),
                        ],
                        Some(mac_base_screens),
                    ),
                ),
                (
                    "linux",
                    branch(
                        vec![
                            ("linux_nvidia_rtx_3060", linux_dgpu_screens.clone()),
                            ("linux_amd_radeon_rx_6600", linux_dgpu_screens),
                            ("linux_intel_uhd_630", linux_igpu_screens.clone()),
                            ("linux_intel_iris_xe", linux_igpu_screens.clone()),
                        ],
                        Some(linux_igpu_screens),
                    ),
                ),
                (
                    "android",
                    branch(
                        vec![
                            (
                                "android_adreno_750",
                                leaf(&[
                                    ("android_galaxy_s24_ultra", 0.55),
                                    ("android_galaxy_s24", 0.45),
                                ]),
                            ),
                            (
                                "android_adreno_740",
                                leaf(&[("android_galaxy_s23", 0.60), ("android_oneplus_11", 0.40)]),
                            ),
                            (
                                "android_mali_g715_mp7",
                                leaf(&[("android_pixel_9_pro", 0.60), ("android_pixel_9", 0.40)]),
                            ),
                            (
                                "android_mali_g715_immortalis",
                                leaf(&[("android_pixel_8_pro", 0.55), ("android_pixel_8", 0.45)]),
                            ),
                        ],
                        Some(leaf(&[("android_pixel_9_pro", 1.0)])),
                    ),
                ),
                (
                    "ios",
                    branch(
                        vec![(
                            "ios_apple_gpu",
                            leaf(&[
                                ("ios_iphone_15_pro", 0.30),
                                ("ios_iphone_15_pro_max", 0.22),
                                ("ios_iphone_16_pro", 0.20),
                                ("ios_iphone_16_pro_max", 0.14),
                                ("ios_iphone_14", 0.14),
                            ]),
                        )],
                        Some(leaf(&[("ios_iphone_15_pro", 1.0)])),
                    ),
                ),
            ],
            None,
        ),
    );

    // Hardware `(cpu_cores, device_memory)` conditioned on `(os, gpu)` so
    // Apple M3 Max always gets 14/16 cores & 36/48 GB RAM, M3 base gets 8 cores,
    // high-end Windows PCs get 8-16 cores, and mobile devices stay strictly realistic.
    let win_high_hw = leaf(&[
        ("16c_32g", 0.35),
        ("12c_32g", 0.25),
        ("12c_16g", 0.25),
        ("8c_16g", 0.15),
    ]);
    let win_mid_hw = leaf(&[
        ("8c_16g", 0.45),
        ("8c_8g", 0.25),
        ("12c_16g", 0.20),
        ("6c_8g", 0.10),
    ]);
    let win_igpu_hw = leaf(&[("8c_16g", 0.35), ("8c_8g", 0.35), ("4c_8g", 0.30)]);

    let mac_m_base_hw = leaf(&[("8c_8g", 0.35), ("8c_16g", 0.48), ("8c_24g", 0.17)]);
    let mac_m2_pro_hw = leaf(&[("10c_16g", 0.45), ("12c_16g", 0.30), ("12c_32g", 0.25)]);
    let mac_m3_pro_hw = leaf(&[("11c_18g", 0.45), ("12c_18g", 0.30), ("12c_36g", 0.25)]);
    let mac_m3_max_hw = leaf(&[("14c_36g", 0.55), ("16c_48g", 0.45)]);
    let mac_intel_hw = leaf(&[("6c_16g", 0.40), ("8c_16g", 0.35), ("4c_8g", 0.25)]);

    let linux_dgpu_hw = leaf(&[("8c_16g", 0.40), ("12c_32g", 0.35), ("16c_32g", 0.25)]);
    let linux_igpu_hw = leaf(&[("8c_16g", 0.45), ("8c_8g", 0.30), ("4c_8g", 0.25)]);

    let hardware_node = BayesianNode::conditional(
        "hardware",
        vec!["os".into(), "gpu".into()],
        branch(
            vec![
                (
                    "windows",
                    branch(
                        vec![
                            ("win_nvidia_rtx_4070", win_high_hw.clone()),
                            ("win_nvidia_rtx_3080", win_high_hw.clone()),
                            ("win_amd_rx_7800_xt", win_high_hw),
                            ("win_nvidia_rtx_3060", win_mid_hw.clone()),
                            ("win_nvidia_gtx_1660s", win_mid_hw.clone()),
                            ("win_amd_rx_6700_xt", win_mid_hw.clone()),
                            ("win_intel_iris_xe", win_igpu_hw.clone()),
                            ("win_intel_uhd_770", win_igpu_hw),
                        ],
                        Some(win_mid_hw),
                    ),
                ),
                (
                    "macos",
                    branch(
                        vec![
                            ("mac_apple_m1", mac_m_base_hw.clone()),
                            ("mac_apple_m2", mac_m_base_hw.clone()),
                            ("mac_apple_m3", mac_m_base_hw.clone()),
                            ("mac_apple_m2_pro", mac_m2_pro_hw),
                            ("mac_apple_m3_pro", mac_m3_pro_hw),
                            ("mac_apple_m3_max", mac_m3_max_hw),
                            ("mac_amd_radeon_pro_5500m", mac_intel_hw.clone()),
                            ("mac_amd_radeon_pro_5300m", mac_intel_hw.clone()),
                            ("mac_intel_iris_plus_655", mac_intel_hw),
                        ],
                        Some(mac_m_base_hw),
                    ),
                ),
                (
                    "linux",
                    branch(
                        vec![
                            ("linux_nvidia_rtx_3060", linux_dgpu_hw.clone()),
                            ("linux_amd_radeon_rx_6600", linux_dgpu_hw),
                            ("linux_intel_uhd_630", linux_igpu_hw.clone()),
                            ("linux_intel_iris_xe", linux_igpu_hw.clone()),
                        ],
                        Some(linux_igpu_hw),
                    ),
                ),
                (
                    "android",
                    branch(
                        vec![
                            ("android_adreno_750", leaf(&[("8c_8g", 1.0)])),
                            ("android_adreno_740", leaf(&[("8c_8g", 1.0)])),
                            ("android_mali_g715_mp7", leaf(&[("8c_8g", 1.0)])),
                            (
                                "android_mali_g715_immortalis",
                                leaf(&[("8c_8g", 0.75), ("8c_4g", 0.25)]),
                            ),
                        ],
                        Some(leaf(&[("8c_8g", 1.0)])),
                    ),
                ),
                (
                    "ios",
                    branch(
                        vec![("ios_apple_gpu", leaf(&[("2c_4g", 0.70), ("4c_4g", 0.30)]))],
                        Some(leaf(&[("2c_4g", 1.0)])),
                    ),
                ),
            ],
            None,
        ),
    );

    let locale_node = BayesianNode::root(
        "locale",
        dist(&[
            ("en-US", 0.36),
            ("en-GB", 0.09),
            ("de-DE", 0.08),
            ("fr-FR", 0.07),
            ("ja-JP", 0.07),
            ("zh-CN", 0.07),
            ("es-ES", 0.05),
            ("pt-BR", 0.05),
            ("ru-RU", 0.04),
            ("ko-KR", 0.04),
            ("it-IT", 0.02),
            ("nl-NL", 0.02),
            ("en-CA", 0.02),
            ("en-AU", 0.02),
        ]),
    );

    let color_scheme_node = BayesianNode::conditional(
        "color_scheme",
        vec!["os".into()],
        branch(
            vec![
                ("windows", leaf(&[("light", 0.66), ("dark", 0.34)])),
                ("macos", leaf(&[("light", 0.54), ("dark", 0.46)])),
                ("linux", leaf(&[("light", 0.45), ("dark", 0.55)])),
                ("android", leaf(&[("light", 0.58), ("dark", 0.42)])),
                ("ios", leaf(&[("light", 0.56), ("dark", 0.44)])),
            ],
            Some(leaf(&[("light", 0.65), ("dark", 0.35)])),
        ),
    );

    let connection_node = BayesianNode::conditional(
        "connection",
        vec!["device".into()],
        branch(
            vec![
                (
                    "desktop",
                    leaf(&[("fast", 0.74), ("medium", 0.20), ("moderate", 0.06)]),
                ),
                (
                    "mobile",
                    leaf(&[("fast", 0.50), ("medium", 0.35), ("moderate", 0.15)]),
                ),
            ],
            Some(leaf(&[("fast", 0.70), ("medium", 0.30)])),
        ),
    );

    BayesianNetwork::new(vec![
        device_node,
        os_node,
        os_version_node,
        browser_node,
        cpu_arch_node,
        gpu_node,
        screen_node,
        hardware_node,
        locale_node,
        color_scheme_node,
        connection_node,
    ])
    .expect("bundled Bayesian network must be statically valid")
}

/// Look up a bundled [`ScreenSpec`] by ID.
pub fn screen_spec(id: &str) -> Option<ScreenSpec> {
    SCREEN_CATALOG.iter().copied().find(|s| s.id == id)
}

/// Default fallback screen for a given OS family (used when an external
/// Bayesian network omits a screen node or emits an unrecognized token).
pub fn default_screen_for_os(os_family: &str) -> ScreenSpec {
    match os_family {
        "macos" => screen_spec("mac_1512x982_200").expect("present"),
        "linux" => screen_spec("linux_1920x1080_100").expect("present"),
        "android" => screen_spec("android_pixel_9_pro").expect("present"),
        "ios" => screen_spec("ios_iphone_15_pro").expect("present"),
        _ => screen_spec("win_1920x1080_100").expect("present"),
    }
}

/// Look up a bundled [`LocaleSpec`] by canonical or case-insensitive BCP-47 tag.
pub fn locale_spec(code: &str) -> Option<LocaleSpec> {
    let trimmed = code.trim();
    if let Some(exact) = LOCALE_CATALOG
        .iter()
        .copied()
        .find(|l| l.language.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact);
    }
    let primary = trimmed.split(['-', '_', ',']).next().unwrap_or("");
    LOCALE_CATALOG.iter().copied().find(|l| {
        l.language
            .split('-')
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case(primary))
    })
}

/// Look up a [`ConnectionSpec`] by tier ID.
pub fn connection_spec(id: &str) -> ConnectionSpec {
    match id {
        "medium" => ConnectionSpec {
            effective_type: "4g",
            rtt: 100,
            downlink: 7.5,
        },
        "moderate" => ConnectionSpec {
            effective_type: "4g",
            rtt: 150,
            downlink: 4.5,
        },
        _ => ConnectionSpec {
            effective_type: "4g",
            rtt: 50,
            downlink: 10.0,
        },
    }
}

/// Look up a [`GpuSpec`] by ID, or fall back to an OS/arch-appropriate default GPU.
pub fn gpu_spec(id: &str) -> Option<GpuSpec> {
    match id {
        // === Windows D3D11 GPUs ===
        "win_nvidia_rtx_3060" => Some(GpuSpec {
            id: "win_nvidia_rtx_3060",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_nvidia_rtx_4070" => Some(GpuSpec {
            id: "win_nvidia_rtx_4070",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 (0x00002786) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_nvidia_rtx_3080" => Some(GpuSpec {
            id: "win_nvidia_rtx_3080",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 3080 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_nvidia_gtx_1660s" => Some(GpuSpec {
            id: "win_nvidia_gtx_1660s",
            family: "nvidia",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce GTX 1660 SUPER Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_amd_rx_6700_xt" => Some(GpuSpec {
            id: "win_amd_rx_6700_xt",
            family: "amd",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, AMD Radeon RX 6700 XT Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_amd_rx_7800_xt" => Some(GpuSpec {
            id: "win_amd_rx_7800_xt",
            family: "amd",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, AMD Radeon RX 7800 XT Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_intel_iris_xe" => Some(GpuSpec {
            id: "win_intel_iris_xe",
            family: "intel",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics (0x000046A6) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),
        "win_intel_uhd_770" => Some(GpuSpec {
            id: "win_intel_uhd_770",
            family: "intel",
            os_family: "windows",
            cpu_arch: "x86",
            profile: windows_d3d11_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, Intel(R) UHD Graphics 770 (0x00004680) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            ),
        }),

        // === macOS Apple Silicon (arm64) GPUs ===
        "mac_apple_m1" => Some(GpuSpec {
            id: "mac_apple_m1",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: apple_metal_gpu("Apple M1"),
        }),
        "mac_apple_m2" => Some(GpuSpec {
            id: "mac_apple_m2",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: apple_metal_gpu("Apple M2"),
        }),
        "mac_apple_m2_pro" => Some(GpuSpec {
            id: "mac_apple_m2_pro",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: apple_metal_gpu("Apple M2 Pro"),
        }),
        "mac_apple_m3" => Some(GpuSpec {
            id: "mac_apple_m3",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: gpu::apple_m3_macos(),
        }),
        "mac_apple_m3_pro" => Some(GpuSpec {
            id: "mac_apple_m3_pro",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: gpu::apple_m3_pro_macos(),
        }),
        "mac_apple_m3_max" => Some(GpuSpec {
            id: "mac_apple_m3_max",
            family: "apple",
            os_family: "macos",
            cpu_arch: "arm",
            profile: gpu::apple_m3_max_macos(),
        }),

        // === macOS Intel (x86_64) GPUs ===
        "mac_amd_radeon_pro_5500m" => Some(GpuSpec {
            id: "mac_amd_radeon_pro_5500m",
            family: "amd",
            os_family: "macos",
            cpu_arch: "x86",
            profile: macos_intel_metal_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, ANGLE Metal Renderer: AMD Radeon Pro 5500M, Unspecified Version)",
            ),
        }),
        "mac_amd_radeon_pro_5300m" => Some(GpuSpec {
            id: "mac_amd_radeon_pro_5300m",
            family: "amd",
            os_family: "macos",
            cpu_arch: "x86",
            profile: macos_intel_metal_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, ANGLE Metal Renderer: AMD Radeon Pro 5300M, Unspecified Version)",
            ),
        }),
        "mac_intel_iris_plus_655" => Some(GpuSpec {
            id: "mac_intel_iris_plus_655",
            family: "intel",
            os_family: "macos",
            cpu_arch: "x86",
            profile: macos_intel_metal_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, ANGLE Metal Renderer: Intel(R) Iris(TM) Plus Graphics 655, Unspecified Version)",
            ),
        }),

        // === Linux Mesa / OpenGL GPUs ===
        "linux_intel_uhd_630" => Some(GpuSpec {
            id: "linux_intel_uhd_630",
            family: "intel",
            os_family: "linux",
            cpu_arch: "x86",
            profile: gpu::intel_uhd_630_linux(),
        }),
        "linux_intel_iris_xe" => Some(GpuSpec {
            id: "linux_intel_iris_xe",
            family: "intel",
            os_family: "linux",
            cpu_arch: "x86",
            profile: linux_opengl_gpu(
                "Google Inc. (Intel)",
                "ANGLE (Intel, Mesa Intel(R) Xe Graphics (TGL GT2), OpenGL 4.6)",
            ),
        }),
        "linux_amd_radeon_rx_6600" => Some(GpuSpec {
            id: "linux_amd_radeon_rx_6600",
            family: "amd",
            os_family: "linux",
            cpu_arch: "x86",
            profile: linux_opengl_gpu(
                "Google Inc. (AMD)",
                "ANGLE (AMD, AMD Radeon RX 6600 (radeonsi, navi23, LLVM 18.1.3, DRM 3.57), OpenGL 4.6)",
            ),
        }),
        "linux_nvidia_rtx_3060" => Some(GpuSpec {
            id: "linux_nvidia_rtx_3060",
            family: "nvidia",
            os_family: "linux",
            cpu_arch: "x86",
            profile: linux_opengl_gpu(
                "Google Inc. (NVIDIA)",
                "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060/PCIe/SSE2, OpenGL 4.6.0)",
            ),
        }),

        // === Android Mobile GPUs ===
        "android_adreno_750" => Some(GpuSpec {
            id: "android_adreno_750",
            family: "adreno",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (Qualcomm)",
                "ANGLE (Qualcomm, Adreno (TM) 750, OpenGL ES 3.2)",
            ),
        }),
        "android_adreno_740" => Some(GpuSpec {
            id: "android_adreno_740",
            family: "adreno",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (Qualcomm)",
                "ANGLE (Qualcomm, Adreno (TM) 740, OpenGL ES 3.2)",
            ),
        }),
        "android_mali_g715_mp7" => Some(GpuSpec {
            id: "android_mali_g715_mp7",
            family: "mali",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (Google)",
                "ANGLE (Google, Mali-G715 MP7, OpenGL ES 3.2)",
            ),
        }),
        "android_mali_g715_immortalis" => Some(GpuSpec {
            id: "android_mali_g715_immortalis",
            family: "mali",
            os_family: "android",
            cpu_arch: "arm",
            profile: android_mobile_gpu(
                "Google Inc. (ARM)",
                "ANGLE (ARM, Mali-G715, OpenGL ES 3.2)",
            ),
        }),

        // === iOS Mobile Safari Apple GPU ===
        "ios_apple_gpu" => Some(GpuSpec {
            id: "ios_apple_gpu",
            family: "apple",
            os_family: "ios",
            cpu_arch: "arm",
            profile: ios_apple_gpu(),
        }),

        _ => None,
    }
}

/// Default GPU spec for a given `(os_family, cpu_arch)` pair.
pub fn default_gpu_for(os_family: &str, cpu_arch: &str) -> GpuSpec {
    let id = match (os_family, cpu_arch) {
        ("macos", "x86") => "mac_amd_radeon_pro_5500m",
        ("macos", _) => "mac_apple_m3",
        ("linux", _) => "linux_intel_uhd_630",
        ("android", _) => "android_mali_g715_mp7",
        ("ios", _) => "ios_apple_gpu",
        _ => "win_nvidia_rtx_3060",
    };
    gpu_spec(id).expect("default GPU ID must exist")
}

/// Build a Windows ANGLE D3D11 `GpuProfile` reusing the verified Chrome D3D11
/// extensions, params, and shader precision from `gpu::nvidia_rtx_3060_windows()`.
fn windows_d3d11_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let mut base = gpu::nvidia_rtx_3060_windows();
    base.unmasked_vendor = unmasked_vendor.to_string();
    base.unmasked_renderer = unmasked_renderer.to_string();
    base
}

/// Build an Apple Silicon Metal `GpuProfile` matching the verified M3 WebGL 2 + WebGL 1 surfaces.
fn apple_metal_gpu(chip_name: &str) -> GpuProfile {
    let mut base = gpu::apple_m3_macos();
    base.unmasked_renderer =
        format!("ANGLE (Apple, ANGLE Metal Renderer: {chip_name}, Unspecified Version)");
    base
}

/// Build an Intel Mac Metal `GpuProfile` (no ASTC/PVRTC since Intel Macs lack Apple Silicon TBDR).
fn macos_intel_metal_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let mut base = gpu::apple_m3_macos();
    base.unmasked_vendor = unmasked_vendor.to_string();
    base.unmasked_renderer = unmasked_renderer.to_string();
    base.extensions.retain(|e| {
        e != "WEBGL_compressed_texture_astc"
            && e != "WEBGL_compressed_texture_etc"
            && e != "WEBGL_compressed_texture_etc1"
            && e != "WEBGL_compressed_texture_pvrtc"
    });
    if let Some(ref mut w1) = base.webgl1 {
        w1.extensions.retain(|e| {
            e != "WEBGL_compressed_texture_astc"
                && e != "WEBGL_compressed_texture_etc"
                && e != "WEBGL_compressed_texture_etc1"
                && e != "WEBGL_compressed_texture_pvrtc"
        });
    }
    base
}

/// Build a Linux Mesa / OpenGL 4.6 `GpuProfile`.
fn linux_opengl_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let mut base = gpu::intel_uhd_630_linux();
    base.unmasked_vendor = unmasked_vendor.to_string();
    base.unmasked_renderer = unmasked_renderer.to_string();
    base
}

/// Build an Android Chrome mobile WebGL 2 + WebGL 1 `GpuProfile` (OpenGL ES 3.2,
/// mobile compressed texture formats ASTC/ETC, no desktop S3TC/BPTC).
fn android_mobile_gpu(unmasked_vendor: &str, unmasked_renderer: &str) -> GpuProfile {
    let base = gpu::apple_m3_macos();
    let webgl2_exts = vec![
        "EXT_color_buffer_float".into(),
        "EXT_color_buffer_half_float".into(),
        "EXT_disjoint_timer_query_webgl2".into(),
        "EXT_float_blend".into(),
        "EXT_texture_filter_anisotropic".into(),
        "KHR_parallel_shader_compile".into(),
        "OES_texture_float_linear".into(),
        "WEBGL_compressed_texture_astc".into(),
        "WEBGL_compressed_texture_etc".into(),
        "WEBGL_compressed_texture_etc1".into(),
        "WEBGL_debug_renderer_info".into(),
        "WEBGL_debug_shaders".into(),
        "WEBGL_lose_context".into(),
        "WEBGL_multi_draw".into(),
    ];
    let webgl1 = WebGL1Surface {
        version: "WebGL 1.0 (OpenGL ES 2.0 Chromium)".into(),
        shading_language_version: "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)".into(),
        extensions: vec![
            "ANGLE_instanced_arrays".into(),
            "EXT_blend_minmax".into(),
            "EXT_color_buffer_half_float".into(),
            "EXT_float_blend".into(),
            "EXT_frag_depth".into(),
            "EXT_sRGB".into(),
            "EXT_shader_texture_lod".into(),
            "EXT_texture_filter_anisotropic".into(),
            "KHR_parallel_shader_compile".into(),
            "OES_element_index_uint".into(),
            "OES_fbo_render_mipmap".into(),
            "OES_standard_derivatives".into(),
            "OES_texture_float".into(),
            "OES_texture_float_linear".into(),
            "OES_texture_half_float".into(),
            "OES_texture_half_float_linear".into(),
            "OES_vertex_array_object".into(),
            "WEBGL_color_buffer_float".into(),
            "WEBGL_compressed_texture_astc".into(),
            "WEBGL_compressed_texture_etc".into(),
            "WEBGL_compressed_texture_etc1".into(),
            "WEBGL_debug_renderer_info".into(),
            "WEBGL_debug_shaders".into(),
            "WEBGL_depth_texture".into(),
            "WEBGL_draw_buffers".into(),
            "WEBGL_lose_context".into(),
        ],
    };
    let mut params = base.params;
    for (pname, val) in &mut params {
        if *pname == 0x0D33 || *pname == 0x851C || *pname == 0x84E8 {
            *val = json!(8192);
        }
    }
    GpuProfile {
        vendor: "WebKit".into(),
        renderer: "WebKit WebGL".into(),
        version: "WebGL 2.0 (OpenGL ES 3.0 Chromium)".into(),
        shading_language_version: "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)".into(),
        unmasked_vendor: unmasked_vendor.to_string(),
        unmasked_renderer: unmasked_renderer.to_string(),
        extensions: webgl2_exts,
        params,
        shader_precision: base.shader_precision,
        webgl1: Some(webgl1),
    }
}

/// Build an iOS Mobile Safari 18 `GpuProfile` (`Apple Inc.` / `Apple GPU`,
/// Safari WebGL 2 + WebGL 1 surfaces without desktop Chromium suffixes).
fn ios_apple_gpu() -> GpuProfile {
    let base = gpu::apple_m3_macos();
    let webgl2_exts = vec![
        "EXT_color_buffer_float".into(),
        "EXT_color_buffer_half_float".into(),
        "EXT_float_blend".into(),
        "EXT_texture_filter_anisotropic".into(),
        "KHR_parallel_shader_compile".into(),
        "OES_texture_float_linear".into(),
        "WEBGL_compressed_texture_astc".into(),
        "WEBGL_compressed_texture_etc".into(),
        "WEBGL_compressed_texture_etc1".into(),
        "WEBGL_compressed_texture_pvrtc".into(),
        "WEBGL_debug_renderer_info".into(),
        "WEBGL_lose_context".into(),
        "WEBGL_multi_draw".into(),
    ];
    let webgl1 = WebGL1Surface {
        version: "WebGL 1.0".into(),
        shading_language_version: "WebGL GLSL ES 1.0 (1.0)".into(),
        extensions: vec![
            "ANGLE_instanced_arrays".into(),
            "EXT_blend_minmax".into(),
            "EXT_color_buffer_half_float".into(),
            "EXT_frag_depth".into(),
            "EXT_sRGB".into(),
            "EXT_shader_texture_lod".into(),
            "EXT_texture_filter_anisotropic".into(),
            "OES_element_index_uint".into(),
            "OES_standard_derivatives".into(),
            "OES_texture_float".into(),
            "OES_texture_float_linear".into(),
            "OES_texture_half_float".into(),
            "OES_texture_half_float_linear".into(),
            "OES_vertex_array_object".into(),
            "WEBGL_compressed_texture_astc".into(),
            "WEBGL_compressed_texture_etc".into(),
            "WEBGL_compressed_texture_etc1".into(),
            "WEBGL_compressed_texture_pvrtc".into(),
            "WEBGL_debug_renderer_info".into(),
            "WEBGL_depth_texture".into(),
            "WEBGL_draw_buffers".into(),
            "WEBGL_lose_context".into(),
        ],
    };
    GpuProfile {
        vendor: "WebKit".into(),
        renderer: "WebKit WebGL".into(),
        version: "WebGL 2.0".into(),
        shading_language_version: "WebGL GLSL ES 3.00".into(),
        unmasked_vendor: "Apple Inc.".into(),
        unmasked_renderer: "Apple GPU".into(),
        extensions: webgl2_exts,
        params: base.params,
        shader_precision: base.shader_precision,
        webgl1: Some(webgl1),
    }
}

const SCREEN_CATALOG: &[ScreenSpec] = &[
    // === Windows desktop screens (taskbar height = 40px, avail_top = 0, color_depth = 24) ===
    ScreenSpec {
        id: "win_1920x1080_100",
        width: 1920,
        height: 1080,
        avail_width: 1920,
        avail_height: 1040,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "win_1920x1080_125",
        width: 1920,
        height: 1080,
        avail_width: 1920,
        avail_height: 1040,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.25,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "win_2560x1440_100",
        width: 2560,
        height: 1440,
        avail_width: 2560,
        avail_height: 1400,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "win_2560x1440_125",
        width: 2560,
        height: 1440,
        avail_width: 2560,
        avail_height: 1400,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.25,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "win_1536x864_125",
        width: 1536,
        height: 864,
        avail_width: 1536,
        avail_height: 824,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.25,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "win_1366x768_100",
        width: 1366,
        height: 768,
        avail_width: 1366,
        avail_height: 728,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "win_3840x2160_150",
        width: 3840,
        height: 2160,
        avail_width: 3840,
        avail_height: 2120,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.5,
        mobile_model: None,
        android_build: None,
    },
    // === macOS Retina desktop screens (menu bar avail_top = 25, DPR = 2.0, color_depth = 30) ===
    ScreenSpec {
        id: "mac_1440x900_200",
        width: 1440,
        height: 900,
        avail_width: 1440,
        avail_height: 875,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_1470x956_200",
        width: 1470,
        height: 956,
        avail_width: 1470,
        avail_height: 931,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_1512x982_200",
        width: 1512,
        height: 982,
        avail_width: 1512,
        avail_height: 957,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_1680x1050_200",
        width: 1680,
        height: 1050,
        avail_width: 1680,
        avail_height: 1025,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_1728x1117_200",
        width: 1728,
        height: 1117,
        avail_width: 1728,
        avail_height: 1092,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_1792x1120_200",
        width: 1792,
        height: 1120,
        avail_width: 1792,
        avail_height: 1095,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_1800x1169_200",
        width: 1800,
        height: 1169,
        avail_width: 1800,
        avail_height: 1144,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_2056x1329_200",
        width: 2056,
        height: 1329,
        avail_width: 2056,
        avail_height: 1304,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "mac_2560x1440_200",
        width: 2560,
        height: 1440,
        avail_width: 2560,
        avail_height: 1415,
        avail_top: 25,
        color_depth: 30,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    // === Linux desktop screens (GNOME panel = 27px, avail_top = 0, color_depth = 24) ===
    ScreenSpec {
        id: "linux_1920x1080_100",
        width: 1920,
        height: 1080,
        avail_width: 1920,
        avail_height: 1053,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "linux_2560x1440_100",
        width: 2560,
        height: 1440,
        avail_width: 2560,
        avail_height: 1413,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "linux_1600x900_100",
        width: 1600,
        height: 900,
        avail_width: 1600,
        avail_height: 873,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "linux_1366x768_100",
        width: 1366,
        height: 768,
        avail_width: 1366,
        avail_height: 741,
        avail_top: 0,
        color_depth: 24,
        dpr: 1.0,
        mobile_model: None,
        android_build: None,
    },
    ScreenSpec {
        id: "linux_3840x2160_200",
        width: 3840,
        height: 2160,
        avail_width: 3840,
        avail_height: 2133,
        avail_top: 0,
        color_depth: 24,
        dpr: 2.0,
        mobile_model: None,
        android_build: None,
    },
    // === Android mobile screens (matched to Pixel / Samsung / OnePlus hardware) ===
    ScreenSpec {
        id: "android_pixel_9_pro",
        width: 412,
        height: 870,
        avail_width: 412,
        avail_height: 870,
        avail_top: 0,
        color_depth: 24,
        dpr: 2.625,
        mobile_model: Some("Pixel 9 Pro"),
        android_build: Some("AP4A.250105.002"),
    },
    ScreenSpec {
        id: "android_pixel_9",
        width: 412,
        height: 915,
        avail_width: 412,
        avail_height: 915,
        avail_top: 0,
        color_depth: 24,
        dpr: 2.625,
        mobile_model: Some("Pixel 9"),
        android_build: Some("AP4A.250105.002"),
    },
    ScreenSpec {
        id: "android_pixel_8_pro",
        width: 412,
        height: 892,
        avail_width: 412,
        avail_height: 892,
        avail_top: 0,
        color_depth: 24,
        dpr: 2.625,
        mobile_model: Some("Pixel 8 Pro"),
        android_build: Some("AP2A.240905.003"),
    },
    ScreenSpec {
        id: "android_pixel_8",
        width: 412,
        height: 915,
        avail_width: 412,
        avail_height: 915,
        avail_top: 0,
        color_depth: 24,
        dpr: 2.625,
        mobile_model: Some("Pixel 8"),
        android_build: Some("AP2A.240905.003"),
    },
    ScreenSpec {
        id: "android_galaxy_s24_ultra",
        width: 412,
        height: 915,
        avail_width: 412,
        avail_height: 915,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("SM-S928B"),
        android_build: Some("UP1A.231005.007"),
    },
    ScreenSpec {
        id: "android_galaxy_s24",
        width: 360,
        height: 780,
        avail_width: 360,
        avail_height: 780,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("SM-S921B"),
        android_build: Some("UP1A.231005.007"),
    },
    ScreenSpec {
        id: "android_galaxy_s23",
        width: 360,
        height: 780,
        avail_width: 360,
        avail_height: 780,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("SM-S911B"),
        android_build: Some("UP1A.231005.007"),
    },
    ScreenSpec {
        id: "android_oneplus_11",
        width: 412,
        height: 919,
        avail_width: 412,
        avail_height: 919,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.5,
        mobile_model: Some("CPH2449"),
        android_build: Some("UKQ1.230924.001"),
    },
    // === iOS iPhone screens (DPR = 3.0, color_depth = 24, avail_top = 0) ===
    ScreenSpec {
        id: "ios_iphone_15_pro",
        width: 393,
        height: 852,
        avail_width: 393,
        avail_height: 852,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("iPhone"),
        android_build: None,
    },
    ScreenSpec {
        id: "ios_iphone_15_pro_max",
        width: 430,
        height: 932,
        avail_width: 430,
        avail_height: 932,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("iPhone"),
        android_build: None,
    },
    ScreenSpec {
        id: "ios_iphone_16_pro",
        width: 402,
        height: 874,
        avail_width: 402,
        avail_height: 874,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("iPhone"),
        android_build: None,
    },
    ScreenSpec {
        id: "ios_iphone_16_pro_max",
        width: 440,
        height: 956,
        avail_width: 440,
        avail_height: 956,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("iPhone"),
        android_build: None,
    },
    ScreenSpec {
        id: "ios_iphone_14",
        width: 390,
        height: 844,
        avail_width: 390,
        avail_height: 844,
        avail_top: 0,
        color_depth: 24,
        dpr: 3.0,
        mobile_model: Some("iPhone"),
        android_build: None,
    },
];

const LOCALE_CATALOG: &[LocaleSpec] = &[
    LocaleSpec {
        language: "en-US",
        languages: &["en-US", "en"],
        timezones: &[
            "America/New_York",
            "America/Chicago",
            "America/Denver",
            "America/Los_Angeles",
        ],
    },
    LocaleSpec {
        language: "en-GB",
        languages: &["en-GB", "en"],
        timezones: &["Europe/London"],
    },
    LocaleSpec {
        language: "en-CA",
        languages: &["en-CA", "en"],
        timezones: &["America/Toronto", "America/Vancouver"],
    },
    LocaleSpec {
        language: "en-AU",
        languages: &["en-AU", "en"],
        timezones: &["Australia/Sydney", "Australia/Melbourne"],
    },
    LocaleSpec {
        language: "de-DE",
        languages: &["de-DE", "de", "en-US", "en"],
        timezones: &["Europe/Berlin"],
    },
    LocaleSpec {
        language: "fr-FR",
        languages: &["fr-FR", "fr", "en-US", "en"],
        timezones: &["Europe/Paris"],
    },
    LocaleSpec {
        language: "ja-JP",
        languages: &["ja-JP", "ja", "en-US", "en"],
        timezones: &["Asia/Tokyo"],
    },
    LocaleSpec {
        language: "zh-CN",
        languages: &["zh-CN", "zh", "en-US", "en"],
        timezones: &["Asia/Shanghai"],
    },
    LocaleSpec {
        language: "es-ES",
        languages: &["es-ES", "es", "en-US", "en"],
        timezones: &["Europe/Madrid"],
    },
    LocaleSpec {
        language: "pt-BR",
        languages: &["pt-BR", "pt", "en-US", "en"],
        timezones: &["America/Sao_Paulo"],
    },
    LocaleSpec {
        language: "ru-RU",
        languages: &["ru-RU", "ru", "en-US", "en"],
        timezones: &["Europe/Moscow"],
    },
    LocaleSpec {
        language: "ko-KR",
        languages: &["ko-KR", "ko", "en-US", "en"],
        timezones: &["Asia/Seoul"],
    },
    LocaleSpec {
        language: "it-IT",
        languages: &["it-IT", "it", "en-US", "en"],
        timezones: &["Europe/Rome"],
    },
    LocaleSpec {
        language: "nl-NL",
        languages: &["nl-NL", "nl", "en-US", "en"],
        timezones: &["Europe/Amsterdam"],
    },
];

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
