//! Standardized REST API (`/health`, `/api/v1/...`) handlers and shared business logic.

#[cfg(feature = "debug")]
pub mod debug;
pub mod files;
pub mod frames;
pub mod instances;
pub mod interact;
pub mod interact_advanced;
pub mod locator;
pub mod locator_handle;
pub mod network;
pub mod profiles;
pub mod request;
#[cfg(feature = "debug")]
pub mod sanitize;
pub mod tabs;

pub use files::*;
pub use frames::*;
pub use instances::*;
pub use interact::*;
pub use interact_advanced::*;
pub use locator::*;
pub use locator_handle::*;
pub use network::*;
pub use profiles::*;
pub use request::*;
pub use tabs::*;

use crate::error::{ApiError, ApiJson, redact_proxy_urls_in_text};
use crate::types::HealthResponse;
use crate::{AppState, SERVER_VERSION};
use axum::Json;
use axum::extract::State;
use chromia::net::proxy::ProxyConfig;
use chromia::stealth::generator::{GeneratedFingerprint, GeneratorConstraints};

/// Default navigation stabilization iterations when omitted by caller.
pub const DEFAULT_MAX_ITERATIONS: u8 = 5;

/// `GET /health`
pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let active_instances = state.instances.active_count().await;
    Json(HealthResponse {
        status: "ok".to_string(),
        version: SERVER_VERSION.to_string(),
        active_instances,
        max_instances: state.instances.max_instances(),
        debug_enabled: cfg!(feature = "debug"),
        default_proxy: state.default_proxy().map(ProxyConfig::redacted_url),
    })
}

/// Fallback handler returning uniform JSON `404` for unknown routes.
pub async fn not_found_fallback() -> ApiError {
    ApiError::not_found("not_found", "endpoint not found")
}

// ============================================================================
// Fingerprints helper
// ============================================================================

/// `POST /api/v1/fingerprints/generate`
pub async fn generate_fingerprint(
    State(state): State<AppState>,
    ApiJson(constraints): ApiJson<GeneratorConstraints>,
) -> Result<Json<GeneratedFingerprint>, ApiError> {
    let generator = state.generator.clone();
    let generated = tokio::task::spawn_blocking(move || generator.generate(&constraints))
        .await
        .map_err(|e| ApiError::internal(format!("generator task failed: {e}")))??;
    Ok(Json(generated))
}

// ============================================================================
// Shared validation helpers
// ============================================================================

pub(crate) fn validate_proxy_url(proxy: &str) -> Result<(), ApiError> {
    let trimmed = proxy.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_proxy",
            "proxy URL cannot be empty",
        ));
    }
    ProxyConfig::parse_optional(Some(trimmed)).map_err(|e| {
        ApiError::bad_request("invalid_proxy", redact_proxy_urls_in_text(&e.to_string()))
    })?;
    Ok(())
}
