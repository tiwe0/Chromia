//! Integration tests for the probabilistic Bayesian browser fingerprint generator
//! (`chromia::stealth::generator`).

use std::collections::{BTreeMap, HashMap, HashSet};

use chromia::net::headers::nav_headers;
use chromia::net::tls::chrome_connector;
use chromia::stealth::DeviceClass;
use chromia::stealth::generator::{
    BayesianNetwork, FingerprintGenerator, GeneratedFingerprint, GeneratorConstraints,
    GeneratorError, validate_cross_layer,
};
use chromia::stealth::ua_ch::{
    CHROME_ANDROID_FULL_VERSION, CHROME_DESKTOP_FULL_VERSION, CHROME_MAJOR, format_sec_ch_ua,
    format_sec_ch_ua_full_version_list,
};

#[test]
fn deterministic_reproducibility_for_same_seed() {
    let generator = FingerprintGenerator::default_bayesian();

    for seed in [0_u64, 1, 42, 1337, 0xDEAD_BEEF_CAFE_BABE, u64::MAX] {
        let a = generator.generate_for_seed(seed).expect("sample A");
        let b = generator.generate_for_seed(seed).expect("sample B");

        assert_eq!(a.seed, seed);
        assert_eq!(b.seed, seed);
        assert_eq!(a.metadata, b.metadata);
        assert_eq!(
            serde_json::to_string(&a).expect("serialize A"),
            serde_json::to_string(&b).expect("serialize B"),
            "identical seed {seed} must produce byte-exact identical GeneratedFingerprint"
        );
    }

    // Also deterministic under explicit constraints.
    let c = GeneratorConstraints::default()
        .with_operating_systems(["macos"])
        .with_browsers(["firefox"])
        .with_locales(["de-DE"])
        .with_seed(987_654_321);
    let x = generator.generate(&c).expect("constrained A");
    let y = generator.generate(&c).expect("constrained B");
    assert_eq!(
        serde_json::to_string(&x).unwrap(),
        serde_json::to_string(&y).unwrap()
    );
}

#[test]
fn diversity_across_different_seeds() {
    let generator = FingerprintGenerator::default_bayesian();

    let mut os_set = HashSet::new();
    let mut browser_set = HashSet::new();
    let mut device_set = HashSet::new();
    let mut gpu_set = HashSet::new();
    let mut screen_set = HashSet::new();
    let mut locale_set = HashSet::new();
    let mut canvas_seeds = HashSet::new();
    let mut audio_seeds = HashSet::new();
    let mut schemes = HashSet::new();

    for seed in 1_u64..=200 {
        let fp = generator.generate_for_seed(seed).expect("sample");
        os_set.insert(fp.profile.os_name.clone());
        browser_set.insert(fp.profile.browser_name.clone());
        device_set.insert(fp.profile.device_class);
        gpu_set.insert(fp.profile.gpu_profile.unmasked_renderer.clone());
        screen_set.insert((fp.profile.screen_width, fp.profile.screen_height));
        locale_set.insert(fp.profile.language.clone());
        canvas_seeds.insert(fp.profile.canvas_seed);
        audio_seeds.insert(fp.profile.audio_seed);
        schemes.insert(fp.profile.prefers_color_scheme.clone());
    }

    assert!(
        os_set.len() == 5,
        "expected all 5 OS families in 200 samples, got {os_set:?}"
    );
    assert!(
        browser_set.len() == 3,
        "expected Chrome, Firefox, and Safari in 200 samples, got {browser_set:?}"
    );
    assert!(
        device_set.len() == 3,
        "expected Desktop, MobileAndroid, MobileIOS in 200 samples, got {device_set:?}"
    );
    assert!(
        gpu_set.len() >= 12,
        "expected >=12 distinct GPU renderers in 200 samples, got {}",
        gpu_set.len()
    );
    assert!(
        screen_set.len() >= 10,
        "expected >=10 distinct screen resolutions in 200 samples, got {}",
        screen_set.len()
    );
    assert!(
        locale_set.len() >= 8,
        "expected >=8 distinct locales in 200 samples, got {locale_set:?}"
    );
    assert_eq!(canvas_seeds.len(), 200, "canvas seeds should be unique");
    assert_eq!(audio_seeds.len(), 200, "audio seeds should be unique");
    assert_eq!(schemes.len(), 2, "expected both light and dark schemes");
}

#[test]
fn zero_cross_layer_contradictions_across_200_samples() {
    let generator = FingerprintGenerator::default_bayesian();

    for seed in 1_000_u64..1_200 {
        let fp = generator
            .generate_for_seed(seed)
            .unwrap_or_else(|e| panic!("seed {seed} failed to generate: {e}"));

        // 1. StealthProfile::validate() MUST pass 100%.
        fp.profile
            .validate()
            .unwrap_or_else(|e| panic!("seed {seed} failed StealthProfile::validate(): {e:?}"));

        // 2. Deep cross-layer validator MUST pass 100%.
        validate_cross_layer(&fp.profile)
            .unwrap_or_else(|e| panic!("seed {seed} failed validate_cross_layer(): {e:?}"));

        // 3. TLS connector construction must succeed for every generated profile.
        chrome_connector(&fp.profile)
            .unwrap_or_else(|e| panic!("seed {seed} failed TLS connector build: {e}"));

        // 4. HTTP header surface must agree with browser family, OS, and DeviceClass.
        let hdrs: HashMap<String, String> = nav_headers(&fp.profile, true).into_iter().collect();
        assert_eq!(
            hdrs.get("user-agent").map(String::as_str),
            Some(fp.profile.user_agent.as_str())
        );
        match fp.profile.browser_name.as_str() {
            "Chrome" => {
                let (expected_tls, expected_full) =
                    if fp.profile.device_class == DeviceClass::Desktop {
                        ("chrome_160", CHROME_DESKTOP_FULL_VERSION)
                    } else {
                        ("chrome_160_android", CHROME_ANDROID_FULL_VERSION)
                    };
                assert_eq!(fp.profile.tls_impersonate, expected_tls);
                assert_eq!(fp.profile.browser_version, expected_full);
                assert!(fp.profile.user_agent.contains("Chrome/160.0.0.0"));
                assert_eq!(
                    hdrs.get("sec-ch-ua").map(String::as_str),
                    Some(format_sec_ch_ua(CHROME_MAJOR).as_str())
                );
                assert_eq!(
                    hdrs.get("sec-ch-ua-full-version-list").map(String::as_str),
                    Some(format_sec_ch_ua_full_version_list(CHROME_MAJOR, expected_full).as_str())
                );
                let expected_mobile = if fp.profile.device_class == DeviceClass::Desktop {
                    "?0"
                } else {
                    "?1"
                };
                assert_eq!(
                    hdrs.get("sec-ch-ua-mobile").map(String::as_str),
                    Some(expected_mobile)
                );
                assert_eq!(
                    hdrs.get("sec-ch-ua-platform").map(String::as_str),
                    Some(format!("\"{}\"", fp.profile.os_name).as_str())
                );
                assert_eq!(
                    hdrs.get("sec-ch-ua-arch").map(String::as_str),
                    Some(format!("\"{}\"", fp.profile.cpu_architecture).as_str())
                );
            }
            "Firefox" => {
                assert!(
                    !hdrs.contains_key("sec-ch-ua"),
                    "Firefox profile must NOT emit sec-ch-ua"
                );
                assert!(
                    !hdrs.contains_key("priority"),
                    "Firefox profile must NOT emit priority"
                );
            }
            "Safari" => {
                assert!(
                    !hdrs.contains_key("sec-ch-ua"),
                    "Safari profile must NOT emit sec-ch-ua"
                );
                let enc = hdrs
                    .get("accept-encoding")
                    .map(String::as_str)
                    .unwrap_or("");
                assert!(
                    !enc.contains("zstd"),
                    "Safari iOS 18 must NOT advertise zstd (got '{enc}')"
                );
            }
            other => panic!("unexpected browser_name '{other}'"),
        }
    }
}

#[test]
fn constraint_filtering_windows_only() {
    let generator = FingerprintGenerator::default_bayesian();
    let mut gpu_families = HashSet::new();
    let mut platform_versions = HashSet::new();

    for seed in 1..=60 {
        let c = GeneratorConstraints::default()
            .with_operating_systems(["Windows"])
            .with_seed(seed);
        let fp = generator.generate(&c).expect("windows sample");
        assert_eq!(fp.profile.os_name, "Windows");
        assert_eq!(fp.profile.platform, "Win32");
        assert_eq!(fp.profile.device_class, DeviceClass::Desktop);
        assert_eq!(fp.profile.cpu_architecture, "x86");
        assert_eq!(fp.profile.screen_avail_top, 0);
        assert_eq!(fp.profile.max_touch_points, 0);
        assert!(fp.profile.user_agent.contains("Windows NT 10.0"));
        assert!(
            fp.profile
                .gpu_profile
                .unmasked_renderer
                .contains("Direct3D11")
        );
        gpu_families.insert(fp.metadata.gpu_family.clone());
        platform_versions.insert(fp.profile.platform_version.clone());
    }

    assert!(
        gpu_families.contains("nvidia")
            && gpu_families.contains("amd")
            && gpu_families.contains("intel"),
        "expected NVIDIA, AMD, and Intel Windows GPUs, got {gpu_families:?}"
    );
    assert!(
        platform_versions.contains("10.0.0") && platform_versions.contains("15.0.0"),
        "expected both Windows 10 (10.0.0) and Windows 11 (15.0.0), got {platform_versions:?}"
    );
}

#[test]
fn constraint_filtering_macos_only_covers_arm_and_intel() {
    let generator = FingerprintGenerator::default_bayesian();
    let mut archs = HashSet::new();
    let mut gpu_families = HashSet::new();

    for seed in 1..=60 {
        let c = GeneratorConstraints::default()
            .with_operating_systems(["macos"])
            .with_seed(seed);
        let fp = generator.generate(&c).expect("macos sample");
        assert_eq!(fp.profile.os_name, "macOS");
        assert_eq!(fp.profile.platform, "MacIntel");
        assert_eq!(fp.profile.device_class, DeviceClass::Desktop);
        assert_eq!(fp.profile.device_pixel_ratio, 2.0);
        assert_eq!(fp.profile.screen_avail_top, 25);
        assert_eq!(fp.profile.color_gamut, "p3");
        assert_eq!(fp.profile.max_touch_points, 0);
        assert!(fp.profile.gpu_profile.unmasked_renderer.contains("Metal"));

        if fp.profile.cpu_architecture == "arm" {
            assert!(fp.profile.gpu_profile.unmasked_renderer.contains("Apple M"));
            assert_eq!(fp.profile.audio_sample_rate, 48_000);
        } else {
            assert_eq!(fp.profile.cpu_architecture, "x86");
            assert!(!fp.profile.gpu_profile.unmasked_renderer.contains("Apple M"));
            assert_eq!(fp.profile.audio_sample_rate, 44_100);
        }

        archs.insert(fp.profile.cpu_architecture.clone());
        gpu_families.insert(fp.metadata.gpu_family.clone());
    }

    assert!(
        archs.contains("arm") && archs.contains("x86"),
        "expected both arm64 Apple Silicon and x86 Intel macOS samples, got {archs:?}"
    );
    assert!(
        gpu_families.contains("apple"),
        "expected Apple Metal GPUs, got {gpu_families:?}"
    );
}

#[test]
fn constraint_filtering_linux_only() {
    let generator = FingerprintGenerator::default_bayesian();
    let mut gpu_families = HashSet::new();

    for seed in 1..=50 {
        let c = GeneratorConstraints::default()
            .with_operating_systems(["linux"])
            .with_seed(seed);
        let fp = generator.generate(&c).expect("linux sample");
        assert_eq!(fp.profile.os_name, "Linux");
        assert_eq!(fp.profile.platform, "Linux x86_64");
        assert_eq!(fp.profile.platform_version, "");
        assert_eq!(fp.profile.cpu_architecture, "x86");
        assert_eq!(fp.profile.screen_avail_top, 0);
        assert!(!fp.profile.has_platform_authenticator);
        assert!(fp.profile.gpu_profile.unmasked_renderer.contains("OpenGL"));
        gpu_families.insert(fp.metadata.gpu_family.clone());
    }

    assert!(
        gpu_families.contains("intel")
            && gpu_families.contains("amd")
            && gpu_families.contains("nvidia"),
        "expected Intel/AMD/NVIDIA Linux GPUs, got {gpu_families:?}"
    );
}

#[test]
fn constraint_filtering_firefox_only() {
    let generator = FingerprintGenerator::default_bayesian();
    let mut os_seen = HashSet::new();

    for seed in 1..=50 {
        let c = GeneratorConstraints::default()
            .with_browsers(["firefox"])
            .with_seed(seed);
        let fp = generator.generate(&c).expect("firefox sample");
        assert_eq!(fp.profile.browser_name, "Firefox");
        assert_eq!(fp.profile.browser_version, "135.0");
        assert_eq!(fp.profile.tls_impersonate, "firefox_135");
        assert_eq!(fp.profile.vendor, "");
        assert_eq!(fp.profile.product_sub, "20100101");
        assert_eq!(fp.profile.webgl_vendor, "Mozilla");
        assert_eq!(fp.profile.webgl_renderer, "Mozilla");
        assert!(
            fp.profile
                .user_agent
                .contains("Gecko/20100101 Firefox/135.0")
        );
        assert_eq!(fp.profile.device_class, DeviceClass::Desktop);
        os_seen.insert(fp.profile.os_name.clone());
    }

    assert!(
        os_seen.contains("Windows") && os_seen.contains("macOS"),
        "expected Firefox across multiple desktop OSes, got {os_seen:?}"
    );
}

#[test]
fn constraint_filtering_android_only() {
    let generator = FingerprintGenerator::default_bayesian();
    let mut gpu_families = HashSet::new();
    let mut models = HashSet::new();

    for seed in 1..=50 {
        let c = GeneratorConstraints::default()
            .with_operating_systems(["android"])
            .with_seed(seed);
        let fp = generator.generate(&c).expect("android sample");
        assert_eq!(fp.profile.os_name, "Android");
        assert_eq!(fp.profile.browser_name, "Chrome");
        assert_eq!(fp.profile.browser_version, CHROME_ANDROID_FULL_VERSION);
        assert_eq!(fp.profile.device_class, DeviceClass::MobileAndroid);
        assert_eq!(fp.profile.tls_impersonate, "chrome_160_android");
        assert!(fp.profile.user_agent.contains("Chrome/160.0.0.0"));
        assert_eq!(fp.profile.max_touch_points, 5);
        assert_eq!(fp.profile.pointer_type, "coarse");
        assert_eq!(fp.profile.hover_capability, "none");
        assert_eq!(fp.profile.plugins_count, 0);
        assert!(!fp.profile.pdf_viewer_enabled);
        assert!(!fp.profile.ua_model.is_empty());
        assert!(fp.profile.user_agent.contains(&fp.profile.ua_model));
        assert!(fp.profile.user_agent.contains("Mobile Safari/537.36"));
        if seed == 1 {
            // Persisted legacy Android TLS labels remain valid under cross-layer checks.
            for legacy_tls in ["chrome_147_android", "chrome_148_android"] {
                let mut legacy = fp.profile.clone();
                legacy.tls_impersonate = legacy_tls.into();
                validate_cross_layer(&legacy).expect("legacy android tls stays valid");
            }
        }
        gpu_families.insert(fp.metadata.gpu_family.clone());
        models.insert(fp.profile.ua_model.clone());
    }

    assert!(
        gpu_families.contains("adreno") && gpu_families.contains("mali"),
        "expected both Adreno and Mali Android GPUs, got {gpu_families:?}"
    );
    assert!(
        models.len() >= 4,
        "expected diverse Android phone models, got {models:?}"
    );
}

#[test]
fn constraint_filtering_ios_only() {
    let generator = FingerprintGenerator::default_bayesian();
    let mut screens = HashSet::new();

    for seed in 1..=40 {
        let c = GeneratorConstraints::default()
            .with_operating_systems(["ios"])
            .with_seed(seed);
        let fp = generator.generate(&c).expect("ios sample");
        assert_eq!(fp.profile.os_name, "iOS");
        assert_eq!(fp.profile.browser_name, "Safari");
        assert_eq!(fp.profile.device_class, DeviceClass::MobileIOS);
        assert_eq!(fp.profile.tls_impersonate, "safari_18_ios");
        assert_eq!(fp.profile.platform, "iPhone");
        assert_eq!(fp.profile.max_touch_points, 5);
        assert_eq!(fp.profile.pointer_type, "coarse");
        assert_eq!(fp.profile.hover_capability, "none");
        assert_eq!(fp.profile.webgl_vendor, "Apple Inc.");
        assert_eq!(fp.profile.webgl_renderer, "Apple GPU");
        assert_eq!(fp.profile.color_gamut, "p3");
        assert_eq!(fp.profile.audio_sample_rate, 48_000);
        assert!(fp.profile.validate().is_ok());
        screens.insert((fp.profile.screen_width, fp.profile.screen_height));
    }

    assert!(
        screens.len() >= 3,
        "expected diverse iPhone screen dimensions, got {screens:?}"
    );
}

#[test]
fn constraint_filtering_locales_and_unsatisfiable_errors() {
    let generator = FingerprintGenerator::default_bayesian();

    // Exact locale constraint.
    let fp_jp = generator
        .generate(
            &GeneratorConstraints::default()
                .with_locales(["ja-JP"])
                .with_seed(11),
        )
        .expect("ja-JP");
    assert_eq!(fp_jp.profile.language, "ja-JP");
    assert_eq!(fp_jp.profile.timezone, "Asia/Tokyo");
    assert!(fp_jp.profile.languages.contains(&"ja-JP".to_string()));

    // Bare language prefix constraint ("en" -> en-US / en-GB / en-CA / en-AU).
    let mut en_variants = HashSet::new();
    for seed in 1..=40 {
        let fp = generator
            .generate(
                &GeneratorConstraints::default()
                    .with_locales(["en"])
                    .with_seed(seed),
            )
            .expect("en prefix");
        assert!(
            fp.profile.language.starts_with("en-"),
            "expected en-* locale, got {}",
            fp.profile.language
        );
        en_variants.insert(fp.profile.language);
    }
    assert!(en_variants.len() >= 2, "expected multiple en-* locales");

    // Unsatisfiable combinations must fail with UnsatisfiableConstraints.
    let impossible_cases = [
        GeneratorConstraints::default()
            .with_operating_systems(["ios"])
            .with_browsers(["firefox"]),
        GeneratorConstraints::default()
            .with_devices(["desktop"])
            .with_browsers(["safari"]),
        GeneratorConstraints::default()
            .with_devices(["mobile"])
            .with_operating_systems(["windows"]),
        GeneratorConstraints::default().with_operating_systems(["solaris"]),
        GeneratorConstraints::default().with_browsers(["netscape"]),
        GeneratorConstraints::default().with_devices(["smartfridge"]),
    ];
    for case in impossible_cases {
        let err = generator
            .generate(&case)
            .expect_err("impossible constraints must fail");
        assert!(
            matches!(err, GeneratorError::UnsatisfiableConstraints(_)),
            "expected UnsatisfiableConstraints for {case:?}, got {err:?}"
        );
    }
}

#[test]
fn loads_external_apify_veilus_bayesian_json_file() {
    // External Apify / veilus `fingerprint-network` compatible schema using
    // `nodes`, `parentNames`, `possibleValues`, `conditionalProbabilities`
    // with `deeper` + `skip`, and Apify `*STRINGIFIED*` object values.
    let apify_json = r#"{
        "nodes": [
            {
                "name": "*DEVICE",
                "parentNames": [],
                "possibleValues": ["desktop", "mobile"],
                "conditionalProbabilities": {
                    "desktop": 0.70,
                    "mobile": 0.30
                }
            },
            {
                "name": "*OPERATING_SYSTEM",
                "parentNames": ["*DEVICE"],
                "possibleValues": ["windows", "macos", "android", "ios"],
                "conditionalProbabilities": {
                    "deeper": {
                        "desktop": { "windows": 0.60, "macos": 0.40 },
                        "mobile": { "android": 0.65, "ios": 0.35 }
                    },
                    "skip": { "windows": 0.50, "macos": 0.30, "android": 0.20 }
                }
            },
            {
                "name": "*BROWSER",
                "parentNames": ["*DEVICE", "*OPERATING_SYSTEM"],
                "possibleValues": ["chrome", "firefox", "safari"],
                "conditionalProbabilities": {
                    "deeper": {
                        "desktop": {
                            "deeper": {
                                "windows": { "chrome": 0.75, "firefox": 0.25 },
                                "macos": { "chrome": 0.70, "firefox": 0.30 }
                            },
                            "skip": { "chrome": 1.0 }
                        },
                        "mobile": {
                            "deeper": {
                                "android": { "chrome": 1.0 },
                                "ios": { "safari": 1.0 }
                            },
                            "skip": { "chrome": 1.0 }
                        }
                    },
                    "skip": { "chrome": 1.0 }
                }
            },
            {
                "name": "screen",
                "parentNames": ["*OPERATING_SYSTEM"],
                "possibleValues": [
                    "*STRINGIFIED*{\"width\":1920,\"height\":1080,\"devicePixelRatio\":1}",
                    "*STRINGIFIED*{\"width\":1512,\"height\":982,\"devicePixelRatio\":2}",
                    "*STRINGIFIED*{\"width\":412,\"height\":915,\"devicePixelRatio\":2.625}",
                    "*STRINGIFIED*{\"width\":393,\"height\":852,\"devicePixelRatio\":3}"
                ],
                "conditionalProbabilities": {
                    "deeper": {
                        "windows": {
                            "*STRINGIFIED*{\"width\":1920,\"height\":1080,\"devicePixelRatio\":1}": 1.0
                        },
                        "macos": {
                            "*STRINGIFIED*{\"width\":1512,\"height\":982,\"devicePixelRatio\":2}": 1.0
                        },
                        "android": {
                            "*STRINGIFIED*{\"width\":412,\"height\":915,\"devicePixelRatio\":2.625}": 1.0
                        }
                    },
                    "skip": {
                        "*STRINGIFIED*{\"width\":393,\"height\":852,\"devicePixelRatio\":3}": 1.0
                    }
                }
            },
            {
                "name": "videoCard",
                "parentNames": ["*OPERATING_SYSTEM"],
                "possibleValues": [
                    "*STRINGIFIED*{\"vendor\":\"Google Inc. (NVIDIA)\",\"renderer\":\"ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 Direct3D11)\"}",
                    "*STRINGIFIED*{\"vendor\":\"Google Inc. (Apple)\",\"renderer\":\"ANGLE (Apple, Apple M2)\"}",
                    "*STRINGIFIED*{\"vendor\":\"Google Inc. (Qualcomm)\",\"renderer\":\"ANGLE (Qualcomm, Adreno (TM) 750)\"}",
                    "*STRINGIFIED*{\"vendor\":\"Apple Inc.\",\"renderer\":\"Apple GPU\"}"
                ],
                "conditionalProbabilities": {
                    "deeper": {
                        "windows": {
                            "*STRINGIFIED*{\"vendor\":\"Google Inc. (NVIDIA)\",\"renderer\":\"ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 Direct3D11)\"}": 1.0
                        },
                        "macos": {
                            "*STRINGIFIED*{\"vendor\":\"Google Inc. (Apple)\",\"renderer\":\"ANGLE (Apple, Apple M2)\"}": 1.0
                        },
                        "android": {
                            "*STRINGIFIED*{\"vendor\":\"Google Inc. (Qualcomm)\",\"renderer\":\"ANGLE (Qualcomm, Adreno (TM) 750)\"}": 1.0
                        }
                    },
                    "skip": {
                        "*STRINGIFIED*{\"vendor\":\"Apple Inc.\",\"renderer\":\"Apple GPU\"}": 1.0
                    }
                }
            },
            {
                "name": "Accept-Language",
                "parentNames": [],
                "possibleValues": ["en-US,en;q=0.9", "fr-FR,fr;q=0.9,en-US;q=0.8"],
                "conditionalProbabilities": {
                    "en-US,en;q=0.9": 0.6,
                    "fr-FR,fr;q=0.9,en-US;q=0.8": 0.4
                }
            }
        ]
    }"#;

    let tmp_path =
        std::env::temp_dir().join(format!("chromia_apify_net_{}.json", std::process::id()));
    std::fs::write(&tmp_path, apify_json).expect("write temp network JSON");

    let generator =
        FingerprintGenerator::from_network_file(&tmp_path).expect("load external JSON file");
    let _ = std::fs::remove_file(&tmp_path);

    // 1. Sample across 50 seeds and confirm 100% validation + cross-layer coherence.
    for seed in 1..=50 {
        let fp = generator
            .generate_for_seed(seed)
            .expect("external net sample");
        fp.profile.validate().expect("validate()");
        validate_cross_layer(&fp.profile).expect("validate_cross_layer()");
    }

    // 2. Verify explicit constraints work seamlessly on Apify `*OPERATING_SYSTEM` / `*BROWSER` / `Accept-Language`.
    let win_fp = generator
        .generate(
            &GeneratorConstraints::default()
                .with_operating_systems(["windows"])
                .with_browsers(["chrome"])
                .with_locales(["fr-FR"])
                .with_seed(77),
        )
        .expect("windows chrome fr-FR from external net");
    assert_eq!(win_fp.profile.os_name, "Windows");
    assert_eq!(win_fp.profile.browser_name, "Chrome");
    assert_eq!(win_fp.profile.language, "fr-FR");
    assert_eq!(win_fp.profile.timezone, "Europe/Paris");
    assert!(win_fp.profile.webgl_renderer.contains("RTX 4070"));

    // 3. Verify `ios` exercises `skip` fallback on `screen` and `videoCard` cleanly.
    let ios_fp = generator
        .generate(
            &GeneratorConstraints::default()
                .with_operating_systems(["ios"])
                .with_seed(88),
        )
        .expect("ios via skip fallback");
    assert_eq!(ios_fp.profile.os_name, "iOS");
    assert_eq!(ios_fp.profile.browser_name, "Safari");
    assert_eq!(ios_fp.profile.device_class, DeviceClass::MobileIOS);
    assert_eq!(ios_fp.profile.screen_width, 393);
    assert_eq!(ios_fp.profile.webgl_renderer, "Apple GPU");
}

#[test]
fn bundled_network_json_roundtrip_preserves_sampling() {
    let gen1 = FingerprintGenerator::default_bayesian();
    let json = gen1
        .network()
        .to_json_string()
        .expect("serialize bundled network");
    let net2 = BayesianNetwork::from_json_str(&json).expect("reload serialized network");
    let gen2 = FingerprintGenerator::from_network(net2, "roundtrip").expect("wrap");

    for seed in [5_u64, 99, 2026] {
        let s1 = gen1.network().sample(seed, &BTreeMap::new()).unwrap();
        let s2 = gen2.network().sample(seed, &BTreeMap::new()).unwrap();
        assert_eq!(s1, s2, "round-tripped network must sample identically");

        let fp1 = gen1.generate_for_seed(seed).unwrap();
        let fp2 = gen2.generate_for_seed(seed).unwrap();
        assert_eq!(fp1.profile.user_agent, fp2.profile.user_agent);
        assert_eq!(fp1.profile.webgl_renderer, fp2.profile.webgl_renderer);
        assert_eq!(fp1.profile.canvas_seed, fp2.profile.canvas_seed);
    }
}

#[test]
fn constraints_json_serde_matches_api_payload_shape() {
    let json = r#"{ "operating_systems": ["macos"], "browsers": ["chrome"], "seed": 42 }"#;
    let c: GeneratorConstraints = serde_json::from_str(json).expect("deserialize partial JSON");
    assert_eq!(c.operating_systems, vec!["macos"]);
    assert_eq!(c.browsers, vec!["chrome"]);
    assert!(c.devices.is_empty());
    assert!(c.locales.is_empty());
    assert_eq!(c.seed, Some(42));

    let generator = FingerprintGenerator::default_bayesian();
    let fp = generator
        .generate(&c)
        .expect("generate from JSON constraints");
    let serialized = serde_json::to_string(&fp).expect("serialize GeneratedFingerprint");
    let roundtrip: GeneratedFingerprint =
        serde_json::from_str(&serialized).expect("deserialize GeneratedFingerprint");
    assert_eq!(roundtrip.seed, 42);
    assert_eq!(roundtrip.profile.os_name, "macOS");
    assert_eq!(roundtrip.profile.browser_name, "Chrome");
}

#[test]
fn rejects_malformed_external_networks_gracefully() {
    // Malformed JSON
    assert!(FingerprintGenerator::from_network_json("{not valid").is_err());
    // Empty nodes
    assert!(FingerprintGenerator::from_network_json(r#"{"nodes":[]}"#).is_err());
    // Negative weight
    let neg = r#"{
        "nodes": [{
            "name": "os",
            "parentNames": [],
            "conditionalProbabilities": { "windows": -0.5, "macos": 1.5 }
        }]
    }"#;
    assert!(matches!(
        FingerprintGenerator::from_network_json(neg),
        Err(GeneratorError::InvalidNetwork(_))
    ));
    // Non-existent file
    assert!(matches!(
        FingerprintGenerator::from_network_file("/nonexistent/path/to/bayesian_network.json"),
        Err(GeneratorError::Io(_))
    ));
}

#[test]
fn mixed_device_and_os_constraints_work_without_false_rejection() {
    let generator = FingerprintGenerator::default_bayesian();

    // Mixed `devices: ["desktop", "mobile_android"]` + `operating_systems: ["windows"]`
    // must succeed with Windows desktop instead of intersecting against `{"android"}` alone.
    let fp = generator
        .generate(
            &GeneratorConstraints::default()
                .with_devices(["desktop", "mobile_android"])
                .with_operating_systems(["windows"])
                .with_seed(42),
        )
        .expect("desktop + mobile_android narrowed to windows must succeed");
    assert_eq!(fp.profile.os_name, "Windows");
    assert_eq!(fp.profile.device_class, DeviceClass::Desktop);

    // Mixed `devices: ["desktop", "mobile_android"]` without OS filter must allow
    // desktop OSes and Android while excluding iOS.
    for seed in 1..=40 {
        let fp = generator
            .generate(
                &GeneratorConstraints::default()
                    .with_devices(["desktop", "mobile_android"])
                    .with_seed(seed),
            )
            .expect("mixed desktop + mobile_android sample");
        assert_ne!(fp.profile.os_name, "iOS");
    }

    // Conflicting `devices: ["desktop", "mobile_android"]` + `operating_systems: ["ios"]`
    // must still fail cleanly.
    let err = generator
        .generate(
            &GeneratorConstraints::default()
                .with_devices(["desktop", "mobile_android"])
                .with_operating_systems(["ios"]),
        )
        .expect_err("ios conflicts with desktop + mobile_android");
    assert!(matches!(err, GeneratorError::UnsatisfiableConstraints(_)));
}

#[test]
fn overflowing_external_screen_dimensions_fall_back_safely() {
    // 2^32 + 1280 = 4294968576 would truncate to 1280 under `as u32`; with
    // `u32::try_from` it must be rejected and fall back to the default Windows screen.
    let json = r#"{
        "nodes": [
            { "name": "device", "parentNames": [], "conditionalProbabilities": { "desktop": 1.0 } },
            { "name": "os", "parentNames": [], "conditionalProbabilities": { "windows": 1.0 } },
            { "name": "browser", "parentNames": [], "conditionalProbabilities": { "chrome": 1.0 } },
            {
                "name": "screen",
                "parentNames": [],
                "conditionalProbabilities": {
                    "*STRINGIFIED*{\"width\":4294968576,\"height\":1080}": 1.0
                }
            }
        ]
    }"#;
    let generator = FingerprintGenerator::from_network_json(json).expect("valid network");
    let fp = generator.generate_for_seed(1).expect("falls back cleanly");
    assert_eq!(fp.profile.screen_width, 1920);
    assert_eq!(fp.profile.screen_height, 1080);

    // Persisted legacy desktop chrome_147 / chrome_148 profiles remain valid under cross-layer checks.
    for legacy_tls in ["chrome_147", "chrome_148"] {
        let mut legacy = fp.profile.clone();
        legacy.tls_impersonate = legacy_tls.into();
        legacy.browser_version = "148.0.7778.168".into();
        legacy.user_agent = legacy
            .user_agent
            .replace("Chrome/160.0.0.0", "Chrome/148.0.0.0");
        legacy.app_version = legacy.user_agent.strip_prefix("Mozilla/").unwrap().into();
        validate_cross_layer(&legacy).expect("legacy desktop chrome tls stays valid");
    }
}
