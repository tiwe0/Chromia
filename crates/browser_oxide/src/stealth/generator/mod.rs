//! Probabilistic Bayesian browser fingerprint generator.
//!
//! Inspired by and JSON-schema-compatible with `veilus/fingerprint-generator`
//! and Apify's `fingerprint-generator` Bayesian network model. Samples realistic,
//! statistically correlated browser environments and enforces strict cross-layer
//! consistency across TLS/JA4, HTTP/2 & Sec-CH-UA client hints, User-Agent,
//! Navigator properties, WebGL/GPU profiles, screen geometry, and deterministic
//! canvas/audio seeds.
//!
//! # Example
//!
//! ```
//! use browser_oxide::stealth::generator::{FingerprintGenerator, GeneratorConstraints};
//!
//! let generator = FingerprintGenerator::default_bayesian();
//! let constraints = GeneratorConstraints::default()
//!     .with_operating_systems(["macos"])
//!     .with_browsers(["chrome"])
//!     .with_seed(42);
//!
//! let fp = generator.generate(&constraints).expect("valid fingerprint");
//! assert_eq!(fp.profile.os_name, "macOS");
//! assert_eq!(fp.profile.browser_name, "Chrome");
//! assert!(fp.profile.validate().is_ok());
//! ```

pub mod bayesian;
pub mod consistency;
pub mod dataset;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use bayesian::{BayesianNetwork, BayesianNode, ConditionalTable};
pub use consistency::validate_cross_layer;

use crate::stealth::profile::StealthProfile;

/// Errors returned by [`FingerprintGenerator`] and [`BayesianNetwork`].
#[derive(Debug, thiserror::Error)]
pub enum GeneratorError {
    /// Failed to read an external Bayesian network JSON file from disk.
    #[error("failed to read Bayesian network file: {0}")]
    Io(#[from] std::io::Error),
    /// Failed to parse or serialize a Bayesian network JSON payload.
    #[error("failed to parse Bayesian network JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The Bayesian network definition itself is structurally invalid (cycle,
    /// missing parent, negative/NaN weight, empty table).
    #[error("invalid Bayesian network definition: {0}")]
    InvalidNetwork(String),
    /// The requested [`GeneratorConstraints`] cannot be satisfied by the network
    /// or describe an impossible platform combination (e.g. Firefox on iOS).
    #[error("unsatisfiable fingerprint constraints: {0}")]
    UnsatisfiableConstraints(String),
    /// The resolved [`StealthProfile`] failed [`StealthProfile::validate`].
    #[error("generated profile failed StealthProfile::validate(): {}", .0.join("; "))]
    ProfileValidation(Vec<String>),
    /// The resolved [`StealthProfile`] failed cross-layer coherence checks.
    #[error("generated profile failed cross-layer consistency checks: {}", .0.join("; "))]
    ConsistencyViolation(Vec<String>),
}

/// Optional filter constraints passed to [`FingerprintGenerator::generate`].
///
/// Empty vectors mean "unconstrained" (sample freely from the Bayesian prior).
/// All string comparisons are case-insensitive and support common aliases
/// (e.g., `"win"` / `"Windows"`, `"mac"` / `"macOS"`, `"Chrome"` / `"chrome"`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratorConstraints {
    /// Allowed browser families (e.g. `["chrome"]`, `["firefox"]`, `["safari"]`).
    #[serde(default)]
    pub browsers: Vec<String>,
    /// Allowed operating systems (e.g. `["windows"]`, `["macos"]`, `["linux"]`, `["android"]`, `["ios"]`).
    #[serde(default)]
    pub operating_systems: Vec<String>,
    /// Allowed device classes (e.g. `["desktop"]`, `["mobile"]`).
    #[serde(default)]
    pub devices: Vec<String>,
    /// Allowed BCP-47 locales or language prefixes (e.g. `["en-US"]`, `["de-DE"]`, `["ja"]`).
    #[serde(default)]
    pub locales: Vec<String>,
    /// Optional deterministic master seed. When `Some(s)`, repeated calls with
    /// the same constraints reproduce the exact same [`StealthProfile`] and seeds.
    /// When `None`, a fresh random `u64` seed is generated and returned in
    /// [`GeneratedFingerprint::seed`].
    #[serde(default)]
    pub seed: Option<u64>,
}

impl GeneratorConstraints {
    /// Restrict generated browsers (e.g. `["chrome"]`, `["firefox"]`, `["safari"]`).
    pub fn with_browsers<I, S>(mut self, browsers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.browsers = browsers.into_iter().map(Into::into).collect();
        self
    }

    /// Restrict generated operating systems (e.g. `["windows", "macos"]`).
    pub fn with_operating_systems<I, S>(mut self, operating_systems: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.operating_systems = operating_systems.into_iter().map(Into::into).collect();
        self
    }

    /// Restrict generated device categories (e.g. `["desktop"]`, `["mobile"]`).
    pub fn with_devices<I, S>(mut self, devices: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.devices = devices.into_iter().map(Into::into).collect();
        self
    }

    /// Restrict generated locales (e.g. `["en-US"]`, `["ja-JP"]`, `["de"]`).
    pub fn with_locales<I, S>(mut self, locales: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.locales = locales.into_iter().map(Into::into).collect();
        self
    }

    /// Pin a deterministic master seed.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }
}

/// Diagnostic and provenance metadata accompanying a [`GeneratedFingerprint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerprintMetadata {
    /// Origin of the Bayesian network (`"bundled-bayesian-v1"`, file path, or `"custom-json"`).
    pub network_source: String,
    /// Exact raw node values sampled from the Bayesian network DAG.
    pub sampled_nodes: BTreeMap<String, String>,
    /// Resolved device category (`"desktop"` or `"mobile"`).
    pub device_category: String,
    /// Resolved browser family (`"chrome"`, `"firefox"`, or `"safari"`).
    pub browser_family: String,
    /// Resolved OS family (`"windows"`, `"macos"`, `"linux"`, `"android"`, or `"ios"`).
    pub os_family: String,
    /// Resolved GPU vendor/architecture family (`"nvidia"`, `"amd"`, `"intel"`, `"apple"`, `"adreno"`, `"mali"`).
    pub gpu_family: String,
}

/// A complete generated browser fingerprint ready to launch a `Page` or persist
/// into a `ProfileConfig`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratedFingerprint {
    /// Cross-layer-validated stealth profile (guaranteed to pass `StealthProfile::validate()`).
    pub profile: StealthProfile,
    /// Master deterministic seed used to generate this fingerprint.
    pub seed: u64,
    /// Bayesian sampling provenance and resolved platform metadata.
    pub metadata: FingerprintMetadata,
}

/// Internal representation of compiled per-node Bayesian constraints.
struct CompiledConstraints {
    node_constraints: BTreeMap<String, Vec<String>>,
    locale_override: Option<String>,
}

/// Probabilistic Bayesian browser fingerprint generator.
#[derive(Debug, Clone)]
pub struct FingerprintGenerator {
    network: BayesianNetwork,
    source: String,
}

impl FingerprintGenerator {
    /// Construct a generator backed by the bundled real-world Bayesian CPT dataset.
    pub fn default_bayesian() -> Self {
        Self {
            network: dataset::default_network(),
            source: dataset::BUNDLED_NETWORK_SOURCE.to_string(),
        }
    }

    /// Construct a generator from a pre-parsed [`BayesianNetwork`].
    pub fn from_network(
        network: BayesianNetwork,
        source: impl Into<String>,
    ) -> Result<Self, GeneratorError> {
        if network.is_empty() {
            return Err(GeneratorError::InvalidNetwork(
                "cannot construct generator from an empty Bayesian network".into(),
            ));
        }
        Ok(Self {
            network,
            source: source.into(),
        })
    }

    /// Construct a generator by parsing an external native or Apify/veilus
    /// Bayesian network JSON string.
    pub fn from_network_json(json: &str) -> Result<Self, GeneratorError> {
        let network = BayesianNetwork::from_json_str(json)?;
        Self::from_network(network, "custom-json")
    }

    /// Construct a generator by loading an external native or Apify/veilus
    /// Bayesian network JSON file from disk.
    pub fn from_network_file(path: impl AsRef<Path>) -> Result<Self, GeneratorError> {
        let path_ref = path.as_ref();
        let network = BayesianNetwork::from_file(path_ref)?;
        Self::from_network(network, path_ref.display().to_string())
    }

    /// Borrow the underlying [`BayesianNetwork`].
    pub fn network(&self) -> &BayesianNetwork {
        &self.network
    }

    /// Generate a coherent, cross-layer-validated browser fingerprint satisfying
    /// `constraints`.
    pub fn generate(
        &self,
        constraints: &GeneratorConstraints,
    ) -> Result<GeneratedFingerprint, GeneratorError> {
        let seed = constraints.seed.unwrap_or_else(rand::random::<u64>);
        let compiled = self.compile_constraints(constraints)?;
        let sampled = self.network.sample(seed, &compiled.node_constraints)?;
        let (profile, metadata) = consistency::resolve_profile(
            &sampled,
            seed,
            &self.source,
            compiled.locale_override.as_deref(),
        )?;

        // Verify resolved dimensions match explicit user constraints (important
        // when external networks omit e.g. a browser or OS node).
        verify_constraints_honored(constraints, &metadata)?;

        Ok(GeneratedFingerprint {
            profile,
            seed,
            metadata,
        })
    }

    /// Convenience helper: generate an unconstrained fingerprint pinned to `seed`.
    pub fn generate_for_seed(&self, seed: u64) -> Result<GeneratedFingerprint, GeneratorError> {
        self.generate(&GeneratorConstraints::default().with_seed(seed))
    }

    /// Translate high-level [`GeneratorConstraints`] into per-node allowlists
    /// matching whatever node naming convention the loaded [`BayesianNetwork`] uses
    /// (native names OR Apify/veilus `*DEVICE` / `*OPERATING_SYSTEM` / `*BROWSER`).
    fn compile_constraints(
        &self,
        constraints: &GeneratorConstraints,
    ) -> Result<CompiledConstraints, GeneratorError> {
        let mut node_constraints: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut implied_os_from_device: BTreeSet<&'static str> = BTreeSet::new();

        // 1. Device constraints.
        // Expand every requested device token into the union of OS families it
        // allows so mixed filters like `devices: ["desktop", "mobile_android"]`
        // + `operating_systems: ["windows"]` intersect cleanly without falsely
        // dropping desktop OSes.
        if !constraints.devices.is_empty() {
            let mut want_devices = BTreeSet::new();
            for raw in &constraints.devices {
                let lower = raw.trim().to_ascii_lowercase();
                match lower.as_str() {
                    "desktop" | "pc" | "laptop" => {
                        implied_os_from_device.extend(["windows", "macos", "linux"]);
                    }
                    "mobile" | "phone" | "smartphone" => {
                        implied_os_from_device.extend(["android", "ios"]);
                    }
                    "mobile_android" | "mobileandroid" => {
                        implied_os_from_device.insert("android");
                    }
                    "mobile_ios" | "mobileios" => {
                        implied_os_from_device.insert("ios");
                    }
                    _ => {}
                }
                let Some(canon) = consistency::canonical_device(raw) else {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "unrecognized device constraint '{raw}'"
                    )));
                };
                want_devices.insert(canon);
            }

            if let Some(node) = self.find_node(&["device", "*DEVICE", "deviceType"]) {
                let matched: Vec<String> = node
                    .possible_values
                    .iter()
                    .filter(|v| {
                        consistency::canonical_device(v).is_some_and(|c| want_devices.contains(c))
                    })
                    .cloned()
                    .collect();
                if matched.is_empty() {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "network node '{}' has no values matching devices {:?}",
                        node.name, constraints.devices
                    )));
                }
                node_constraints.insert(node.name.clone(), matched);
            }
        }

        // 2. Operating system constraints (merged with any mobile_android / mobile_ios device hint).
        let mut want_os: BTreeSet<&'static str> = BTreeSet::new();
        if !constraints.operating_systems.is_empty() {
            for raw in &constraints.operating_systems {
                let Some(canon) = consistency::canonical_os(raw) else {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "unrecognized operating_system constraint '{raw}'"
                    )));
                };
                want_os.insert(canon);
            }
            if !implied_os_from_device.is_empty() {
                want_os.retain(|os| implied_os_from_device.contains(os));
                if want_os.is_empty() {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "conflicting device {:?} and operating_systems {:?} constraints",
                        constraints.devices, constraints.operating_systems
                    )));
                }
            }
        } else {
            want_os = implied_os_from_device;
        }

        if !want_os.is_empty() {
            if let Some(node) = self.find_node(&["os", "*OPERATING_SYSTEM", "operatingSystem"]) {
                let matched: Vec<String> = node
                    .possible_values
                    .iter()
                    .filter(|v| consistency::canonical_os(v).is_some_and(|c| want_os.contains(c)))
                    .cloned()
                    .collect();
                if matched.is_empty() {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "network node '{}' has no values matching operating_systems {:?}",
                        node.name, constraints.operating_systems
                    )));
                }
                node_constraints.insert(node.name.clone(), matched);
            }
        }

        // 3. Browser constraints.
        if !constraints.browsers.is_empty() {
            let mut want_browsers = BTreeSet::new();
            for raw in &constraints.browsers {
                let Some(canon) = consistency::canonical_browser(raw) else {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "unrecognized browser constraint '{raw}'"
                    )));
                };
                want_browsers.insert(canon);
            }

            if let Some(node) = self.find_node(&["browser", "*BROWSER", "browserName"]) {
                let matched: Vec<String> = node
                    .possible_values
                    .iter()
                    .filter(|v| {
                        consistency::canonical_browser(v).is_some_and(|c| want_browsers.contains(c))
                    })
                    .cloned()
                    .collect();
                if matched.is_empty() {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "network node '{}' has no values matching browsers {:?}",
                        node.name, constraints.browsers
                    )));
                }
                node_constraints.insert(node.name.clone(), matched);
            }
        }

        // 4. Locale constraints.
        let mut locale_override: Option<String> = None;
        if !constraints.locales.is_empty() {
            if let Some(node) =
                self.find_node(&["locale", "language", "Accept-Language", "accept-language"])
            {
                let matched: Vec<String> = node
                    .possible_values
                    .iter()
                    .filter(|val| locale_matches_any(val, &constraints.locales))
                    .cloned()
                    .collect();
                if matched.is_empty() {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "network node '{}' has no values matching locales {:?}",
                        node.name, constraints.locales
                    )));
                }
                node_constraints.insert(node.name.clone(), matched);
            } else {
                // External network has no locale node: validate and pass through the first requested locale.
                let first = &constraints.locales[0];
                let Some(spec) = dataset::locale_spec(first) else {
                    return Err(GeneratorError::UnsatisfiableConstraints(format!(
                        "unsupported locale constraint '{first}'"
                    )));
                };
                locale_override = Some(spec.language.to_string());
            }
        }

        Ok(CompiledConstraints {
            node_constraints,
            locale_override,
        })
    }

    fn find_node(&self, candidates: &[&str]) -> Option<&BayesianNode> {
        for &name in candidates {
            if let Some(node) = self.network.node(name) {
                return Some(node);
            }
        }
        None
    }
}

impl Default for FingerprintGenerator {
    fn default() -> Self {
        Self::default_bayesian()
    }
}

fn locale_matches_any(node_value: &str, requested: &[String]) -> bool {
    let primary = node_value
        .split(',')
        .next()
        .unwrap_or(node_value)
        .split(';')
        .next()
        .unwrap_or(node_value)
        .trim();
    let primary_lang = primary.split(['-', '_']).next().unwrap_or(primary);

    requested.iter().any(|req| {
        let r = req.trim();
        if r.is_empty() {
            return false;
        }
        primary.eq_ignore_ascii_case(r)
            || (!r.contains(['-', '_']) && primary_lang.eq_ignore_ascii_case(r))
    })
}

fn device_constraint_matches(raw: &str, device_category: &str, os_family: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "mobile_android" | "mobileandroid" => device_category == "mobile" && os_family == "android",
        "mobile_ios" | "mobileios" => device_category == "mobile" && os_family == "ios",
        _ => consistency::canonical_device(raw).is_some_and(|d| d == device_category),
    }
}

fn verify_constraints_honored(
    constraints: &GeneratorConstraints,
    metadata: &FingerprintMetadata,
) -> Result<(), GeneratorError> {
    if !constraints.devices.is_empty() {
        let ok = constraints
            .devices
            .iter()
            .any(|d| device_constraint_matches(d, &metadata.device_category, &metadata.os_family));
        if !ok {
            return Err(GeneratorError::UnsatisfiableConstraints(format!(
                "resolved device '{}' / OS '{}' does not satisfy {:?}",
                metadata.device_category, metadata.os_family, constraints.devices
            )));
        }
    }
    if !constraints.operating_systems.is_empty() {
        let ok = constraints
            .operating_systems
            .iter()
            .filter_map(|o| consistency::canonical_os(o))
            .any(|o| o == metadata.os_family);
        if !ok {
            return Err(GeneratorError::UnsatisfiableConstraints(format!(
                "resolved OS '{}' does not satisfy {:?}",
                metadata.os_family, constraints.operating_systems
            )));
        }
    }
    if !constraints.browsers.is_empty() {
        let ok = constraints
            .browsers
            .iter()
            .filter_map(|b| consistency::canonical_browser(b))
            .any(|b| b == metadata.browser_family);
        if !ok {
            return Err(GeneratorError::UnsatisfiableConstraints(format!(
                "resolved browser '{}' does not satisfy {:?}",
                metadata.browser_family, constraints.browsers
            )));
        }
    }
    Ok(())
}
