//! End-to-end integration tests for `chromia_manager`.
//!
//! Spins up:
//! - the real `axum` control plane server on `127.0.0.1:0`
//! - a local mock target HTTP/1.1 server (cookies, headers echo, localStorage, IndexedDB)
//! - a local mock GeoIP HTTP/1.1 server (returns Japan / `Asia/Tokyo`)
//!
//! Covers:
//! 1. Full REST lifecycle: health, Bayesian fingerprint generation, profile CRUD + proxy
//!    redaction, instance launch + GeoIP calibration, navigate, query, evaluate, state
//!    export/save, profile-in-use 409 guard, destroy + relaunch persistence verification
//!    (cookies + localStorage + IndexedDB), state import, and profile deletion.
//! 2. WebSocket control protocol on both `/ws` (multiplexed) and `/ws/instances/{id}`
//!    (instance-scoped): ping, instance.create, instance.list, instance.info, page.navigate,
//!    page.evaluate, page.query, state.export, state.import, state.save, error handling,
//!    and instance.destroy.
//! 3. Security, Bearer authentication, uniform JSON error envelopes, capacity limits (429),
//!    and graceful shutdown auto-persisting & destroying active instances.
//! 4. Navigation timeouts (`timeout_ms` -> HTTP 504 / WS `navigation_timeout`), zero
//!    head-of-line blocking after timeouts, and non-blocking `DELETE /instances/{id}`
//!    cancelling an in-flight stalled navigation.
//! 5. SPA hydration wait primitives (`wait_for_selector`, `wait_for_function`,
//!    `wait_for_network_idle_ms`) over REST and WebSocket, validation, and timeout recovery.
//! 6. Multi-tab `BrowserContext` REST (`/tabs`), WebSocket (`tab.*`), shared storage/cookie
//!    isolation, capacity guards (`429 too_many_tabs`), and debug tab-scoped inspection.

mod auth_tests;
#[cfg(feature = "debug")]
mod debug_tests;
mod file_transfer_tests;
mod fixtures;
mod frame_tests;
mod interact_tests;
mod proxy_tests;
mod rest_tests;
mod spa_tests;
mod subresource_cache_tests;
mod tab_cross_tests;
mod tab_tests;
mod timeout_tests;
mod wave3_tests;
mod wave_a_fixture;
mod wave_a_tests;
mod ws_capture_fixture;
mod ws_capture_tests;
mod ws_tests;
