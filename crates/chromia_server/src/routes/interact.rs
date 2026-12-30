//! High-level page and tab interaction handlers (`click`, `type`, `scroll`,
//! `wait_for`), shared by both REST endpoints (`/api/v1/instances/{id}/...` and
//! `/api/v1/instances/{id}/tabs/{tab_id}/...`) and the WebSocket JSON-RPC
//! protocol (`page.*` and `tab.*`).

use crate::AppState;
use crate::error::{ApiError, ApiJson};
use crate::routes::frames::{
    ClickApiRequest, ScrollApiRequest, TypeApiRequest, WaitForApiRequest,
    click_instance_with_frame_impl, click_tab_with_frame_impl, scroll_instance_with_frame_impl,
    scroll_tab_with_frame_impl, type_instance_with_frame_impl, type_tab_with_frame_impl,
    wait_for_instance_with_frame_impl, wait_for_tab_with_frame_impl,
};
use crate::routes::instances::MAX_WAIT_NETWORK_IDLE_MS;
use axum::Json;
use axum::extract::{Path, State};
use chromia::host::{
    ClickOptions, ClickResult, MAX_INTERACT_TIMEOUT_MS, MAX_TYPE_TEXT_LEN, ScrollOptions,
    ScrollResult, TypeOptions, TypeResult, WaitForOptions, WaitForResult,
};

// ============================================================================
// Validation Helpers
// ============================================================================

pub(crate) fn validate_optional_timeout_ms(timeout_ms: Option<u64>) -> Result<(), ApiError> {
    match timeout_ms {
        Some(0) => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            "timeout_ms must be greater than 0",
        )),
        Some(ms) if ms > MAX_INTERACT_TIMEOUT_MS => Err(ApiError::bad_request(
            "invalid_timeout_ms",
            format!("timeout_ms must not exceed {MAX_INTERACT_TIMEOUT_MS}"),
        )),
        _ => Ok(()),
    }
}

pub(crate) fn validate_click_options(opts: &mut ClickOptions) -> Result<(), ApiError> {
    opts.selector = opts.selector.trim().to_string();
    if opts.selector.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_selector",
            "selector cannot be empty",
        ));
    }
    if opts.click_count == 0 || opts.click_count > 3 {
        return Err(ApiError::bad_request(
            "invalid_click_count",
            "click_count must be in 1..=3",
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_type_options(opts: &mut TypeOptions) -> Result<(), ApiError> {
    opts.selector = opts.selector.trim().to_string();
    if opts.selector.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_selector",
            "selector cannot be empty",
        ));
    }
    if opts.text.len() > MAX_TYPE_TEXT_LEN {
        return Err(ApiError::bad_request(
            "invalid_text_length",
            format!("text length must not exceed {MAX_TYPE_TEXT_LEN} bytes"),
        ));
    }
    if let Some(wpm) = opts.wpm
        && (!wpm.is_finite() || wpm <= 0.0)
    {
        return Err(ApiError::bad_request(
            "invalid_wpm",
            "wpm must be a positive finite number",
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_scroll_options(opts: &mut ScrollOptions) -> Result<(), ApiError> {
    if let Some(ref sel) = opts.selector {
        let trimmed = sel.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_selector",
                "selector cannot be empty or whitespace-only",
            ));
        }
        opts.selector = Some(trimmed.to_string());
    }
    if !opts.delta_x.is_finite() || !opts.delta_y.is_finite() {
        return Err(ApiError::bad_request(
            "invalid_scroll_delta",
            "delta_x and delta_y must be finite numbers",
        ));
    }
    if opts.to_top && opts.to_bottom {
        return Err(ApiError::bad_request(
            "conflicting_scroll_options",
            "cannot specify both 'to_top: true' and 'to_bottom: true'",
        ));
    }
    Ok(())
}

pub(crate) fn validate_wait_for_options(opts: &mut WaitForOptions) -> Result<(), ApiError> {
    if let Some(ref sel) = opts.selector {
        let trimmed = sel.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_selector",
                "selector cannot be empty or whitespace-only",
            ));
        }
        opts.selector = Some(trimmed.to_string());
    }
    if let Some(ref func) = opts.function {
        let trimmed = func.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_wait_for_function",
                "function cannot be empty or whitespace-only",
            ));
        }
        opts.function = Some(trimmed.to_string());
    }
    match opts.network_idle_ms {
        Some(0) => {
            return Err(ApiError::bad_request(
                "invalid_network_idle_ms",
                format!("network_idle_ms must be in 1..={MAX_WAIT_NETWORK_IDLE_MS}"),
            ));
        }
        Some(ms) if ms > MAX_WAIT_NETWORK_IDLE_MS => {
            return Err(ApiError::bad_request(
                "invalid_network_idle_ms",
                format!("network_idle_ms must not exceed {MAX_WAIT_NETWORK_IDLE_MS}"),
            ));
        }
        _ => {}
    }
    validate_optional_timeout_ms(opts.timeout_ms)?;
    if opts.selector.is_none() && opts.function.is_none() && opts.network_idle_ms.is_none() {
        return Err(ApiError::bad_request(
            "missing_wait_condition",
            "provide at least one of 'selector', 'function', or 'network_idle_ms'",
        ));
    }
    Ok(())
}

// ============================================================================
// Shared Instance & Tab Interaction Implementations (REST + WebSocket)
// ============================================================================

/// Shared implementation for clicking an element on an instance's active tab.
pub async fn click_instance_impl(
    state: &AppState,
    id: &str,
    mut opts: ClickOptions,
) -> Result<ClickResult, ApiError> {
    validate_click_options(&mut opts)?;
    let res = state.instances.click(id, opts).await?;
    Ok(res)
}

/// Shared implementation for typing text on an instance's active tab.
pub async fn type_instance_impl(
    state: &AppState,
    id: &str,
    mut opts: TypeOptions,
) -> Result<TypeResult, ApiError> {
    validate_type_options(&mut opts)?;
    let res = state.instances.type_text(id, opts).await?;
    Ok(res)
}

/// Shared implementation for scrolling an instance's active tab.
pub async fn scroll_instance_impl(
    state: &AppState,
    id: &str,
    mut opts: ScrollOptions,
) -> Result<ScrollResult, ApiError> {
    validate_scroll_options(&mut opts)?;
    let res = state.instances.scroll(id, opts).await?;
    Ok(res)
}

/// Shared implementation for waiting on an instance's active tab.
pub async fn wait_for_instance_impl(
    state: &AppState,
    id: &str,
    mut opts: WaitForOptions,
) -> Result<WaitForResult, ApiError> {
    validate_wait_for_options(&mut opts)?;
    let res = state.instances.wait_for(id, opts).await?;
    Ok(res)
}

/// Shared implementation for clicking an element inside a specific tab.
pub async fn click_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: ClickOptions,
) -> Result<ClickResult, ApiError> {
    validate_click_options(&mut opts)?;
    let res = state.instances.tab_click(instance_id, tab_id, opts).await?;
    Ok(res)
}

/// Shared implementation for typing text inside a specific tab.
pub async fn type_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: TypeOptions,
) -> Result<TypeResult, ApiError> {
    validate_type_options(&mut opts)?;
    let res = state
        .instances
        .tab_type_text(instance_id, tab_id, opts)
        .await?;
    Ok(res)
}

/// Shared implementation for scrolling inside a specific tab.
pub async fn scroll_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: ScrollOptions,
) -> Result<ScrollResult, ApiError> {
    validate_scroll_options(&mut opts)?;
    let res = state
        .instances
        .tab_scroll(instance_id, tab_id, opts)
        .await?;
    Ok(res)
}

/// Shared implementation for waiting inside a specific tab.
pub async fn wait_for_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: WaitForOptions,
) -> Result<WaitForResult, ApiError> {
    validate_wait_for_options(&mut opts)?;
    let res = state
        .instances
        .tab_wait_for(instance_id, tab_id, opts)
        .await?;
    Ok(res)
}

// ============================================================================
// REST Route Wrappers
// ============================================================================

/// `POST /api/v1/instances/{id}/click`
pub async fn click_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ClickApiRequest>,
) -> Result<Json<ClickResult>, ApiError> {
    Ok(Json(
        click_instance_with_frame_impl(&state, &id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/type`
pub async fn type_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<TypeApiRequest>,
) -> Result<Json<TypeResult>, ApiError> {
    Ok(Json(
        type_instance_with_frame_impl(&state, &id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/scroll`
pub async fn scroll_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ScrollApiRequest>,
) -> Result<Json<ScrollResult>, ApiError> {
    Ok(Json(
        scroll_instance_with_frame_impl(&state, &id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/wait_for`
pub async fn wait_for_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<WaitForApiRequest>,
) -> Result<Json<WaitForResult>, ApiError> {
    Ok(Json(
        wait_for_instance_with_frame_impl(&state, &id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/click`
pub async fn click_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<ClickApiRequest>,
) -> Result<Json<ClickResult>, ApiError> {
    Ok(Json(
        click_tab_with_frame_impl(&state, &id, &tab_id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/type`
pub async fn type_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<TypeApiRequest>,
) -> Result<Json<TypeResult>, ApiError> {
    Ok(Json(
        type_tab_with_frame_impl(&state, &id, &tab_id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/scroll`
pub async fn scroll_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<ScrollApiRequest>,
) -> Result<Json<ScrollResult>, ApiError> {
    Ok(Json(
        scroll_tab_with_frame_impl(&state, &id, &tab_id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/wait_for`
pub async fn wait_for_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<WaitForApiRequest>,
) -> Result<Json<WaitForResult>, ApiError> {
    Ok(Json(
        wait_for_tab_with_frame_impl(&state, &id, &tab_id, req.opts, req.frame).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_click_options_checks_selector_count_and_timeout() {
        let mut ok = ClickOptions::new("  #btn  ");
        validate_click_options(&mut ok).unwrap();
        assert_eq!(ok.selector, "#btn");

        let mut empty = ClickOptions::new("   ");
        assert_eq!(
            validate_click_options(&mut empty).unwrap_err().code(),
            "invalid_selector"
        );

        let mut zero_count = ClickOptions::new("#btn");
        zero_count.click_count = 0;
        assert_eq!(
            validate_click_options(&mut zero_count).unwrap_err().code(),
            "invalid_click_count"
        );

        let mut high_count = ClickOptions::new("#btn");
        high_count.click_count = 4;
        assert_eq!(
            validate_click_options(&mut high_count).unwrap_err().code(),
            "invalid_click_count"
        );

        let mut bad_timeout = ClickOptions::new("#btn");
        bad_timeout.timeout_ms = Some(0);
        assert_eq!(
            validate_click_options(&mut bad_timeout).unwrap_err().code(),
            "invalid_timeout_ms"
        );
    }

    #[test]
    fn validate_type_scroll_and_wait_for_options() {
        let mut bad_wpm = TypeOptions::new("#q", "hi");
        bad_wpm.wpm = Some(-10.0);
        assert_eq!(
            validate_type_options(&mut bad_wpm).unwrap_err().code(),
            "invalid_wpm"
        );

        let mut huge_text = TypeOptions::new("#q", "a".repeat(MAX_TYPE_TEXT_LEN + 1));
        assert_eq!(
            validate_type_options(&mut huge_text).unwrap_err().code(),
            "invalid_text_length"
        );

        let mut bad_scroll = ScrollOptions {
            to_top: true,
            to_bottom: true,
            ..Default::default()
        };
        assert_eq!(
            validate_scroll_options(&mut bad_scroll).unwrap_err().code(),
            "conflicting_scroll_options"
        );

        let mut empty_wait = WaitForOptions::default();
        assert_eq!(
            validate_wait_for_options(&mut empty_wait)
                .unwrap_err()
                .code(),
            "missing_wait_condition"
        );

        let mut ok_wait = WaitForOptions {
            selector: Some(" .ready ".to_string()),
            timeout_ms: Some(5_000),
            ..Default::default()
        };
        validate_wait_for_options(&mut ok_wait).unwrap();
        assert_eq!(ok_wait.selector.as_deref(), Some(".ready"));
    }
}
