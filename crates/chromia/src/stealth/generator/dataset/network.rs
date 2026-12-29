//! Bundled 11-node calibrated Bayesian CPT network definition.

use std::collections::BTreeMap;

use crate::stealth::generator::bayesian::{BayesianNetwork, BayesianNode, ConditionalTable};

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
