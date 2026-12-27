//! Structured browser environment profile configuration (`ProfileConfig`).
//!
//! Models the commercial fingerprint-browser invariant:
//! **"1 environment = 1 fixed fingerprint + persistent local state on disk"**.

use crate::profile_store::error::ProfileStoreError;
use crate::stealth::StealthProfile;
use chrono::Utc;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum allowed length of a profile identifier.
const MAX_PROFILE_ID_LEN: usize = 128;

/// Structured persistent browser environment profile.
///
/// Binds a stable unique `id`, a master fingerprint `seed`, a coherent
/// [`StealthProfile`] (UA, hardware concurrency, WebGL/GPU, canvas/audio seeds,
/// TLS impersonation, locale, timezone, screen dimensions, etc.), an optional
/// outbound proxy URL, and geo auto-calibration settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileConfig {
    /// Unique filesystem-safe profile identifier (UUID-like hex or slug).
    pub id: String,
    /// Human-readable display name for this environment.
    pub name: String,
    /// Master deterministic fingerprint seed bound to this environment.
    pub seed: u64,
    /// Full cross-layer browser fingerprint profile.
    pub fingerprint: StealthProfile,
    /// Default outbound proxy URL for this environment (e.g. `socks5://user:pass@host:1080`
    /// or `http://host:8080`).
    #[serde(default)]
    pub proxy: Option<String>,
    /// Whether to auto-align timezone and language to the proxy exit IP on launch.
    #[serde(default)]
    pub auto_calibrate_geo: bool,
    /// Optional operator notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Optional categorization tags (e.g. `["us-retail", "account-a"]`).
    #[serde(default)]
    pub tags: Vec<String>,
    /// RFC 3339 UTC creation timestamp.
    pub created_at: String,
    /// RFC 3339 UTC last-modified timestamp.
    pub updated_at: String,
}

impl ProfileConfig {
    /// Create a new [`ProfileConfig`] from an existing [`StealthProfile`].
    ///
    /// Generates a fresh UUID-v4-formatted ID, uses `fingerprint.canvas_seed` as
    /// the master `seed`, copies `fingerprint.proxy` as the default `proxy`, and
    /// sets `created_at`/`updated_at` to the current UTC timestamp.
    pub fn from_stealth_profile(name: impl Into<String>, fingerprint: StealthProfile) -> Self {
        let now = Utc::now().to_rfc3339();
        let seed = fingerprint.canvas_seed;
        let proxy = fingerprint.proxy.clone();
        Self {
            id: generate_profile_id(),
            name: name.into(),
            seed,
            fingerprint,
            proxy,
            auto_calibrate_geo: false,
            notes: None,
            tags: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
        }
    }

    /// Create a new [`ProfileConfig`] with an explicit master `seed` and
    /// pre-built [`StealthProfile`] (preserving the profile's existing canvas/audio seeds).
    pub fn with_seed(name: impl Into<String>, seed: u64, fingerprint: StealthProfile) -> Self {
        let now = Utc::now().to_rfc3339();
        let proxy = fingerprint.proxy.clone();
        Self {
            id: generate_profile_id(),
            name: name.into(),
            seed,
            fingerprint,
            proxy,
            auto_calibrate_geo: false,
            notes: None,
            tags: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
        }
    }

    /// Create a new [`ProfileConfig`] with a master `seed` and deterministically
    /// derive `fingerprint.canvas_seed` and `fingerprint.audio_seed` from it.
    pub fn with_derived_seeds(
        name: impl Into<String>,
        seed: u64,
        mut fingerprint: StealthProfile,
    ) -> Self {
        let (canvas_seed, audio_seed) = derive_sub_seeds(seed);
        fingerprint.canvas_seed = canvas_seed;
        fingerprint.audio_seed = audio_seed;
        Self::with_seed(name, seed, fingerprint)
    }

    /// Override the profile's unique ID (builder-style).
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// Set the default outbound proxy URL for this profile (builder-style).
    /// Also mirrors the proxy onto `self.fingerprint.proxy` for consistency.
    pub fn with_proxy(mut self, proxy: Option<String>) -> Self {
        self.fingerprint.proxy = proxy.clone();
        self.proxy = proxy;
        self
    }

    /// Configure whether launching this profile auto-calibrates geo/timezone/locale
    /// from the proxy exit IP (builder-style).
    pub fn with_auto_calibrate_geo(mut self, enabled: bool) -> Self {
        self.auto_calibrate_geo = enabled;
        self
    }

    /// Set operator notes (builder-style).
    pub fn with_notes(mut self, notes: Option<String>) -> Self {
        self.notes = notes;
        self
    }

    /// Set profile tags (builder-style).
    pub fn with_tags(mut self, tags: Vec<String>) -> Self {
        self.tags = tags;
        self
    }

    /// Update `updated_at` to the current UTC RFC 3339 timestamp.
    pub fn touch_updated_at(&mut self) {
        self.updated_at = Utc::now().to_rfc3339();
    }

    /// Resolve the effective proxy URL for this environment:
    /// explicit `self.proxy` takes precedence over `self.fingerprint.proxy`.
    pub fn effective_proxy(&self) -> Option<&str> {
        self.proxy
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.fingerprint
                    .proxy
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
    }

    /// Validate profile ID safety, metadata, proxy URL syntax, and the embedded
    /// [`StealthProfile::validate`] cross-layer invariants.
    pub fn validate(&self) -> Result<(), ProfileStoreError> {
        validate_profile_id(&self.id)?;

        if self.name.trim().is_empty() {
            return Err(ProfileStoreError::InvalidConfig(
                "profile name must not be empty".to_string(),
            ));
        }

        if let Some(proxy_str) = self.proxy.as_deref() {
            validate_proxy_url(proxy_str)?;
        }

        if let Some(fp_proxy) = self.fingerprint.proxy.as_deref() {
            validate_proxy_url(fp_proxy)?;
        }

        self.fingerprint
            .validate()
            .map_err(ProfileStoreError::InvalidFingerprint)?;

        Ok(())
    }
}

/// Generate a random UUID-v4-formatted profile identifier (`xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx`).
pub fn generate_profile_id() -> String {
    let mut rng = rand::rng();
    let mut bytes = [0u8; 16];
    rng.fill(&mut bytes);
    // RFC 4122 version 4 + variant 10xx
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Deterministically derive distinct `(canvas_seed, audio_seed)` values from a master `seed`.
pub fn derive_sub_seeds(master_seed: u64) -> (u64, u64) {
    let mut hasher = Sha256::new();
    hasher.update(b"browser_oxide:profile_seeds:v1:");
    hasher.update(master_seed.to_le_bytes());
    let digest = hasher.finalize();
    let canvas_seed = u64::from_le_bytes(digest[0..8].try_into().unwrap_or([0u8; 8]));
    let audio_seed = u64::from_le_bytes(digest[8..16].try_into().unwrap_or([0u8; 8]));
    (canvas_seed, audio_seed)
}

/// Validate that a profile ID is filesystem-safe and cannot escape the store root directory.
///
/// Accepts 1..=128 ASCII characters from `[A-Za-z0-9_-]`, starting with an ASCII
/// alphanumeric character. Rejects `.`, `..`, slashes, backslashes, NUL bytes,
/// whitespace, and non-ASCII characters.
pub fn validate_profile_id(id: &str) -> Result<(), ProfileStoreError> {
    if id.is_empty() || id.len() > MAX_PROFILE_ID_LEN {
        return Err(ProfileStoreError::InvalidProfileId(id.to_string()));
    }
    let bytes = id.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(ProfileStoreError::InvalidProfileId(id.to_string()));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
    {
        return Err(ProfileStoreError::InvalidProfileId(id.to_string()));
    }
    Ok(())
}

/// Validate an optional proxy URL string by delegating to
/// [`crate::net::proxy::ProxyConfig::parse`] so profile validation and runtime
/// proxy parsing enforce identical rules (scheme, host, port, and CRLF credential
/// injection checks).
fn validate_proxy_url(raw: &str) -> Result<(), ProfileStoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProfileStoreError::InvalidConfig(
            "proxy URL must not be empty when set".to_string(),
        ));
    }
    crate::net::proxy::ProxyConfig::parse(trimmed)
        .map(|_| ())
        .map_err(|e| ProfileStoreError::InvalidConfig(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stealth::presets;

    #[test]
    fn generated_ids_are_valid_and_unique() {
        let a = generate_profile_id();
        let b = generate_profile_id();
        assert_ne!(a, b);
        assert!(validate_profile_id(&a).is_ok());
        assert!(validate_profile_id(&b).is_ok());
        assert_eq!(a.len(), 36);
    }

    #[test]
    fn validate_profile_id_blocks_path_traversal() {
        for bad in [
            "",
            ".",
            "..",
            "../secret",
            "foo/bar",
            "foo\\bar",
            "/etc/passwd",
            "a..b",
            "-leading-dash",
            "_leading-underscore",
            "has space",
            "null\0byte",
            &"a".repeat(129),
        ] {
            assert!(
                validate_profile_id(bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
        for good in [
            "a",
            "profile-1",
            "env_US_01",
            "550e8400-e29b-41d4-a716-446655440000",
        ] {
            assert!(
                validate_profile_id(good).is_ok(),
                "expected '{good}' to be accepted"
            );
        }
    }

    #[test]
    fn profile_config_validates_fingerprint_and_proxy() {
        let fp = presets::chrome_148_windows();
        let cfg = ProfileConfig::with_derived_seeds("US Desktop", 42, fp)
            .with_proxy(Some("socks5://user:pass@127.0.0.1:1080".to_string()))
            .with_auto_calibrate_geo(true)
            .with_tags(vec!["us".to_string()]);
        assert!(cfg.validate().is_ok());
        assert_eq!(
            cfg.effective_proxy(),
            Some("socks5://user:pass@127.0.0.1:1080")
        );

        let bad_proxy = cfg
            .clone()
            .with_proxy(Some("ftp://bad.host:21".to_string()));
        assert!(bad_proxy.validate().is_err());

        let crlf_proxy = cfg.clone().with_proxy(Some(
            "http://user%0d%0aInjected:pass@127.0.0.1:8080".to_string(),
        ));
        assert!(
            matches!(
                crlf_proxy.validate(),
                Err(ProfileStoreError::InvalidConfig(_))
            ),
            "percent-encoded CRLF proxy credentials must be rejected"
        );

        let mut bad_fp = cfg.clone();
        bad_fp.fingerprint.cpu_cores = 0;
        assert!(matches!(
            bad_fp.validate(),
            Err(ProfileStoreError::InvalidFingerprint(_))
        ));
    }

    #[test]
    fn derived_seeds_are_deterministic_and_distinct() {
        let (c1, a1) = derive_sub_seeds(12345);
        let (c2, a2) = derive_sub_seeds(12345);
        let (c3, _) = derive_sub_seeds(12346);
        assert_eq!((c1, a1), (c2, a2));
        assert_ne!(c1, a1);
        assert_ne!(c1, c3);
    }
}
