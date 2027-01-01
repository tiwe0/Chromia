//! ABA-proof `ElementHandle` validation, shared implementations (`handle/*`),
//! and REST handlers (active-tab and tab-scoped), split out from
//! [`crate::routes::locator`] to keep every module strictly under 800 lines.

use crate::AppState;
use crate::error::{ApiError, ApiJson};
use crate::routes::frames::validate_frame_target;
use crate::routes::locator::{validate_locator_click_options, validate_locator_hover_options};
use crate::types_locator::{HandleClickRequest, HandleHoverRequest, HandleValidResponse};
use axum::Json;
use axum::extract::{Path, State};
use chromia::host::{
    ClickResult, ElementHandle, ElementInfo, HoverResult, LocatorClickOptions, LocatorHoverOptions,
    ScrollIntoViewResult,
};

/// Validates and normalizes any optional `frame` embedded inside an [`ElementHandle`].
pub(crate) fn validate_element_handle(handle: &mut ElementHandle) -> Result<(), ApiError> {
    if let Some(ref frame) = handle.frame {
        handle.frame = Some(validate_frame_target(frame)?);
    }
    Ok(())
}

// ============================================================================
// Shared Instance & Tab Handle Implementations (REST + WebSocket)
// ============================================================================

/// Shared implementation for `handle_is_valid`.
pub async fn handle_is_valid_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut handle: ElementHandle,
) -> Result<HandleValidResponse, ApiError> {
    validate_element_handle(&mut handle)?;
    let valid = match tab_id {
        Some(tid) => state.instances.tab_handle_is_valid(id, tid, handle).await?,
        None => state.instances.handle_is_valid(id, handle).await?,
    };
    Ok(HandleValidResponse { valid })
}

/// Shared implementation for `handle_inspect`.
pub async fn handle_inspect_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut handle: ElementHandle,
) -> Result<ElementInfo, ApiError> {
    validate_element_handle(&mut handle)?;
    let info = match tab_id {
        Some(tid) => state.instances.tab_handle_inspect(id, tid, handle).await?,
        None => state.instances.handle_inspect(id, handle).await?,
    };
    Ok(info)
}

/// Shared implementation for `handle_scroll_into_view`.
pub async fn handle_scroll_into_view_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut handle: ElementHandle,
) -> Result<ScrollIntoViewResult, ApiError> {
    validate_element_handle(&mut handle)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_handle_scroll_into_view(id, tid, handle)
                .await?
        }
        None => state.instances.handle_scroll_into_view(id, handle).await?,
    };
    Ok(res)
}

/// Shared implementation for `handle_click`.
pub async fn handle_click_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut handle: ElementHandle,
    opts: LocatorClickOptions,
) -> Result<ClickResult, ApiError> {
    validate_element_handle(&mut handle)?;
    validate_locator_click_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_handle_click(id, tid, handle, opts)
                .await?
        }
        None => state.instances.handle_click(id, handle, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for `handle_hover`.
pub async fn handle_hover_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut handle: ElementHandle,
    opts: LocatorHoverOptions,
) -> Result<HoverResult, ApiError> {
    validate_element_handle(&mut handle)?;
    validate_locator_hover_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_handle_hover(id, tid, handle, opts)
                .await?
        }
        None => state.instances.handle_hover(id, handle, opts).await?,
    };
    Ok(res)
}

// ============================================================================
// REST Route Wrappers (Active-Tab & Tab-Scoped Pairs)
// ============================================================================

/// `POST /api/v1/instances/{id}/handle/valid`
pub async fn handle_valid_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ElementHandle>,
) -> Result<Json<HandleValidResponse>, ApiError> {
    Ok(Json(handle_is_valid_impl(&state, &id, None, req).await?))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/handle/valid`
pub async fn handle_valid_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<ElementHandle>,
) -> Result<Json<HandleValidResponse>, ApiError> {
    Ok(Json(
        handle_is_valid_impl(&state, &id, Some(tab_id.as_str()), req).await?,
    ))
}

/// `POST /api/v1/instances/{id}/handle/inspect`
pub async fn handle_inspect_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ElementHandle>,
) -> Result<Json<ElementInfo>, ApiError> {
    Ok(Json(handle_inspect_impl(&state, &id, None, req).await?))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/handle/inspect`
pub async fn handle_inspect_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<ElementHandle>,
) -> Result<Json<ElementInfo>, ApiError> {
    Ok(Json(
        handle_inspect_impl(&state, &id, Some(tab_id.as_str()), req).await?,
    ))
}

/// `POST /api/v1/instances/{id}/handle/scroll_into_view`
pub async fn handle_scroll_into_view_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ElementHandle>,
) -> Result<Json<ScrollIntoViewResult>, ApiError> {
    Ok(Json(
        handle_scroll_into_view_impl(&state, &id, None, req).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/handle/scroll_into_view`
pub async fn handle_scroll_into_view_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<ElementHandle>,
) -> Result<Json<ScrollIntoViewResult>, ApiError> {
    Ok(Json(
        handle_scroll_into_view_impl(&state, &id, Some(tab_id.as_str()), req).await?,
    ))
}

/// `POST /api/v1/instances/{id}/handle/click`
pub async fn handle_click_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<HandleClickRequest>,
) -> Result<Json<ClickResult>, ApiError> {
    Ok(Json(
        handle_click_impl(&state, &id, None, req.handle, req.opts).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/handle/click`
pub async fn handle_click_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<HandleClickRequest>,
) -> Result<Json<ClickResult>, ApiError> {
    Ok(Json(
        handle_click_impl(&state, &id, Some(tab_id.as_str()), req.handle, req.opts).await?,
    ))
}

/// `POST /api/v1/instances/{id}/handle/hover`
pub async fn handle_hover_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<HandleHoverRequest>,
) -> Result<Json<HoverResult>, ApiError> {
    Ok(Json(
        handle_hover_impl(&state, &id, None, req.handle, req.opts).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/handle/hover`
pub async fn handle_hover_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<HandleHoverRequest>,
) -> Result<Json<HoverResult>, ApiError> {
    Ok(Json(
        handle_hover_impl(&state, &id, Some(tab_id.as_str()), req.handle, req.opts).await?,
    ))
}
