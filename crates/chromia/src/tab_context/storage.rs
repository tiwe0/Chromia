//! Origin-keyed cross-tab `localStorage` (`L2`) and `IndexedDB` (`L3 → L4`)
//! stores backing [`super::SharedBrowserContext`].
//!
//! Strict lock-ordering contract:
//! - `SharedLocalStorageStore` owns lock `L2` (`RwLock`). Every operation
//!   acquires `L2`, mutates/clones pure-POD strings, and drops `L2` immediately.
//! - `SharedIdbStore` owns lock `L3` (`RwLock`) guarding origin → `Arc<Mutex<IdbState>>`
//!   (`L4`). `L3` is ALWAYS dropped before acquiring `L4`, and `L4` is never
//!   held across V8/JS execution or `.await`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use crate::js_runtime::webidl::indexeddb::{
    export_idb_state, import_idb_state, is_empty_idb_snapshot, IdbState,
};

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Result of attempting `localStorage.setItem(key, value)` against
/// [`SharedLocalStorageStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageSetOutcome {
    /// Entry was inserted or updated; carries the previous value (`None` if
    /// newly created) so callers can fan out a WHATWG `StorageEvent`.
    Changed { old_value: Option<String> },
    /// Key already mapped to the exact same value; WHATWG HTML §11.2.3
    /// requires no `StorageEvent`.
    Unchanged,
    /// Mutation would exceed `STORAGE_QUOTA_UNITS` (5 MiB UTF-16 code units).
    QuotaExceeded,
}

/// Thread-safe origin-keyed `localStorage` store (`L2`).
#[derive(Debug, Default)]
pub struct SharedLocalStorageStore {
    origins: RwLock<HashMap<String, HashMap<String, String>>>,
}

impl SharedLocalStorageStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self, origin: &str) -> usize {
        self.origins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(origin)
            .map_or(0, HashMap::len)
    }

    pub fn key_at(&self, origin: &str, index: usize) -> Option<String> {
        self.origins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(origin)
            .and_then(|m| m.keys().nth(index).cloned())
    }

    pub fn get_item(&self, origin: &str, key: &str) -> Option<String> {
        self.origins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(origin)
            .and_then(|m| m.get(key).cloned())
    }

    pub fn contains_key(&self, origin: &str, key: &str) -> bool {
        self.origins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(origin)
            .is_some_and(|m| m.contains_key(key))
    }

    pub fn keys(&self, origin: &str) -> Vec<String> {
        self.origins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(origin)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn snapshot_origin(&self, origin: &str) -> HashMap<String, String> {
        self.origins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(origin)
            .cloned()
            .unwrap_or_default()
    }

    pub fn replace_origin(&self, origin: &str, entries: HashMap<String, String>) {
        let mut guard = self.origins.write().unwrap_or_else(|e| e.into_inner());
        if entries.is_empty() {
            guard.remove(origin);
        } else {
            guard.insert(origin.to_string(), entries);
        }
    }

    pub fn set_item_checked(
        &self,
        origin: &str,
        key: String,
        value: String,
        quota_units: usize,
    ) -> StorageSetOutcome {
        let new_size = utf16_len(&key) + utf16_len(&value);
        let mut guard = self.origins.write().unwrap_or_else(|e| e.into_inner());
        let map = guard.entry(origin.to_string()).or_default();

        if map.get(&key).is_some_and(|existing| existing == &value) {
            return StorageSetOutcome::Unchanged;
        }

        let current_size: usize = map.iter().map(|(k, v)| utf16_len(k) + utf16_len(v)).sum();
        let old_size = map
            .get(&key)
            .map(|v| utf16_len(&key) + utf16_len(v))
            .unwrap_or(0);
        if current_size.saturating_sub(old_size) + new_size > quota_units {
            return StorageSetOutcome::QuotaExceeded;
        }

        let old_value = map.insert(key, value);
        StorageSetOutcome::Changed { old_value }
    }

    pub fn remove_item(&self, origin: &str, key: &str) -> Option<String> {
        let mut guard = self.origins.write().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_mut(origin)?;
        let removed = map.remove(key);
        if map.is_empty() {
            guard.remove(origin);
        }
        removed
    }

    pub fn clear(&self, origin: &str) -> bool {
        let mut guard = self.origins.write().unwrap_or_else(|e| e.into_inner());
        guard
            .remove(origin)
            .is_some_and(|removed| !removed.is_empty())
    }

    pub fn export_all(&self) -> HashMap<String, HashMap<String, String>> {
        self.origins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, m)| !m.is_empty())
            .map(|(o, m)| (o.clone(), m.clone()))
            .collect()
    }

    pub fn import_merge(&self, incoming: &HashMap<String, HashMap<String, String>>) {
        let mut guard = self.origins.write().unwrap_or_else(|e| e.into_inner());
        for (origin, kv) in incoming {
            if kv.is_empty() {
                guard.remove(origin);
            } else {
                guard.insert(origin.clone(), kv.clone());
            }
        }
    }
}

/// Thread-safe origin-keyed IndexedDB store (`L3 → L4`).
#[derive(Debug, Default)]
pub struct SharedIdbStore {
    origins: RwLock<HashMap<String, Arc<Mutex<IdbState>>>>,
}

impl SharedIdbStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return (or lazily create) the shared `Arc<Mutex<IdbState>>` for `origin`.
    /// Drops `L3` before returning so callers acquire `L4` without holding `L3`.
    pub fn for_origin(&self, origin: &str) -> Arc<Mutex<IdbState>> {
        {
            let guard = self.origins.read().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get(origin) {
                return Arc::clone(existing);
            }
        }
        let mut guard = self.origins.write().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            guard
                .entry(origin.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(IdbState::default()))),
        )
    }

    /// Export all non-empty origin IndexedDB snapshots without ever holding
    /// `L3` while locking any `L4`.
    pub fn export_all(&self) -> HashMap<String, serde_json::Value> {
        let handles: Vec<(String, Arc<Mutex<IdbState>>)> = {
            let guard = self.origins.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .map(|(o, arc)| (o.clone(), Arc::clone(arc)))
                .collect()
        };
        let mut out = HashMap::new();
        for (origin, arc) in handles {
            let snap = {
                let idb = arc.lock().unwrap_or_else(|e| e.into_inner());
                export_idb_state(&idb)
            };
            if !is_empty_idb_snapshot(&snap) {
                out.insert(origin, snap);
            }
        }
        out
    }

    /// Merge persisted origin IndexedDB snapshots into this store, immediately
    /// visible to all live tabs at matching origins.
    pub fn import_merge(
        &self,
        incoming: &HashMap<String, serde_json::Value>,
    ) -> Result<(), String> {
        for (origin, snap) in incoming {
            if is_empty_idb_snapshot(snap) {
                let existing = {
                    let mut guard = self.origins.write().unwrap_or_else(|e| e.into_inner());
                    guard.remove(origin)
                };
                if let Some(arc) = existing {
                    let mut idb = arc.lock().unwrap_or_else(|e| e.into_inner());
                    idb.clear();
                }
            } else {
                let arc = self.for_origin(origin);
                let mut idb = arc.lock().unwrap_or_else(|e| e.into_inner());
                import_idb_state(&mut idb, snap)?;
            }
        }
        Ok(())
    }
}
