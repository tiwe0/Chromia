//! Direct `APIRequestContext` handler (`POST /api/v1/instances/{id}/request`),
//! shared by both the REST endpoint and the WebSocket JSON-RPC `http.request`
//! method.
//!
//! Reuses the instance's BoringSSL TLS/H2 fingerprint, proxy + bypass rules,
//! shared `CookieJar` (syncing non-HttpOnly cookies to open tabs),
//! `BandwidthMeter`, and `NetworkInterceptor` without spinning up V8.
//! Request/response headers and bodies are never logged.

use crate::AppState;
use crate::error::{ApiError, ApiJson};
use axum::Json;
use axum::extract::{Path, State};
use chromia::host::{ApiRequestOptions, ApiResponse, MAX_API_REQUEST_TIMEOUT_MS};

pub(crate) fn validate_api_request_options(opts: &ApiRequestOptions) -> Result<(), ApiError> {
    match opts.timeout_ms {
        Some(0) => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            "timeout_ms must be greater than 0",
        )),
        Some(ms) if ms > MAX_API_REQUEST_TIMEOUT_MS => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            format!("timeout_ms must not exceed {MAX_API_REQUEST_TIMEOUT_MS}"),
        )),
        _ => Ok(()),
    }
}

/// Shared implementation for executing a direct HTTP(S) request using an
/// instance's TLS, proxy, cookie jar, bandwidth meter, and network policy.
pub async fn api_request_impl(
    state: &AppState,
    id: &str,
    opts: ApiRequestOptions,
) -> Result<ApiResponse, ApiError> {
    validate_api_request_options(&opts)?;
    let resp = state.instances.api_request(id, opts).await?;
    Ok(resp)
}

/// `POST /api/v1/instances/{id}/request`
pub async fn api_request_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(opts): ApiJson<ApiRequestOptions>,
) -> Result<Json<ApiResponse>, ApiError> {
    let resp = api_request_impl(&state, &id, opts).await?;
    Ok(Json(resp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_request_timeout_validation_enforces_bounds() {
        let mut ok_opts = ApiRequestOptions::get("http://127.0.0.1/api");
        ok_opts.timeout_ms = Some(MAX_API_REQUEST_TIMEOUT_MS);
        validate_api_request_options(&ok_opts).unwrap();

        let mut zero_timeout = ApiRequestOptions::get("http://127.0.0.1/api");
        zero_timeout.timeout_ms = Some(0);
        assert_eq!(
            validate_api_request_options(&zero_timeout)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );

        let mut huge_timeout = ApiRequestOptions::get("http://127.0.0.1/api");
        huge_timeout.timeout_ms = Some(MAX_API_REQUEST_TIMEOUT_MS + 1);
        assert_eq!(
            validate_api_request_options(&huge_timeout)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );
    }
}
