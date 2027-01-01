//! Multi-tab lifecycle and tab-scoped page control handlers
//! (`/api/v1/instances/{id}/tabs/...`), shared by both REST endpoints and
//! the WebSocket JSON RPC protocol.

use crate::AppState;
use crate::error::{ApiError, ApiJson};
use crate::routes::DEFAULT_MAX_ITERATIONS;
use crate::routes::instances::{
    build_spa_wait_options, resolve_eval_timeout, resolve_nav_timeout, validate_http_url,
};
use crate::types::{
    CloseTabResponse, CreateTabApiRequest, EvaluateRequest, EvaluateResponse, NavigateRequest,
    NavigateResponse, QueryRequest, QueryResponse, TabListResponse, TabView,
};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chromia::host::CreateTabRequest as EngineCreateTabRequest;

// ============================================================================
// Shared Tab Operations (REST + WebSocket)
// ============================================================================

/// Shared implementation for listing all open tabs in an instance.
pub async fn list_tabs_impl(
    state: &AppState,
    instance_id: &str,
) -> Result<TabListResponse, ApiError> {
    let raw_tabs = state.instances.list_tabs(instance_id).await?;
    let active_tab_id = raw_tabs.iter().find(|t| t.active).map(|t| t.tab_id.clone());
    let tabs: Vec<TabView> = raw_tabs.into_iter().map(TabView::from).collect();
    let total = tabs.len();
    Ok(TabListResponse {
        instance_id: instance_id.to_string(),
        active_tab_id,
        tabs,
        total,
    })
}

/// Shared implementation for creating a new tab inside an instance.
pub async fn create_tab_impl(
    state: &AppState,
    instance_id: &str,
    req: CreateTabApiRequest,
) -> Result<TabView, ApiError> {
    let url = match req.url {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.eq_ignore_ascii_case("about:blank") {
                Some("about:blank".to_string())
            } else {
                validate_http_url(trimmed, "invalid_url")?;
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    let max_iterations = match req.max_iterations {
        Some(0) => {
            return Err(ApiError::bad_request(
                "invalid_max_iterations",
                "max_iterations must be at least 1",
            ));
        }
        other => other,
    };

    let timeout = resolve_nav_timeout(req.timeout_ms, state.config.default_nav_timeout_ms)?;
    let wait = build_spa_wait_options(
        req.wait_for_selector,
        req.wait_for_function,
        req.wait_for_network_idle_ms,
        req.network_idle_max_inflight,
    )?;

    let name = req
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());

    let engine_req = EngineCreateTabRequest {
        url,
        name,
        activate: req.activate,
        max_iterations,
        timeout,
        wait,
    };

    let info = state.instances.create_tab(instance_id, engine_req).await?;
    Ok(TabView::from(info))
}

/// Shared implementation for fetching metadata for a single tab.
pub async fn get_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
) -> Result<TabView, ApiError> {
    let info = state.instances.tab_info(instance_id, tab_id).await?;
    Ok(TabView::from(info))
}

/// Shared implementation for switching the active tab of an instance.
pub async fn activate_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
) -> Result<TabView, ApiError> {
    let info = state.instances.activate_tab(instance_id, tab_id).await?;
    Ok(TabView::from(info))
}

/// Shared implementation for closing a single tab inside an instance.
pub async fn close_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
) -> Result<CloseTabResponse, ApiError> {
    state.instances.close_tab(instance_id, tab_id).await?;
    Ok(CloseTabResponse {
        closed: true,
        instance_id: instance_id.to_string(),
        tab_id: tab_id.to_string(),
    })
}

/// Shared implementation for navigating a specific tab.
pub async fn navigate_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    req: NavigateRequest,
) -> Result<NavigateResponse, ApiError> {
    let url = req.url.trim();
    validate_http_url(url, "invalid_url")?;
    let max_iterations = match req.max_iterations {
        Some(0) => {
            return Err(ApiError::bad_request(
                "invalid_max_iterations",
                "max_iterations must be at least 1",
            ));
        }
        Some(n) => n,
        None => DEFAULT_MAX_ITERATIONS,
    };

    let timeout = resolve_nav_timeout(req.timeout_ms, state.config.default_nav_timeout_ms)?;
    let wait_opts = build_spa_wait_options(
        req.wait_for_selector,
        req.wait_for_function,
        req.wait_for_network_idle_ms,
        req.network_idle_max_inflight,
    )?;

    let snap = state
        .instances
        .tab_navigate_with_options(instance_id, tab_id, url, max_iterations, timeout, wait_opts)
        .await?;
    Ok(NavigateResponse::from(snap))
}

/// Shared implementation for evaluating JavaScript inside a specific tab
/// (optionally targeting a specific `<iframe>`).
pub async fn evaluate_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    req: EvaluateRequest,
) -> Result<EvaluateResponse, ApiError> {
    let timeout = resolve_eval_timeout(req.timeout_ms, req.await_promise)?;
    let result = match req.frame {
        Some(target) => {
            let norm = crate::routes::frames::validate_frame_target(&target)?;
            state
                .instances
                .tab_frame_evaluate_with_options(
                    instance_id,
                    tab_id,
                    norm,
                    &req.script,
                    req.await_promise,
                    timeout,
                )
                .await?
        }
        None => {
            state
                .instances
                .tab_evaluate_with_options(
                    instance_id,
                    tab_id,
                    &req.script,
                    req.await_promise,
                    timeout,
                )
                .await?
        }
    };
    Ok(EvaluateResponse { result })
}

/// Shared implementation for querying a CSS selector inside a specific tab
/// (optionally targeting a specific `<iframe>`).
pub async fn query_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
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
            state
                .instances
                .tab_frame_query_text(instance_id, tab_id, norm, selector)
                .await?
        }
        None => {
            state
                .instances
                .tab_query_text(instance_id, tab_id, selector)
                .await?
        }
    };
    Ok(QueryResponse { text })
}

// ============================================================================
// REST Route Wrappers
// ============================================================================

/// `GET /api/v1/instances/{id}/tabs`
pub async fn list_tabs(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<TabListResponse>, ApiError> {
    let resp = list_tabs_impl(&state, &id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/tabs`
pub async fn create_tab(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<CreateTabApiRequest>,
) -> Result<(StatusCode, Json<TabView>), ApiError> {
    let view = create_tab_impl(&state, &id, req).await?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// `GET /api/v1/instances/{id}/tabs/{tab_id}`
pub async fn get_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
) -> Result<Json<TabView>, ApiError> {
    let view = get_tab_impl(&state, &id, &tab_id).await?;
    Ok(Json(view))
}

/// `DELETE /api/v1/instances/{id}/tabs/{tab_id}`
pub async fn close_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
) -> Result<Json<CloseTabResponse>, ApiError> {
    let resp = close_tab_impl(&state, &id, &tab_id).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/activate`
pub async fn activate_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
) -> Result<Json<TabView>, ApiError> {
    let view = activate_tab_impl(&state, &id, &tab_id).await?;
    Ok(Json(view))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/navigate`
pub async fn navigate_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<NavigateRequest>,
) -> Result<Json<NavigateResponse>, ApiError> {
    let resp = navigate_tab_impl(&state, &id, &tab_id, req).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/evaluate`
pub async fn evaluate_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<EvaluateRequest>,
) -> Result<Json<EvaluateResponse>, ApiError> {
    let resp = evaluate_tab_impl(&state, &id, &tab_id, req).await?;
    Ok(Json(resp))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/query`
pub async fn query_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<QueryRequest>,
) -> Result<Json<QueryResponse>, ApiError> {
    let resp = query_tab_impl(&state, &id, &tab_id, req).await?;
    Ok(Json(resp))
}
