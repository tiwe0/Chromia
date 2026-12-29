//! Persistent per-environment browser profiles and local state storage.
//!
//! Implements the commercial fingerprint-browser model:
//! **1 environment = 1 fixed fingerprint ([`ProfileConfig`]) + persistent
//! isolated state on disk ([`PersistedState`])**, backed by an atomic
//! filesystem store ([`FsProfileStore`]).

pub mod config;
pub mod error;
pub mod fs_store;
pub mod state;

pub use crate::net::cookies::PersistedCookie;
pub use config::{ProfileConfig, derive_sub_seeds, generate_profile_id, validate_profile_id};
pub use error::ProfileStoreError;
pub use fs_store::{FsProfileStore, ProfileStorageBackend};
pub use state::{PROFILE_BUNDLE_VERSION, PersistedState, ProfileBundle, origin_key};
