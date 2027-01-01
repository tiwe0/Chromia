//! Instance lifecycle, page control, and state handlers (`/api/v1/instances/...`),
//! shared by both REST endpoints and the WebSocket JSON RPC protocol.

use crate::AppState;
use crate::config::MAX_NAV_TIMEOUT_MS;
use crate::error::{ApiError, ApiJson, ApiQuery, redact_proxy_url};
use crate::presets::{KNOWN_PRESETS, resolve_preset};
use crate::routes::{DEFAULT_MAX_ITERATIONS, validate_proxy_url};
use crate::types::{
    CreateInstanceApiRequest, DestroyInstanceQuery, DestroyInstanceResponse, EvaluateRequest,
    EvaluateResponse, ImportStateResponse, InstanceListResponse, InstanceView, NavigateRequest,
    NavigateResponse, QueryRequest, QueryResponse, SaveStateResponse,
};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chromia::host::{
    Contents, CreateInstanceRequest as EngineCreateInstanceRequest, NavigateOptions, SpaWaitOptions,
};
use chromia::net::geo_probe::GeoProbeConfig;
use chromia::profile_store::PersistedState;
use std::time::Duration;

/// Maximum accepted `wait_for_network_idle_ms` quiet window (30 seconds).
pub const MAX_WAIT_NETWORK_IDLE_MS: u64 = 30_000;

/// Default evaluation timeout in milliseconds when `await_promise` is `true`
/// and `timeout_ms` is omitted (30 seconds).
pub const DEFAULT_EVAL_TIMEOUT_MS: u64 = 30_000;

/// Maximum accepted per-evaluation `timeout_ms` (120 seconds).
pub const MAX_EVAL_TIMEOUT_MS: u64 = 120_000;

// ============================================================================
// Shared Instance Operations (REST + WebSocket)
// ============================================================================

/// Shared implementation for creating an instance (used by REST and WebSocket).
pub async fn create_instance_impl(
    state: &AppState,
    req: CreateInstanceApiRequest,
) -> Result<InstanceView, ApiError> {
    let source_count = usize::from(req.profile_id.is_some())
        + usize::from(req.generate.is_some())
        + usize::from(req.preset.is_some())
        + usize::from(req.fingerprint.is_some());
    if source_count > 1 {
        return Err(ApiError::bad_request(
            "conflicting_profile_sources",
            "provide at most one of 'profile_id', 'generate', 'preset', or 'fingerprint'",
        ));
    }

    if let Some(proxy) = req.proxy.as_deref() {
        if req.direct == Some(true) {
            return Err(ApiError::bad_request(
                "conflicting_proxy_options",
                "cannot specify both 'proxy' and 'direct: true'",
            ));
        }
        validate_proxy_url(proxy)?;
    }

    let profile = if let Some(preset_name) = req.preset {
        let fp = resolve_preset(&preset_name).ok_or_else(|| {
            ApiError::bad_request(
                "unknown_preset",
                format!(
                    "unknown preset '{preset_name}'; valid presets include: {}",
                    KNOWN_PRESETS.join(", ")
                ),
            )
        })?;
        Some(fp)
    } else {
        req.fingerprint
    };

    let geo_probe = build_geo_probe_override(req.geo_probe_url, req.geo_probe_endpoints)?;

    // Resolve server default proxy fallback when neither per-instance nor
    // profile proxy is configured (unless the caller opted into `direct: true`).
    let (effective_proxy, effective_bypass) = if req.proxy.is_some() || req.direct == Some(true) {
        (req.proxy, Vec::new())
    } else if let Some(default_proxy) = state.default_proxy() {
        let profile_has_proxy = if let Some(ref pid) = req.profile_id {
            let store = state.store.clone();
            let pid_owned = pid.clone();
            matches!(
                tokio::task::spawn_blocking(move || store.get(&pid_owned)).await,
                Ok(Ok(cfg)) if cfg.effective_proxy().is_some()
            )
        } else {
            profile
                .as_ref()
                .and_then(|p| p.proxy.as_deref())
                .map(str::trim)
                .is_some_and(|s| !s.is_empty())
        };
        if profile_has_proxy {
            (None, Vec::new())
        } else {
            (
                Some(default_proxy.to_url_string()),
                state.config.default_proxy_bypass.clone(),
            )
        }
    } else {
        (None, Vec::new())
    };

    let engine_req = EngineCreateInstanceRequest {
        instance_id: req.instance_id,
        profile_id: req.profile_id,
        profile,
        generate: req.generate,
        proxy: effective_proxy,
        proxy_bypass: effective_bypass,
        auto_calibrate_geo: req.auto_calibrate_geo,
        geo_probe,
        initial_state: req.initial_state,
        max_tabs: req.max_tabs,
        network_rules: req.network_rules,
        block_resource_types: req.block_resource_types,
        disable_subresource_cache: req.disable_subresource_cache,
    };

    let info = state.instances.create_instance(engine_req).await?;
    Ok(InstanceView::from(info))
}

/// Shared implementation for listing active instances.
pub async fn list_instances_impl(state: &AppState) -> InstanceListResponse {
    let list: Vec<InstanceView> = state
        .instances
        .list_instances()
        .await
        .into_iter()
        .map(InstanceView::from)
        .collect();
    let total = list.len();
    InstanceListResponse {
        instances: list,
        total,
    }
}

/// Shared implementation for fetching one instance's status/info.
pub async fn get_instance_impl(state: &AppState, id: &str) -> Result<InstanceView, ApiError> {
    let info = state.instances.instance_info(id).await?;
    Ok(InstanceView::from(info))
}

/// Shared implementation for navigating an instance.
pub async fn navigate_instance_impl(
    state: &AppState,
    id: &str,
    req: NavigateRequest,
) -> Result<NavigateResponse, ApiError> {
    let (url, options) = read_navigate_request(state, req)?;
    let snap = state
        .instances
        .navigate_with_options(id, &url, options)
        .await?;
    Ok(NavigateResponse::from(snap))
}

/// Checks a request to navigate: the address, and how to go there.
pub(crate) fn read_navigate_request(
    state: &AppState,
    req: NavigateRequest,
) -> Result<(String, NavigateOptions), ApiError> {
    let url = req.url.trim().to_string();
    validate_http_url(&url, "invalid_url")?;
    if req.max_iterations == Some(0) {
        return Err(ApiError::bad_request(
            "invalid_max_iterations",
            "max_iterations must be at least 1",
        ));
    }
    let options = NavigateOptions {
        max_iterations: req.max_iterations.unwrap_or(DEFAULT_MAX_ITERATIONS),
        timeout: resolve_nav_timeout(req.timeout_ms, state.config.default_nav_timeout_ms)?,
        wait: build_spa_wait_options(
            req.wait_for_selector,
            req.wait_for_function,
            req.wait_for_network_idle_ms,
            req.network_idle_max_inflight,
        )?,
        contents: Contents {
            html: req.include_html,
            text: req.include_text,
        },
    };
    Ok((url, options))
}

pub(crate) fn build_spa_wait_options(
    wait_for_selector: Option<String>,
    wait_for_function: Option<String>,
    wait_for_network_idle_ms: Option<u64>,
    network_idle_max_inflight: Option<usize>,
) -> Result<Option<SpaWaitOptions>, ApiError> {
    let selector = match wait_for_selector {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_wait_for_selector",
                    "wait_for_selector cannot be empty or whitespace-only",
                ));
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    let function = match wait_for_function {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_wait_for_function",
                    "wait_for_function cannot be empty or whitespace-only",
                ));
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    let network_idle_ms = match wait_for_network_idle_ms {
        Some(0) => {
            return Err(ApiError::bad_request(
                "invalid_wait_for_network_idle_ms",
                format!("wait_for_network_idle_ms must be in 1..={MAX_WAIT_NETWORK_IDLE_MS}"),
            ));
        }
        Some(ms) if ms > MAX_WAIT_NETWORK_IDLE_MS => {
            return Err(ApiError::bad_request(
                "invalid_wait_for_network_idle_ms",
                format!("wait_for_network_idle_ms must not exceed {MAX_WAIT_NETWORK_IDLE_MS}"),
            ));
        }
        Some(ms) => Some(ms),
        None => None,
    };

    if selector.is_none() && function.is_none() && network_idle_ms.is_none() {
        Ok(None)
    } else {
        Ok(Some(SpaWaitOptions {
            wait_for_selector: selector,
            wait_for_function: function,
            wait_for_network_idle_ms: network_idle_ms,
            network_idle_max_inflight,
        }))
    }
}

pub(crate) fn resolve_eval_timeout(
    request_timeout_ms: Option<u64>,
    await_promise: bool,
) -> Result<Option<Duration>, ApiError> {
    match request_timeout_ms {
        Some(0) => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            "timeout_ms must be greater than 0",
        )),
        Some(ms) if ms > MAX_EVAL_TIMEOUT_MS => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            format!("timeout_ms must not exceed {MAX_EVAL_TIMEOUT_MS}"),
        )),
        Some(ms) => Ok(Some(Duration::from_millis(ms))),
        None if await_promise => Ok(Some(Duration::from_millis(DEFAULT_EVAL_TIMEOUT_MS))),
        None => Ok(None),
    }
}

pub(crate) fn resolve_nav_timeout(
    request_timeout_ms: Option<u64>,
    default_timeout_ms: Option<u64>,
) -> Result<Option<Duration>, ApiError> {
    match request_timeout_ms {
        Some(0) => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            "timeout_ms must be greater than 0",
        )),
        Some(ms) if ms > MAX_NAV_TIMEOUT_MS => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            format!("timeout_ms must not exceed {MAX_NAV_TIMEOUT_MS}"),
        )),
        Some(ms) => Ok(Some(Duration::from_millis(ms))),
        None => Ok(default_timeout_ms
            .filter(|&ms| ms > 0)
            .map(|ms| Duration::from_millis(ms.min(MAX_NAV_TIMEOUT_MS)))),
    }
}

/// Shared implementation for evaluating JavaScript on an instance (optionally
/// targeting a specific `<iframe>`).
pub async fn evaluate_instance_impl(
    state: &AppState,
    id: &str,
    req: EvaluateRequest,
) -> Result<EvaluateResponse, ApiError> {
    let timeout = resolve_eval_timeout(req.timeout_ms, req.await_promise)?;
    let result = match req.frame {
        Some(target) => {
            let norm = crate::routes::frames::validate_frame_target(&target)?;
            state
                .instances
                .frame_evaluate_with_options(id, norm, &req.script, req.await_promise, timeout)
                .await?
        }
        None => {
            state
                .instances
                .evaluate_with_options(id, &req.script, req.await_promise, timeout)
                .await?
        }
    };
    Ok(EvaluateResponse { result })
}

/// Shared implementation for querying a CSS selector on an instance (optionally
/// targeting a specific `<iframe>`).
pub async fn query_instance_impl(
    state: &AppState,
    id: &str,
    req: QueryRequest,
) -> Result<QueryResponse, ApiError> {
    let selector = req.selector.trim();
    if selector.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_selector",
            "selector cannot be empty",
        ));
    }
    let text = match req.frame {
        Some(target) => {
            let norm = crate::routes::frames::validate_frame_target(&target)?;
            state.instances.frame_query_text(id, norm, selector).await?
        }
        None => state.instances.query_text(id, selector).await?,
    };
    Ok(QueryResponse { text })
}

/// Shared implementation for exporting live state from an instance.
pub async fn export_instance_state_impl(
    state: &AppState,
    id: &str,
) -> Result<PersistedState, ApiError> {
    let persisted = state.instances.export_state(id).await?;
    Ok(persisted)
}

/// Shared implementation for persisting live instance state to its bound profile.
pub async fn save_instance_state_impl(
    state: &AppState,
    id: &str,
) -> Result<SaveStateResponse, ApiError> {
    let info = state.instances.instance_info(id).await?;
    let profile_id = info.profile_id.ok_or_else(|| {
        ApiError::bad_request(
            "no_profile_bound",
            format!("instance '{id}' is not bound to a persistent profile"),
        )
    })?;
    let saved = state.instances.save_state(id).await?;
    Ok(SaveStateResponse {
        saved: true,
        instance_id: id.to_string(),
        profile_id,
        cookies: saved.cookies.len(),
        local_storage_origins: saved.local_storage.len(),
        indexed_db_origins: saved.indexed_db.len(),
    })
}

/// Shared implementation for importing state into a running instance.
pub async fn import_instance_state_impl(
    state: &AppState,
    id: &str,
    persisted: PersistedState,
) -> Result<ImportStateResponse, ApiError> {
    state.instances.import_state(id, persisted).await?;
    Ok(ImportStateResponse {
        imported: true,
        instance_id: id.to_string(),
    })
}

/// Shared implementation for destroying an instance with optional state persistence.
pub async fn destroy_instance_impl(
    state: &AppState,
    id: &str,
    save_state_opt: Option<bool>,
) -> Result<DestroyInstanceResponse, ApiError> {
    let info = state.instances.instance_info(id).await?;
    let has_profile = info.profile_id.is_some();
    let persist = save_state_opt.unwrap_or(true) && has_profile;
    state.instances.destroy_instance(id, persist).await?;
    Ok(DestroyInstanceResponse {
        destroyed: true,
        instance_id: id.to_string(),
        state_saved: persist,
    })
}

// ============================================================================
// REST Route Wrappers
// ============================================================================

/// `POST /api/v1/instances`
pub async fn create_instance(
    State(state): State<AppState>,
    ApiJson(req): ApiJson<CreateInstanceApiRequest>,
) -> Result<(StatusCode, Json<InstanceView>), ApiError> {
    let view = create_instance_impl(&state, req).await?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// `GET /api/v1/instances`
pub async fn list_instances(State(state): State<AppState>) -> Json<InstanceListResponse> {
    Json(list_instances_impl(&state).await)
}

/// `GET /api/v1/instances/{id}`
pub async fn get_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<InstanceView>, ApiError> {
    let view = get_instance_impl(&state, &id).await?;
    Ok(Json(view))
}

/// `POST /api/v1/instances/{id}/navigate`
pub async fn navigate_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<NavigateRequest>,
) -> Result<Json<NavigateResponse>, ApiError> {
    let resp = navigate_instance_impl(&state, &id, req).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/evaluate`
pub async fn evaluate_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<EvaluateRequest>,
) -> Result<Json<EvaluateResponse>, ApiError> {
    let resp = evaluate_instance_impl(&state, &id, req).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/query`
pub async fn query_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<QueryRequest>,
) -> Result<Json<QueryResponse>, ApiError> {
    let resp = query_instance_impl(&state, &id, req).await?;
    Ok(Json(resp))
}

/// `GET /api/v1/instances/{id}/state`
pub async fn export_instance_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PersistedState>, ApiError> {
    let resp = export_instance_state_impl(&state, &id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/state/save`
pub async fn save_instance_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<SaveStateResponse>, ApiError> {
    let resp = save_instance_state_impl(&state, &id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/state/import`
pub async fn import_instance_state(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(persisted): ApiJson<PersistedState>,
) -> Result<Json<ImportStateResponse>, ApiError> {
    let resp = import_instance_state_impl(&state, &id, persisted).await?;
    Ok(Json(resp))
}

/// `DELETE /api/v1/instances/{id}`
pub async fn destroy_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<DestroyInstanceQuery>,
) -> Result<Json<DestroyInstanceResponse>, ApiError> {
    let resp = destroy_instance_impl(&state, &id, query.save_state).await?;
    Ok(Json(resp))
}

// ============================================================================
// Validation helpers
// ============================================================================

fn build_geo_probe_override(
    geo_probe_url: Option<String>,
    geo_probe_endpoints: Option<Vec<String>>,
) -> Result<Option<GeoProbeConfig>, ApiError> {
    if let Some(endpoints) = geo_probe_endpoints {
        let cleaned: Vec<String> = endpoints
            .into_iter()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .collect();
        if cleaned.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_geo_probe_endpoints",
                "geo_probe_endpoints cannot be empty when specified",
            ));
        }
        for url in &cleaned {
            validate_http_url(url, "invalid_geo_probe_url")?;
        }
        let timeout = GeoProbeConfig::default().timeout;
        return Ok(Some(GeoProbeConfig::with_endpoints(cleaned, timeout)));
    }

    if let Some(url) = geo_probe_url {
        let trimmed = url.trim();
        validate_http_url(trimmed, "invalid_geo_probe_url")?;
        return Ok(Some(GeoProbeConfig::single(trimmed.to_string())));
    }

    Ok(None)
}

pub(crate) fn validate_http_url(raw: &str, code: &'static str) -> Result<(), ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request(code, "URL cannot be empty"));
    }
    let parsed = url::Url::parse(trimmed).map_err(|e| {
        ApiError::bad_request(
            code,
            format!("invalid URL '{}': {e}", redact_proxy_url(trimmed)),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ApiError::bad_request(
            code,
            format!(
                "URL '{}' must be a valid http:// or https:// URL with a host",
                redact_proxy_url(trimmed)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_http_url_checks_scheme_and_host() {
        assert!(validate_http_url("http://127.0.0.1:8080/path", "invalid_url").is_ok());
        assert!(validate_http_url("HTTPS://Example.COM/page?a=1", "invalid_url").is_ok());
        assert!(validate_http_url("", "invalid_url").is_err());
        assert!(validate_http_url("http://", "invalid_url").is_err());
        assert!(validate_http_url("javascript:alert(1)", "invalid_url").is_err());
        assert!(validate_http_url("file:///etc/passwd", "invalid_url").is_err());

        let err =
            validate_http_url("ftp://alice:SuperSecret@127.0.0.1:21/x", "invalid_url").unwrap_err();
        let detail = err.detail();
        assert!(!detail.message.contains("SuperSecret"));
        assert!(!detail.message.contains("alice"));
    }

    #[test]
    fn resolve_nav_timeout_validates_bounds_and_defaults() {
        assert_eq!(
            resolve_nav_timeout(Some(400), Some(30_000)).unwrap(),
            Some(Duration::from_millis(400))
        );
        assert_eq!(
            resolve_nav_timeout(None, Some(30_000)).unwrap(),
            Some(Duration::from_millis(30_000))
        );
        assert_eq!(resolve_nav_timeout(None, None).unwrap(), None);
        assert_eq!(
            resolve_nav_timeout(Some(0), Some(30_000))
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );
        assert_eq!(
            resolve_nav_timeout(Some(u64::MAX), Some(30_000))
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );
    }

    #[test]
    fn build_spa_wait_options_validates_inputs() {
        assert_eq!(
            build_spa_wait_options(None, None, None, None).unwrap(),
            None
        );
        assert_eq!(
            build_spa_wait_options(None, None, None, Some(2)).unwrap(),
            None
        );
        let opts = build_spa_wait_options(
            Some("  #app  ".into()),
            Some(" window.__ready ".into()),
            Some(500),
            Some(2),
        )
        .unwrap()
        .unwrap();
        assert_eq!(opts.wait_for_selector.as_deref(), Some("#app"));
        assert_eq!(opts.wait_for_function.as_deref(), Some("window.__ready"));
        assert_eq!(opts.wait_for_network_idle_ms, Some(500));
        assert_eq!(opts.network_idle_max_inflight, Some(2));

        assert_eq!(
            build_spa_wait_options(Some("   ".into()), None, None, None)
                .unwrap_err()
                .code(),
            "invalid_wait_for_selector"
        );
        assert_eq!(
            build_spa_wait_options(None, Some("".into()), None, None)
                .unwrap_err()
                .code(),
            "invalid_wait_for_function"
        );
        assert_eq!(
            build_spa_wait_options(None, None, Some(0), None)
                .unwrap_err()
                .code(),
            "invalid_wait_for_network_idle_ms"
        );
        assert_eq!(
            build_spa_wait_options(None, None, Some(MAX_WAIT_NETWORK_IDLE_MS + 1), None)
                .unwrap_err()
                .code(),
            "invalid_wait_for_network_idle_ms"
        );
    }

    #[test]
    fn resolve_eval_timeout_validates_bounds_and_defaults() {
        assert_eq!(resolve_eval_timeout(None, false).unwrap(), None);
        assert_eq!(
            resolve_eval_timeout(None, true).unwrap(),
            Some(Duration::from_millis(DEFAULT_EVAL_TIMEOUT_MS))
        );
        assert_eq!(
            resolve_eval_timeout(Some(500), false).unwrap(),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            resolve_eval_timeout(Some(MAX_EVAL_TIMEOUT_MS), true).unwrap(),
            Some(Duration::from_millis(MAX_EVAL_TIMEOUT_MS))
        );
        assert_eq!(
            resolve_eval_timeout(Some(0), true).unwrap_err().code(),
            "invalid_timeout_ms"
        );
        assert_eq!(
            resolve_eval_timeout(Some(MAX_EVAL_TIMEOUT_MS + 1), true)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );
    }
}
