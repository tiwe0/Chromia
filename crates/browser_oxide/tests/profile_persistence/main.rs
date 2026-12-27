//! Offline integration test suite for persistent browser profiles
//! (`ProfileConfig`, `FsProfileStore`, `PersistedState`, `ProfileBundle`),
//! browser-restart cookie/`localStorage`/`IndexedDB` round-tripping, and
//! per-instance cookie / `HttpOnly` / module / sync-XHR isolation.

mod budget_and_data_uri_tests;
mod fixtures;
mod isolation_tests;
mod persistence_tests;
mod store_tests;
