//! Offline deterministic end-to-end tests for Layer 2 (`chromia-manager` CDP
//! HTTP discovery, browser-level flat-session multiplexing, per-instance
//! `/cdp/instances/{id}` attachment, and Bearer / `?token=` authentication).

mod handshake_tests;
mod helpers;
mod instance_auth_tests;
mod regression_tests;
mod runtime_dom_input_tests;
mod written_document_tests;
