//! Persistent browser environment state (`PersistedState`) and exportable
//! single-file bundle (`ProfileBundle`).

use crate::net::cookies::PersistedCookie;
use crate::profile_store::config::ProfileConfig;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Current schema version for [`ProfileBundle`] JSON exports.
pub const PROFILE_BUNDLE_VERSION: u32 = 1;

/// Complete local state persisted for a single browser environment.
///
/// Captures HTTP/JS cookies across all domains plus origin-scoped
/// `localStorage` and `IndexedDB` snapshots so a profile can be stopped,
/// serialized to disk, and relaunched in a fresh V8 isolate with full session
/// continuity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersistedState {
    /// Cookies across all domains (both `Set-Cookie` and `document.cookie`).
    #[serde(default)]
    pub cookies: Vec<PersistedCookie>,
    /// Per-origin `localStorage` entries: `origin -> (key -> value)`.
    ///
    /// Origins use W3C ASCII serialization (e.g. `"https://example.com"`,
    /// `"http://127.0.0.1:8080"`).
    #[serde(default)]
    pub local_storage: HashMap<String, HashMap<String, String>>,
    /// Per-origin serialized `IndexedDB` snapshot JSON: `origin -> snapshot`.
    #[serde(default)]
    pub indexed_db: HashMap<String, serde_json::Value>,
}

impl PersistedState {
    /// Returns `true` when there are no cookies, no `localStorage` entries, and
    /// no non-empty `IndexedDB` snapshots.
    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
            && self.local_storage.values().all(|m| m.is_empty())
            && self.indexed_db.values().all(is_empty_idb_snapshot)
    }

    /// Return the `localStorage` map for `origin`, if present.
    pub fn local_storage_for(&self, origin: &str) -> Option<&HashMap<String, String>> {
        self.local_storage.get(origin)
    }

    /// Return the `IndexedDB` snapshot JSON for `origin`, if present.
    pub fn indexed_db_for(&self, origin: &str) -> Option<&serde_json::Value> {
        self.indexed_db.get(origin)
    }
}

/// Returns `true` when an IndexedDB snapshot JSON represents zero databases.
pub(crate) fn is_empty_idb_snapshot(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::Null => true,
        serde_json::Value::Object(map) => match map.get("databases") {
            Some(serde_json::Value::Array(arr)) => arr.is_empty(),
            None => map.is_empty(),
            _ => false,
        },
        _ => false,
    }
}

/// Extract the canonical W3C origin string (`scheme://host[:port]`) for a URL.
///
/// Returns `None` for invalid URLs or opaque origins (`about:blank`, `data:`, etc.).
pub fn origin_key(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" || origin.is_empty() {
        None
    } else {
        Some(origin)
    }
}

/// Self-contained JSON bundle combining a [`ProfileConfig`] and its
/// [`PersistedState`] for backup, transfer, or cloning across machines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileBundle {
    /// Bundle schema version (currently [`PROFILE_BUNDLE_VERSION`]).
    #[serde(default = "default_bundle_version")]
    pub version: u32,
    /// RFC 3339 UTC timestamp when the bundle was exported.
    pub exported_at: String,
    /// The environment's fixed fingerprint and metadata configuration.
    pub profile: ProfileConfig,
    /// The environment's cookies, `localStorage`, and `IndexedDB` state.
    #[serde(default)]
    pub state: PersistedState,
}

fn default_bundle_version() -> u32 {
    PROFILE_BUNDLE_VERSION
}

impl ProfileBundle {
    /// Build a new bundle from a profile config and persisted state.
    pub fn new(profile: ProfileConfig, state: PersistedState) -> Self {
        Self {
            version: PROFILE_BUNDLE_VERSION,
            exported_at: Utc::now().to_rfc3339(),
            profile,
            state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_key_extracts_standard_origins_and_skips_opaque() {
        assert_eq!(
            origin_key("https://example.com/a/b?q=1").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            origin_key("http://127.0.0.1:8080/login").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            origin_key("https://example.com:443/").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(origin_key("about:blank"), None);
        assert_eq!(origin_key("data:text/html,hi"), None);
        assert_eq!(origin_key("not a url"), None);
    }

    #[test]
    fn persisted_state_is_empty_checks_all_buckets() {
        let mut st = PersistedState::default();
        assert!(st.is_empty());

        st.indexed_db.insert(
            "https://example.com".to_string(),
            serde_json::json!({"version": 1, "databases": []}),
        );
        assert!(st.is_empty());

        st.local_storage.insert(
            "https://example.com".to_string(),
            HashMap::from([("k".to_string(), "v".to_string())]),
        );
        assert!(!st.is_empty());
    }
}
