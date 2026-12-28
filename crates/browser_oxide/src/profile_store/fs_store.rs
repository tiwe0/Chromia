//! Filesystem-backed profile store (`FsProfileStore`) and storage backend trait.
//!
//! Layout on disk under `<root_dir>/<profile_id>/`:
//! - `profile.json`       — [`ProfileConfig`]
//! - `cookies.json`       — `Vec<PersistedCookie>`
//! - `local_storage.json` — `HashMap<String, HashMap<String, String>>`
//! - `indexed_db.json`    — `HashMap<String, serde_json::Value>`
//!
//! Every file write is atomic (write to a unique sibling temp file + `fs::rename`)
//! so mid-write crashes never leave truncated or half-written JSON on disk.

use crate::net::cookies::PersistedCookie;
use crate::profile_store::config::{validate_profile_id, ProfileConfig};
use crate::profile_store::error::ProfileStoreError;
use crate::profile_store::state::{PersistedState, ProfileBundle};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

const PROFILE_FILE: &str = "profile.json";
const COOKIES_FILE: &str = "cookies.json";
const LOCAL_STORAGE_FILE: &str = "local_storage.json";
const INDEXED_DB_FILE: &str = "indexed_db.json";

/// Monotonic counter used to generate collision-free sibling temp filenames for atomic writes.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Abstract storage backend for browser environment profiles and persisted state.
pub trait ProfileStorageBackend: Send + Sync {
    /// Persist a new profile configuration. Fails with [`ProfileStoreError::AlreadyExists`]
    /// if a profile with the same ID already exists.
    fn create(&self, config: &ProfileConfig) -> Result<ProfileConfig, ProfileStoreError>;

    /// Load a profile configuration by ID.
    fn get(&self, id: &str) -> Result<ProfileConfig, ProfileStoreError>;

    /// Update an existing profile configuration (updating its `updated_at` timestamp).
    fn update(&self, config: &ProfileConfig) -> Result<ProfileConfig, ProfileStoreError>;

    /// List all stored profile configurations sorted by `created_at`, then `id`.
    fn list(&self) -> Result<Vec<ProfileConfig>, ProfileStoreError>;

    /// Permanently delete a profile and its entire isolated state directory.
    fn delete(&self, id: &str) -> Result<(), ProfileStoreError>;

    /// Check whether a profile with the given ID exists.
    fn exists(&self, id: &str) -> Result<bool, ProfileStoreError>;

    /// Load the persisted browser state (cookies, `localStorage`, `IndexedDB`) for `id`.
    fn load_state(&self, id: &str) -> Result<PersistedState, ProfileStoreError>;

    /// Atomically save the persisted browser state for `id`.
    fn save_state(&self, id: &str, state: &PersistedState) -> Result<(), ProfileStoreError>;

    /// Export a profile configuration together with its persisted state as a single bundle.
    fn export_bundle(&self, id: &str) -> Result<ProfileBundle, ProfileStoreError>;

    /// Import a [`ProfileBundle`] (both config and state).
    /// When `overwrite` is `false`, fails with [`ProfileStoreError::AlreadyExists`] if the
    /// bundle's profile ID already exists.
    fn import_bundle(
        &self,
        bundle: &ProfileBundle,
        overwrite: bool,
    ) -> Result<ProfileConfig, ProfileStoreError>;
}

/// Default local-filesystem [`ProfileStorageBackend`] implementation.
///
/// Stores each profile in its own isolated subdirectory `<root_dir>/<profile_id>/`.
/// Thread-safe (`Clone + Send + Sync`) and crash-safe via atomic sibling-temp renames.
#[derive(Debug, Clone)]
pub struct FsProfileStore {
    root_dir: PathBuf,
    lock: Arc<RwLock<()>>,
}

impl FsProfileStore {
    /// Open (or create) a profile store rooted at `root_dir`.
    pub fn open(root_dir: impl AsRef<Path>) -> Result<Self, ProfileStoreError> {
        let root = root_dir.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        Ok(Self {
            root_dir: root,
            lock: Arc::new(RwLock::new(())),
        })
    }

    /// Root directory where profile subdirectories are stored.
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Return the isolated directory path for a validated profile ID.
    pub fn profile_dir(&self, id: &str) -> Result<PathBuf, ProfileStoreError> {
        validate_profile_id(id)?;
        Ok(self.root_dir.join(id))
    }

    // Inherent forwarding methods so callers don't need to import `ProfileStorageBackend`.

    /// See [`ProfileStorageBackend::create`].
    pub fn create(&self, config: &ProfileConfig) -> Result<ProfileConfig, ProfileStoreError> {
        <Self as ProfileStorageBackend>::create(self, config)
    }

    /// See [`ProfileStorageBackend::get`].
    pub fn get(&self, id: &str) -> Result<ProfileConfig, ProfileStoreError> {
        <Self as ProfileStorageBackend>::get(self, id)
    }

    /// See [`ProfileStorageBackend::update`].
    pub fn update(&self, config: &ProfileConfig) -> Result<ProfileConfig, ProfileStoreError> {
        <Self as ProfileStorageBackend>::update(self, config)
    }

    /// Atomically load, mutate, validate, and persist a profile configuration
    /// while holding the store's write lock across the entire read-modify-write
    /// cycle so concurrent updates cannot clobber each other.
    ///
    /// Preserves the stored `created_at` timestamp, forbids changing `config.id`,
    /// bumps `updated_at`, runs [`ProfileConfig::validate`], and writes
    /// `profile.json` atomically. If `f` or `validate` returns an error, the file
    /// on disk is left untouched.
    pub fn update_with<F>(&self, id: &str, f: F) -> Result<ProfileConfig, ProfileStoreError>
    where
        F: FnOnce(&mut ProfileConfig) -> Result<(), ProfileStoreError>,
    {
        let dir = self.profile_dir(id)?;
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
        let profile_path = dir.join(PROFILE_FILE);
        if !profile_path.exists() {
            return Err(ProfileStoreError::NotFound(id.to_string()));
        }

        let mut config: ProfileConfig = read_json(&profile_path)?;
        let original_id = config.id.clone();
        let original_created_at = config.created_at.clone();

        f(&mut config)?;

        if config.id != original_id {
            return Err(ProfileStoreError::InvalidConfig(format!(
                "profile id cannot be changed during update ('{original_id}' -> '{}')",
                config.id
            )));
        }

        config.created_at = original_created_at;
        config.touch_updated_at();
        config.validate()?;
        atomic_write_json(&profile_path, &config)?;
        Ok(config)
    }

    /// See [`ProfileStorageBackend::list`].
    pub fn list(&self) -> Result<Vec<ProfileConfig>, ProfileStoreError> {
        <Self as ProfileStorageBackend>::list(self)
    }

    /// See [`ProfileStorageBackend::delete`].
    pub fn delete(&self, id: &str) -> Result<(), ProfileStoreError> {
        <Self as ProfileStorageBackend>::delete(self, id)
    }

    /// See [`ProfileStorageBackend::exists`].
    pub fn exists(&self, id: &str) -> Result<bool, ProfileStoreError> {
        <Self as ProfileStorageBackend>::exists(self, id)
    }

    /// See [`ProfileStorageBackend::load_state`].
    pub fn load_state(&self, id: &str) -> Result<PersistedState, ProfileStoreError> {
        <Self as ProfileStorageBackend>::load_state(self, id)
    }

    /// See [`ProfileStorageBackend::save_state`].
    pub fn save_state(&self, id: &str, state: &PersistedState) -> Result<(), ProfileStoreError> {
        <Self as ProfileStorageBackend>::save_state(self, id, state)
    }

    /// See [`ProfileStorageBackend::export_bundle`].
    pub fn export_bundle(&self, id: &str) -> Result<ProfileBundle, ProfileStoreError> {
        <Self as ProfileStorageBackend>::export_bundle(self, id)
    }

    /// See [`ProfileStorageBackend::import_bundle`].
    pub fn import_bundle(
        &self,
        bundle: &ProfileBundle,
        overwrite: bool,
    ) -> Result<ProfileConfig, ProfileStoreError> {
        <Self as ProfileStorageBackend>::import_bundle(self, bundle, overwrite)
    }

    fn read_state_unlocked(&self, dir: &Path) -> Result<PersistedState, ProfileStoreError> {
        let cookies: Vec<PersistedCookie> = read_json_or_default(&dir.join(COOKIES_FILE))?;
        let local_storage: HashMap<String, HashMap<String, String>> =
            read_json_or_default(&dir.join(LOCAL_STORAGE_FILE))?;
        let indexed_db: HashMap<String, serde_json::Value> =
            read_json_or_default(&dir.join(INDEXED_DB_FILE))?;
        Ok(PersistedState {
            cookies,
            local_storage,
            indexed_db,
        })
    }

    fn write_state_unlocked(
        &self,
        dir: &Path,
        state: &PersistedState,
    ) -> Result<(), ProfileStoreError> {
        atomic_write_json(&dir.join(COOKIES_FILE), &state.cookies)?;
        atomic_write_json(&dir.join(LOCAL_STORAGE_FILE), &state.local_storage)?;
        atomic_write_json(&dir.join(INDEXED_DB_FILE), &state.indexed_db)?;
        Ok(())
    }
}

impl ProfileStorageBackend for FsProfileStore {
    fn create(&self, config: &ProfileConfig) -> Result<ProfileConfig, ProfileStoreError> {
        config.validate()?;
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
        let dir = self.profile_dir(&config.id)?;
        let profile_path = dir.join(PROFILE_FILE);
        if profile_path.exists() {
            return Err(ProfileStoreError::AlreadyExists(config.id.clone()));
        }

        fs::create_dir_all(&dir)?;
        atomic_write_json(&profile_path, config)?;
        // Initialize empty state files so directory layout is always complete.
        let empty = PersistedState::default();
        self.write_state_unlocked(&dir, &empty)?;
        Ok(config.clone())
    }

    fn get(&self, id: &str) -> Result<ProfileConfig, ProfileStoreError> {
        let dir = self.profile_dir(id)?;
        let _guard = self.lock.read().unwrap_or_else(|e| e.into_inner());
        let profile_path = dir.join(PROFILE_FILE);
        if !profile_path.exists() {
            return Err(ProfileStoreError::NotFound(id.to_string()));
        }
        read_json(&profile_path)
    }

    fn update(&self, config: &ProfileConfig) -> Result<ProfileConfig, ProfileStoreError> {
        config.validate()?;
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
        let dir = self.profile_dir(&config.id)?;
        let profile_path = dir.join(PROFILE_FILE);
        if !profile_path.exists() {
            return Err(ProfileStoreError::NotFound(config.id.clone()));
        }

        let existing: ProfileConfig = read_json(&profile_path)?;
        let mut updated = config.clone();
        // Preserve original created_at while bumping updated_at.
        updated.created_at = existing.created_at;
        updated.touch_updated_at();
        atomic_write_json(&profile_path, &updated)?;
        Ok(updated)
    }

    fn list(&self) -> Result<Vec<ProfileConfig>, ProfileStoreError> {
        let _guard = self.lock.read().unwrap_or_else(|e| e.into_inner());
        if !self.root_dir.exists() {
            return Ok(Vec::new());
        }

        let mut profiles = Vec::new();
        for entry in fs::read_dir(&self.root_dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let profile_path = path.join(PROFILE_FILE);
            if !profile_path.exists() {
                continue;
            }
            let cfg: ProfileConfig = read_json(&profile_path)?;
            profiles.push(cfg);
        }

        profiles.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(profiles)
    }

    fn delete(&self, id: &str) -> Result<(), ProfileStoreError> {
        let dir = self.profile_dir(id)?;
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
        if !dir.join(PROFILE_FILE).exists() {
            return Err(ProfileStoreError::NotFound(id.to_string()));
        }
        fs::remove_dir_all(&dir)?;
        Ok(())
    }

    fn exists(&self, id: &str) -> Result<bool, ProfileStoreError> {
        let dir = self.profile_dir(id)?;
        let _guard = self.lock.read().unwrap_or_else(|e| e.into_inner());
        Ok(dir.join(PROFILE_FILE).exists())
    }

    fn load_state(&self, id: &str) -> Result<PersistedState, ProfileStoreError> {
        let dir = self.profile_dir(id)?;
        let _guard = self.lock.read().unwrap_or_else(|e| e.into_inner());
        if !dir.join(PROFILE_FILE).exists() {
            return Err(ProfileStoreError::NotFound(id.to_string()));
        }
        self.read_state_unlocked(&dir)
    }

    fn save_state(&self, id: &str, state: &PersistedState) -> Result<(), ProfileStoreError> {
        let dir = self.profile_dir(id)?;
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
        if !dir.join(PROFILE_FILE).exists() {
            return Err(ProfileStoreError::NotFound(id.to_string()));
        }
        self.write_state_unlocked(&dir, state)
    }

    fn export_bundle(&self, id: &str) -> Result<ProfileBundle, ProfileStoreError> {
        let dir = self.profile_dir(id)?;
        let _guard = self.lock.read().unwrap_or_else(|e| e.into_inner());
        let profile_path = dir.join(PROFILE_FILE);
        if !profile_path.exists() {
            return Err(ProfileStoreError::NotFound(id.to_string()));
        }
        let profile: ProfileConfig = read_json(&profile_path)?;
        let state = self.read_state_unlocked(&dir)?;
        Ok(ProfileBundle::new(profile, state))
    }

    fn import_bundle(
        &self,
        bundle: &ProfileBundle,
        overwrite: bool,
    ) -> Result<ProfileConfig, ProfileStoreError> {
        bundle.profile.validate()?;
        let _guard = self.lock.write().unwrap_or_else(|e| e.into_inner());
        let dir = self.profile_dir(&bundle.profile.id)?;
        let profile_path = dir.join(PROFILE_FILE);
        if profile_path.exists() && !overwrite {
            return Err(ProfileStoreError::AlreadyExists(bundle.profile.id.clone()));
        }

        fs::create_dir_all(&dir)?;
        let mut config = bundle.profile.clone();
        if profile_path.exists() {
            config.touch_updated_at();
        }
        atomic_write_json(&profile_path, &config)?;
        self.write_state_unlocked(&dir, &bundle.state)?;
        Ok(config)
    }
}

/// Atomically serialize `value` as pretty JSON into `path` by writing to a unique
/// sibling temporary file in the same directory, syncing, and renaming into place.
fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), ProfileStoreError> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("target path has no parent directory: {}", path.display()),
        )
    })?;
    fs::create_dir_all(parent)?;

    let bytes = serde_json::to_vec_pretty(value)?;
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(ProfileStoreError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ProfileStoreError::Io(err));
    }
    Ok(())
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, ProfileStoreError> {
    let bytes = fs::read(path)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn read_json_or_default<T: DeserializeOwned + Default>(
    path: &Path,
) -> Result<T, ProfileStoreError> {
    if !path.exists() {
        return Ok(T::default());
    }
    read_json(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stealth::presets;

    fn temp_store_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "browser_oxide_profile_store_unit_{label}_{}_{}",
            std::process::id(),
            TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn crud_and_path_traversal_rejection() {
        let dir = temp_store_dir("crud");
        let store = FsProfileStore::open(&dir).unwrap();

        let fp = presets::chrome_160_windows();
        let cfg = ProfileConfig::with_derived_seeds("Profile Alpha", 99, fp)
            .with_id("alpha-01")
            .with_proxy(Some("http://127.0.0.1:8080".to_string()));

        let created = store.create(&cfg).unwrap();
        assert_eq!(created.id, "alpha-01");
        assert!(store.exists("alpha-01").unwrap());
        assert!(matches!(
            store.create(&cfg),
            Err(ProfileStoreError::AlreadyExists(_))
        ));

        let loaded = store.get("alpha-01").unwrap();
        assert_eq!(loaded.name, "Profile Alpha");
        assert_eq!(loaded.seed, 99);

        let mut mod_cfg = loaded.clone();
        mod_cfg.name = "Profile Alpha Renamed".to_string();
        let updated = store.update(&mod_cfg).unwrap();
        assert_eq!(updated.name, "Profile Alpha Renamed");
        assert_eq!(updated.created_at, created.created_at);

        let list = store.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "alpha-01");

        // Path traversal must be rejected on every store method.
        assert!(matches!(
            store.get("../etc"),
            Err(ProfileStoreError::InvalidProfileId(_))
        ));
        assert!(matches!(
            store.delete("../etc"),
            Err(ProfileStoreError::InvalidProfileId(_))
        ));
        assert!(matches!(
            store.load_state("a/b"),
            Err(ProfileStoreError::InvalidProfileId(_))
        ));

        store.delete("alpha-01").unwrap();
        assert!(!store.exists("alpha-01").unwrap());
        assert!(matches!(
            store.get("alpha-01"),
            Err(ProfileStoreError::NotFound(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundle_export_import_round_trip() {
        let dir = temp_store_dir("bundle");
        let store = FsProfileStore::open(&dir).unwrap();

        let cfg = ProfileConfig::with_derived_seeds("Bundle Test", 7, presets::chrome_160_macos())
            .with_id("bundle-01");
        store.create(&cfg).unwrap();

        let mut state = PersistedState::default();
        state.cookies.push(PersistedCookie {
            name: "sid".to_string(),
            value: "tok123".to_string(),
            domain: "example.com".to_string(),
            path: "/".to_string(),
            expires: None,
            secure: true,
            http_only: true,
            same_site: Some("Lax".to_string()),
            host_only: false,
        });
        state.local_storage.insert(
            "https://example.com".to_string(),
            HashMap::from([("k".to_string(), "v".to_string())]),
        );
        state.indexed_db.insert(
            "https://example.com".to_string(),
            serde_json::json!({"version": 1, "databases": [{"name": "db", "version": 1, "stores": []}]}),
        );
        store.save_state("bundle-01", &state).unwrap();

        let bundle = store.export_bundle("bundle-01").unwrap();
        let json = serde_json::to_string_pretty(&bundle).unwrap();
        let parsed: ProfileBundle = serde_json::from_str(&json).unwrap();

        // Import without overwrite fails.
        assert!(matches!(
            store.import_bundle(&parsed, false),
            Err(ProfileStoreError::AlreadyExists(_))
        ));

        // Delete then re-import succeeds with full state intact.
        store.delete("bundle-01").unwrap();
        store.import_bundle(&parsed, false).unwrap();
        assert_eq!(store.load_state("bundle-01").unwrap(), state);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_with_is_atomic_and_rolls_back_on_error() {
        let dir = temp_store_dir("update_with");
        let store = FsProfileStore::open(&dir).unwrap();

        let cfg =
            ProfileConfig::with_derived_seeds("Atomic Test", 11, presets::chrome_160_windows())
                .with_id("atomic-01")
                .with_tags(vec!["initial".to_string()]);
        let created = store.create(&cfg).unwrap();

        // Successful atomic mutation preserves created_at and persists changes.
        let updated = store
            .update_with("atomic-01", |c| {
                c.name = "Atomic Updated".to_string();
                c.tags.push("v2".to_string());
                c.created_at = "1970-01-01T00:00:00Z".to_string();
                Ok(())
            })
            .unwrap();
        assert_eq!(updated.name, "Atomic Updated");
        assert_eq!(updated.tags, vec!["initial", "v2"]);
        assert_eq!(updated.created_at, created.created_at);

        // Mutation producing an invalid config leaves the on-disk profile untouched.
        let err = store.update_with("atomic-01", |c| {
            c.name = "   ".to_string();
            Ok(())
        });
        assert!(matches!(err, Err(ProfileStoreError::InvalidConfig(_))));
        assert_eq!(store.get("atomic-01").unwrap().name, "Atomic Updated");

        // Attempting to change profile ID inside update_with is rejected.
        let id_err = store.update_with("atomic-01", |c| {
            c.id = "renamed-02".to_string();
            Ok(())
        });
        assert!(matches!(id_err, Err(ProfileStoreError::InvalidConfig(_))));
        assert_eq!(store.get("atomic-01").unwrap().id, "atomic-01");

        // Missing profile returns NotFound.
        assert!(matches!(
            store.update_with("missing-99", |_| Ok(())),
            Err(ProfileStoreError::NotFound(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
