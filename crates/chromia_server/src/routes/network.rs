//! Network capture, response waiting, blocking/mocking rules, and bandwidth
//! statistics handlers (`/api/v1/instances/{id}/network/...` and
//! `/api/v1/instances/{id}/wait_for_response`), shared by both REST endpoints
//! and the WebSocket JSON-RPC protocol (`network.*`).
//!
//! Captured request/response headers and bodies are never logged.

use crate::AppState;
use crate::error::{ApiError, ApiJson, ApiQuery};
use crate::types::{
    CapturedResponsesList, CapturedWsFramesList, ClearNetworkCacheResponse, NetworkRulesResponse,
    NetworkStatsResponse,
};
use axum::Json;
use axum::extract::{Path, State};
use chromia::host::{
    CaptureQuery, CapturedExchange, CapturedWsFrame, MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS,
    MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS, NetworkRulesConfig, WaitForResponseOptions,
    WaitForWsFrameOptions, WsCaptureQuery,
};

fn normalize_optional_id(val: Option<String>) -> Option<String> {
    val.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

pub(crate) fn validate_wait_for_response_options(
    opts: &mut WaitForResponseOptions,
) -> Result<(), ApiError> {
    opts.rule_id = normalize_optional_id(opts.rule_id.take());
    opts.tab_id = normalize_optional_id(opts.tab_id.take());
    match opts.timeout_ms {
        Some(0) => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            "timeout_ms must be greater than 0",
        )),
        Some(ms) if ms > MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            format!("timeout_ms must not exceed {MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS}"),
        )),
        _ => Ok(()),
    }
}

pub(crate) fn validate_wait_for_ws_frame_options(
    opts: &mut WaitForWsFrameOptions,
) -> Result<(), ApiError> {
    opts.rule_id = normalize_optional_id(opts.rule_id.take());
    opts.tab_id = normalize_optional_id(opts.tab_id.take());
    match opts.timeout_ms {
        Some(0) => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            "timeout_ms must be greater than 0",
        )),
        Some(ms) if ms > MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            format!("timeout_ms must not exceed {MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS}"),
        )),
        _ => Ok(()),
    }
}

// ============================================================================
// Shared Network Implementations (REST + WebSocket)
// ============================================================================

/// Shared implementation for atomically replacing an instance's network capture
/// and policy rules.
pub async fn set_network_rules_impl(
    state: &AppState,
    id: &str,
    config: NetworkRulesConfig,
) -> Result<NetworkRulesResponse, ApiError> {
    state.instances.set_network_rules(id, config).await?;
    let rules = state.instances.network_rules(id).await?;
    Ok(NetworkRulesResponse {
        instance_id: id.to_string(),
        rules,
    })
}

/// Shared implementation for reading an instance's active network rules.
pub async fn get_network_rules_impl(
    state: &AppState,
    id: &str,
) -> Result<NetworkRulesResponse, ApiError> {
    let rules = state.instances.network_rules(id).await?;
    Ok(NetworkRulesResponse {
        instance_id: id.to_string(),
        rules,
    })
}

/// Shared implementation for querying (and optionally draining) captured HTTP
/// exchanges from an instance's bounded capture ring.
pub async fn get_captured_responses_impl(
    state: &AppState,
    id: &str,
    mut query: CaptureQuery,
) -> Result<CapturedResponsesList, ApiError> {
    query.rule_id = normalize_optional_id(query.rule_id.take());
    query.tab_id = normalize_optional_id(query.tab_id.take());
    let exchanges = state.instances.get_captured_responses(id, &query).await?;
    let total = exchanges.len();
    Ok(CapturedResponsesList {
        instance_id: id.to_string(),
        exchanges,
        total,
    })
}

/// Shared implementation for awaiting the next matching HTTP response on an
/// instance (race-free against concurrent traffic, cancels on instance destroy).
pub async fn wait_for_response_impl(
    state: &AppState,
    id: &str,
    mut opts: WaitForResponseOptions,
) -> Result<CapturedExchange, ApiError> {
    validate_wait_for_response_options(&mut opts)?;
    let exchange = state.instances.wait_for_response(id, opts).await?;
    Ok(exchange)
}

/// Shared implementation for querying (and optionally draining) captured
/// WebSocket frames from an instance's bounded WebSocket capture ring.
pub async fn get_captured_ws_frames_impl(
    state: &AppState,
    id: &str,
    mut query: WsCaptureQuery,
) -> Result<CapturedWsFramesList, ApiError> {
    query.rule_id = normalize_optional_id(query.rule_id.take());
    query.tab_id = normalize_optional_id(query.tab_id.take());
    let frames = state.instances.get_captured_ws_frames(id, &query).await?;
    let total = frames.len();
    Ok(CapturedWsFramesList {
        instance_id: id.to_string(),
        frames,
        total,
    })
}

/// Shared implementation for awaiting the next matching WebSocket frame on an
/// instance (race-free against concurrent traffic, cancels on instance destroy).
pub async fn wait_for_ws_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: WaitForWsFrameOptions,
) -> Result<CapturedWsFrame, ApiError> {
    validate_wait_for_ws_frame_options(&mut opts)?;
    let frame = state.instances.wait_for_ws_frame(id, opts).await?;
    Ok(frame)
}

/// Shared implementation for snapshotting an instance's cumulative bandwidth
/// counters and optional per-instance subresource cache metrics.
pub async fn network_stats_impl(
    state: &AppState,
    id: &str,
) -> Result<NetworkStatsResponse, ApiError> {
    let stats = state.instances.bandwidth_stats(id).await?;
    let subresource_cache = state.instances.subresource_cache_stats(id).await?;
    Ok(NetworkStatsResponse {
        instance_id: id.to_string(),
        stats,
        subresource_cache,
    })
}

/// Shared implementation for clearing an instance's per-instance immutable
/// subresource cache (no-op when disabled).
pub async fn clear_network_cache_impl(
    state: &AppState,
    id: &str,
) -> Result<ClearNetworkCacheResponse, ApiError> {
    state.instances.clear_subresource_cache(id).await?;
    Ok(ClearNetworkCacheResponse {
        cleared: true,
        instance_id: id.to_string(),
    })
}

// ============================================================================
// REST Endpoint Handlers
// ============================================================================

/// `PUT /api/v1/instances/{id}/network/rules`
pub async fn set_network_rules(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(config): ApiJson<NetworkRulesConfig>,
) -> Result<Json<NetworkRulesResponse>, ApiError> {
    let resp = set_network_rules_impl(&state, &id, config).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/instances/{id}/network/rules`
pub async fn get_network_rules(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<NetworkRulesResponse>, ApiError> {
    let resp = get_network_rules_impl(&state, &id).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/instances/{id}/network/captured`
pub async fn get_captured_responses(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<CaptureQuery>,
) -> Result<Json<CapturedResponsesList>, ApiError> {
    let resp = get_captured_responses_impl(&state, &id, query).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/wait_for_response`
pub async fn wait_for_response(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(opts): ApiJson<WaitForResponseOptions>,
) -> Result<Json<CapturedExchange>, ApiError> {
    let resp = wait_for_response_impl(&state, &id, opts).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/instances/{id}/network/ws/captured`
pub async fn get_captured_ws_frames(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<WsCaptureQuery>,
) -> Result<Json<CapturedWsFramesList>, ApiError> {
    let resp = get_captured_ws_frames_impl(&state, &id, query).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/wait_for_ws_frame`
pub async fn wait_for_ws_frame(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(opts): ApiJson<WaitForWsFrameOptions>,
) -> Result<Json<CapturedWsFrame>, ApiError> {
    let resp = wait_for_ws_frame_impl(&state, &id, opts).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/instances/{id}/network/stats`
pub async fn get_network_stats(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<NetworkStatsResponse>, ApiError> {
    let resp = network_stats_impl(&state, &id).await?;
    Ok(Json(resp))
}

/// `DELETE /api/v1/instances/{id}/network/cache`
pub async fn clear_network_cache(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ClearNetworkCacheResponse>, ApiError> {
    let resp = clear_network_cache_impl(&state, &id).await?;
    Ok(Json(resp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_response_validation_normalizes_ids_and_bounds_timeout() {
        let mut ok_opts = WaitForResponseOptions {
            rule_id: Some("  api ".to_string()),
            tab_id: Some("   ".to_string()),
            timeout_ms: Some(MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS),
            ..WaitForResponseOptions::default()
        };
        validate_wait_for_response_options(&mut ok_opts).unwrap();
        assert_eq!(ok_opts.rule_id.as_deref(), Some("api"));
        assert_eq!(ok_opts.tab_id, None);

        let mut zero_timeout = WaitForResponseOptions {
            timeout_ms: Some(0),
            ..WaitForResponseOptions::default()
        };
        assert_eq!(
            validate_wait_for_response_options(&mut zero_timeout)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );

        let mut huge_timeout = WaitForResponseOptions {
            timeout_ms: Some(MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS + 1),
            ..WaitForResponseOptions::default()
        };
        assert_eq!(
            validate_wait_for_response_options(&mut huge_timeout)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );
    }

    #[test]
    fn wait_for_ws_frame_validation_normalizes_ids_and_bounds_timeout() {
        let mut ok_opts = WaitForWsFrameOptions {
            rule_id: Some("  ws-chat ".to_string()),
            tab_id: Some("   ".to_string()),
            timeout_ms: Some(MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS),
            ..WaitForWsFrameOptions::default()
        };
        validate_wait_for_ws_frame_options(&mut ok_opts).unwrap();
        assert_eq!(ok_opts.rule_id.as_deref(), Some("ws-chat"));
        assert_eq!(ok_opts.tab_id, None);

        let mut zero_timeout = WaitForWsFrameOptions {
            timeout_ms: Some(0),
            ..WaitForWsFrameOptions::default()
        };
        assert_eq!(
            validate_wait_for_ws_frame_options(&mut zero_timeout)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );

        let mut huge_timeout = WaitForWsFrameOptions {
            timeout_ms: Some(MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS + 1),
            ..WaitForWsFrameOptions::default()
        };
        assert_eq!(
            validate_wait_for_ws_frame_options(&mut huge_timeout)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );
    }
}
