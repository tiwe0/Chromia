//! Offline end-to-end integration tests for:
//! 1. Strict per-instance proxy isolation (HTTP CONNECT with auth + SOCKS5 with auth)
//!    with zero cookie or proxy bleed across concurrent browser instances.
//! 2. Pre-launch IP geolocation probing strictly through each instance's isolated
//!    proxy, verifying end-to-end auto-calibration of:
//!    - `Intl.DateTimeFormat().resolvedOptions().timeZone`
//!    - `navigator.language` and `navigator.languages`
//!    - HTTP `Accept-Language` request header
//! 3. Multi-instance `InstanceManager` lifecycle: create, max-instance concurrency
//!    limit, navigate, evaluate, content, query_text, export/import/save state,
//!    destroy with state persistence, and relaunch restoring cookies/localStorage/IndexedDB.

#[cfg(feature = "debug")]
mod diagnostics_tests;
mod isolation_tests;
mod lifecycle_tests;
mod mock_proxies;
mod spa_wait_tests;
mod timeout_tests;
