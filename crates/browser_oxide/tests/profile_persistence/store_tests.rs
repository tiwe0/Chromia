//! `FsProfileStore` CRUD, path-traversal safety, and validation tests.

use crate::fixtures::temp_dir;
use browser_oxide::profile_store::{
    FsProfileStore, PersistedState, ProfileConfig, ProfileStorageBackend, ProfileStoreError,
};
use browser_oxide::stealth::presets;

#[test]
fn profile_store_crud_and_path_traversal_rejection() {
    let root = temp_dir("crud");
    let store = FsProfileStore::open(&root).unwrap();

    let cfg1 = ProfileConfig::with_derived_seeds("US Chrome", 1001, presets::chrome_148_windows())
        .with_id("env_us_01")
        .with_proxy(Some("socks5://user:pass@127.0.0.1:1080".to_string()))
        .with_auto_calibrate_geo(true)
        .with_notes(Some("Primary US storefront profile".to_string()))
        .with_tags(vec!["us".to_string(), "chrome".to_string()]);

    let cfg2 = ProfileConfig::with_derived_seeds("Mac Chrome", 2002, presets::chrome_148_macos())
        .with_id("env-mac-02");

    let created1 = store.create(&cfg1).unwrap();
    let created2 = store.create(&cfg2).unwrap();
    assert_eq!(created1.id, "env_us_01");
    assert_eq!(created2.id, "env-mac-02");
    assert_eq!(created1.seed, 1001);
    assert!(created1.auto_calibrate_geo);

    // Verify per-profile isolated directory and all 4 JSON files exist on disk.
    let dir1 = root.join("env_us_01");
    assert!(dir1.join("profile.json").exists());
    assert!(dir1.join("cookies.json").exists());
    assert!(dir1.join("local_storage.json").exists());
    assert!(dir1.join("indexed_db.json").exists());

    // Duplicate create is rejected.
    assert!(matches!(
        store.create(&cfg1),
        Err(ProfileStoreError::AlreadyExists(_))
    ));

    // List returns both profiles.
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 2);

    // Also exercise trait-object dispatch via `dyn ProfileStorageBackend`.
    let backend: &dyn ProfileStorageBackend = &store;
    assert_eq!(backend.list().unwrap().len(), 2);

    // Update preserves created_at and persists mutations.
    let mut updated_req = store.get("env_us_01").unwrap();
    updated_req.name = "US Chrome Updated".to_string();
    updated_req.tags.push("vip".to_string());
    let updated = store.update(&updated_req).unwrap();
    assert_eq!(updated.name, "US Chrome Updated");
    assert_eq!(updated.created_at, created1.created_at);
    assert_eq!(store.get("env_us_01").unwrap().tags.len(), 3);

    // Path traversal & invalid IDs are rejected everywhere.
    for bad_id in [
        "",
        ".",
        "..",
        "../outside",
        "env_us_01/../env-mac-02",
        "a/b",
        "a\\b",
        "/etc/passwd",
        "-bad",
        "has space",
        "null\0id",
    ] {
        let mut bad_cfg = cfg1.clone();
        bad_cfg.id = bad_id.to_string();
        assert!(
            matches!(
                store.create(&bad_cfg),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "create should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.get(bad_id),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "get should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.delete(bad_id),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "delete should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.load_state(bad_id),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "load_state should reject '{bad_id}'"
        );
        assert!(
            matches!(
                store.save_state(bad_id, &PersistedState::default()),
                Err(ProfileStoreError::InvalidProfileId(_))
            ),
            "save_state should reject '{bad_id}'"
        );
    }

    // Invalid fingerprint or proxy is rejected.
    let mut invalid_fp = cfg1.clone().with_id("invalid-fp-01");
    invalid_fp.fingerprint.cpu_cores = 0;
    assert!(matches!(
        store.create(&invalid_fp),
        Err(ProfileStoreError::InvalidFingerprint(_))
    ));

    let invalid_proxy = cfg1
        .clone()
        .with_id("invalid-proxy-01")
        .with_proxy(Some("ftp://proxy.local:21".to_string()));
    assert!(matches!(
        store.create(&invalid_proxy),
        Err(ProfileStoreError::InvalidConfig(_))
    ));

    // Delete removes the directory completely.
    store.delete("env_us_01").unwrap();
    assert!(!dir1.exists());
    assert!(matches!(
        store.get("env_us_01"),
        Err(ProfileStoreError::NotFound(_))
    ));
    assert_eq!(store.list().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&root);
}
