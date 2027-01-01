//! Native `evaluate_json`, batch structured `extract`, `locator/*`, and
//! `handle/*` REST handlers and shared business logic (used by both REST routes
//! and WebSocket JSON-RPC in [`crate::ws`]).

use crate::AppState;
use crate::error::{ApiError, ApiJson};
use crate::routes::frames::validate_frame_target;
use crate::routes::instances::resolve_eval_timeout;
use crate::routes::interact::validate_optional_timeout_ms;
use crate::routes::locator_handle::{
    handle_click_instance, handle_click_tab, handle_hover_instance, handle_hover_tab,
    handle_inspect_instance, handle_inspect_tab, handle_scroll_into_view_instance,
    handle_scroll_into_view_tab, handle_valid_instance, handle_valid_tab,
};
use crate::types_locator::{
    EvaluateJsonRequest, EvaluateJsonResponse, LocatorClickRequest, LocatorCountResponse,
    LocatorHoverRequest, LocatorPressRequest, LocatorSelectOptionRequest, LocatorTypeRequest,
    LocatorWaitForRequest,
};
use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use chromia::host::{
    ClickResult, ElementHandle, ElementInfo, ExtractResult, ExtractSpec, HostError, HoverResult,
    LocatorClickOptions, LocatorHoverOptions, LocatorPressOptions, LocatorQuery,
    LocatorSelectOptions, LocatorTypeOptions, LocatorWaitOptions, MAX_PRESS_REPEAT,
    MAX_TYPE_TEXT_LEN, PressResult, ScrollIntoViewResult, SelectOptionResult, TypeResult,
    WaitForResult,
};

// ============================================================================
// Router Registration
// ============================================================================

/// Mounts all 17 instance-scoped and 17 tab-scoped `evaluate_json`, `extract`,
/// `locator/*`, and `handle/*` routes onto the protected API router.
pub fn mount_locator_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // Active-tab (instance-scoped) routes
        .route(
            "/api/v1/instances/{id}/evaluate_json",
            post(evaluate_json_instance),
        )
        .route("/api/v1/instances/{id}/extract", post(extract_instance))
        .route(
            "/api/v1/instances/{id}/locator/count",
            post(locator_count_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/inspect",
            post(locator_inspect_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/scroll_into_view",
            post(locator_scroll_into_view_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/click",
            post(locator_click_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/hover",
            post(locator_hover_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/type",
            post(locator_type_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/press",
            post(locator_press_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/select_option",
            post(locator_select_option_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/wait_for",
            post(locator_wait_for_instance),
        )
        .route(
            "/api/v1/instances/{id}/locator/handle",
            post(locator_handle_instance),
        )
        .route(
            "/api/v1/instances/{id}/handle/valid",
            post(handle_valid_instance),
        )
        .route(
            "/api/v1/instances/{id}/handle/inspect",
            post(handle_inspect_instance),
        )
        .route(
            "/api/v1/instances/{id}/handle/scroll_into_view",
            post(handle_scroll_into_view_instance),
        )
        .route(
            "/api/v1/instances/{id}/handle/click",
            post(handle_click_instance),
        )
        .route(
            "/api/v1/instances/{id}/handle/hover",
            post(handle_hover_instance),
        )
        // Tab-scoped routes
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/evaluate_json",
            post(evaluate_json_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/extract",
            post(extract_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/count",
            post(locator_count_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/inspect",
            post(locator_inspect_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/scroll_into_view",
            post(locator_scroll_into_view_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/click",
            post(locator_click_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/hover",
            post(locator_hover_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/type",
            post(locator_type_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/press",
            post(locator_press_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/select_option",
            post(locator_select_option_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/wait_for",
            post(locator_wait_for_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/locator/handle",
            post(locator_handle_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/handle/valid",
            post(handle_valid_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/handle/inspect",
            post(handle_inspect_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/handle/scroll_into_view",
            post(handle_scroll_into_view_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/handle/click",
            post(handle_click_tab),
        )
        .route(
            "/api/v1/instances/{id}/tabs/{tab_id}/handle/hover",
            post(handle_hover_tab),
        )
}

// ============================================================================
// Validation Helpers
// ============================================================================

pub(crate) fn validate_locator_query(query: &mut LocatorQuery) -> Result<(), ApiError> {
    if let Some(ref frame) = query.frame {
        query.frame = Some(validate_frame_target(frame)?);
    }
    query.validate().map_err(HostError::from)?;
    Ok(())
}

pub(crate) fn validate_locator_click_options(opts: &LocatorClickOptions) -> Result<(), ApiError> {
    if opts.click_count == 0 || opts.click_count > 3 {
        return Err(ApiError::bad_request(
            "invalid_click_count",
            "click_count must be in 1..=3",
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_locator_hover_options(opts: &LocatorHoverOptions) -> Result<(), ApiError> {
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_locator_type_options(opts: &LocatorTypeOptions) -> Result<(), ApiError> {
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

pub(crate) fn validate_locator_press_options(opts: &LocatorPressOptions) -> Result<(), ApiError> {
    if opts.key.is_empty() || (opts.key.trim().is_empty() && opts.key != " ") {
        return Err(ApiError::bad_request("invalid_key", "key cannot be empty"));
    }
    if opts.repeat == 0 || opts.repeat > MAX_PRESS_REPEAT {
        return Err(ApiError::bad_request(
            "invalid_repeat",
            format!("repeat must be in 1..={MAX_PRESS_REPEAT}"),
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_locator_select_options(opts: &LocatorSelectOptions) -> Result<(), ApiError> {
    if opts.values.is_empty() && opts.labels.is_empty() && opts.indices.is_empty() {
        return Err(ApiError::bad_request(
            "missing_select_criteria",
            "provide at least one of 'value'/'values', 'label'/'labels', or 'index'/'indices'",
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_locator_wait_options(opts: &LocatorWaitOptions) -> Result<(), ApiError> {
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_extract_spec(spec: &mut ExtractSpec) -> Result<(), ApiError> {
    if let Some(ref frame) = spec.frame {
        spec.frame = Some(validate_frame_target(frame)?);
    }
    spec.validate().map_err(HostError::from)?;
    Ok(())
}

// ============================================================================
// Shared Instance & Tab Implementations (REST + WebSocket)
// ============================================================================

/// Shared implementation for native V8 `evaluate_json` on an active tab or `tab_id`.
pub async fn evaluate_json_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    req: EvaluateJsonRequest,
) -> Result<EvaluateJsonResponse, ApiError> {
    let timeout = resolve_eval_timeout(req.timeout_ms, req.await_promise)?;
    let frame = req.frame.as_ref().map(validate_frame_target).transpose()?;
    let result = match (tab_id, frame) {
        (Some(tid), Some(target)) => {
            state
                .instances
                .tab_evaluate_json_in_frame(
                    id,
                    tid,
                    target,
                    &req.script,
                    req.await_promise,
                    timeout,
                )
                .await?
        }
        (Some(tid), None) => {
            state
                .instances
                .tab_evaluate_json_with_options(id, tid, &req.script, req.await_promise, timeout)
                .await?
        }
        (None, Some(target)) => {
            state
                .instances
                .evaluate_json_in_frame(id, target, &req.script, req.await_promise, timeout)
                .await?
        }
        (None, None) => {
            state
                .instances
                .evaluate_json_with_options(id, &req.script, req.await_promise, timeout)
                .await?
        }
    };
    Ok(EvaluateJsonResponse { result })
}

/// Shared implementation for native batch structured `extract`.
pub async fn extract_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut spec: ExtractSpec,
) -> Result<ExtractResult, ApiError> {
    validate_extract_spec(&mut spec)?;
    let res = match tab_id {
        Some(tid) => state.instances.tab_extract(id, tid, spec).await?,
        None => state.instances.extract(id, spec).await?,
    };
    Ok(res)
}

/// Shared implementation for `locator_count`.
pub async fn locator_count_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
) -> Result<LocatorCountResponse, ApiError> {
    validate_locator_query(&mut query)?;
    let count = match tab_id {
        Some(tid) => state.instances.tab_locator_count(id, tid, query).await?,
        None => state.instances.locator_count(id, query).await?,
    };
    Ok(LocatorCountResponse { count })
}

/// Shared implementation for `locator_inspect`.
pub async fn locator_inspect_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
) -> Result<ElementInfo, ApiError> {
    validate_locator_query(&mut query)?;
    let info = match tab_id {
        Some(tid) => state.instances.tab_locator_inspect(id, tid, query).await?,
        None => state.instances.locator_inspect(id, query).await?,
    };
    Ok(info)
}

/// Shared implementation for `locator_scroll_into_view`.
pub async fn locator_scroll_into_view_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
) -> Result<ScrollIntoViewResult, ApiError> {
    validate_locator_query(&mut query)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_scroll_into_view(id, tid, query)
                .await?
        }
        None => state.instances.locator_scroll_into_view(id, query).await?,
    };
    Ok(res)
}

/// Shared implementation for `locator_click`.
pub async fn locator_click_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
    opts: LocatorClickOptions,
) -> Result<ClickResult, ApiError> {
    validate_locator_query(&mut query)?;
    validate_locator_click_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_click(id, tid, query, opts)
                .await?
        }
        None => state.instances.locator_click(id, query, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for `locator_hover`.
pub async fn locator_hover_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
    opts: LocatorHoverOptions,
) -> Result<HoverResult, ApiError> {
    validate_locator_query(&mut query)?;
    validate_locator_hover_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_hover(id, tid, query, opts)
                .await?
        }
        None => state.instances.locator_hover(id, query, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for `locator_type`.
pub async fn locator_type_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
    opts: LocatorTypeOptions,
) -> Result<TypeResult, ApiError> {
    validate_locator_query(&mut query)?;
    validate_locator_type_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_type(id, tid, query, opts)
                .await?
        }
        None => state.instances.locator_type(id, query, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for `locator_press`.
pub async fn locator_press_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
    opts: LocatorPressOptions,
) -> Result<PressResult, ApiError> {
    validate_locator_query(&mut query)?;
    validate_locator_press_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_press(id, tid, query, opts)
                .await?
        }
        None => state.instances.locator_press(id, query, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for `locator_select_option`.
pub async fn locator_select_option_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
    opts: LocatorSelectOptions,
) -> Result<SelectOptionResult, ApiError> {
    validate_locator_query(&mut query)?;
    validate_locator_select_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_select_option(id, tid, query, opts)
                .await?
        }
        None => {
            state
                .instances
                .locator_select_option(id, query, opts)
                .await?
        }
    };
    Ok(res)
}

/// Shared implementation for `locator_wait_for`.
pub async fn locator_wait_for_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
    opts: LocatorWaitOptions,
) -> Result<WaitForResult, ApiError> {
    validate_locator_query(&mut query)?;
    validate_locator_wait_options(&opts)?;
    let res = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_wait_for(id, tid, query, opts)
                .await?
        }
        None => state.instances.locator_wait_for(id, query, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for `locator_resolve_handle`.
pub async fn locator_resolve_handle_impl(
    state: &AppState,
    id: &str,
    tab_id: Option<&str>,
    mut query: LocatorQuery,
) -> Result<ElementHandle, ApiError> {
    validate_locator_query(&mut query)?;
    let handle = match tab_id {
        Some(tid) => {
            state
                .instances
                .tab_locator_resolve_handle(id, tid, query)
                .await?
        }
        None => state.instances.locator_resolve_handle(id, query).await?,
    };
    Ok(handle)
}

// ============================================================================
// REST Route Wrappers (Active-Tab & Tab-Scoped Pairs)
// ============================================================================

macro_rules! rest_locator_pair {
    ($inst_fn:ident, $tab_fn:ident, $req_ty:ty, $resp_ty:ty, $call:expr) => {
        pub async fn $inst_fn(
            State(state): State<AppState>,
            Path(id): Path<String>,
            ApiJson(req): ApiJson<$req_ty>,
        ) -> Result<Json<$resp_ty>, ApiError> {
            let f = $call;
            Ok(Json(f(&state, &id, None, req).await?))
        }

        pub async fn $tab_fn(
            State(state): State<AppState>,
            Path((id, tab_id)): Path<(String, String)>,
            ApiJson(req): ApiJson<$req_ty>,
        ) -> Result<Json<$resp_ty>, ApiError> {
            let f = $call;
            Ok(Json(f(&state, &id, Some(tab_id.as_str()), req).await?))
        }
    };
}

rest_locator_pair!(
    evaluate_json_instance,
    evaluate_json_tab,
    EvaluateJsonRequest,
    EvaluateJsonResponse,
    |s, id, tid, req| evaluate_json_impl(s, id, tid, req)
);

rest_locator_pair!(
    extract_instance,
    extract_tab,
    ExtractSpec,
    ExtractResult,
    |s, id, tid, req| extract_impl(s, id, tid, req)
);

rest_locator_pair!(
    locator_count_instance,
    locator_count_tab,
    LocatorQuery,
    LocatorCountResponse,
    |s, id, tid, req| locator_count_impl(s, id, tid, req)
);

rest_locator_pair!(
    locator_inspect_instance,
    locator_inspect_tab,
    LocatorQuery,
    ElementInfo,
    |s, id, tid, req| locator_inspect_impl(s, id, tid, req)
);

rest_locator_pair!(
    locator_scroll_into_view_instance,
    locator_scroll_into_view_tab,
    LocatorQuery,
    ScrollIntoViewResult,
    |s, id, tid, req| locator_scroll_into_view_impl(s, id, tid, req)
);

rest_locator_pair!(
    locator_click_instance,
    locator_click_tab,
    LocatorClickRequest,
    ClickResult,
    |s, id, tid, req: LocatorClickRequest| locator_click_impl(s, id, tid, req.query, req.opts)
);

rest_locator_pair!(
    locator_hover_instance,
    locator_hover_tab,
    LocatorHoverRequest,
    HoverResult,
    |s, id, tid, req: LocatorHoverRequest| locator_hover_impl(s, id, tid, req.query, req.opts)
);

rest_locator_pair!(
    locator_type_instance,
    locator_type_tab,
    LocatorTypeRequest,
    TypeResult,
    |s, id, tid, req: LocatorTypeRequest| locator_type_impl(s, id, tid, req.query, req.opts)
);

rest_locator_pair!(
    locator_press_instance,
    locator_press_tab,
    LocatorPressRequest,
    PressResult,
    |s, id, tid, req: LocatorPressRequest| locator_press_impl(s, id, tid, req.query, req.opts)
);

rest_locator_pair!(
    locator_select_option_instance,
    locator_select_option_tab,
    LocatorSelectOptionRequest,
    SelectOptionResult,
    |s, id, tid, req: LocatorSelectOptionRequest| {
        let (query, opts) = req.into_query_and_options();
        locator_select_option_impl(s, id, tid, query, opts)
    }
);

rest_locator_pair!(
    locator_wait_for_instance,
    locator_wait_for_tab,
    LocatorWaitForRequest,
    WaitForResult,
    |s, id, tid, req: LocatorWaitForRequest| locator_wait_for_impl(s, id, tid, req.query, req.opts)
);

rest_locator_pair!(
    locator_handle_instance,
    locator_handle_tab,
    LocatorQuery,
    ElementHandle,
    |s, id, tid, req| locator_resolve_handle_impl(s, id, tid, req)
);

#[cfg(test)]
mod tests {
    use super::*;
    use chromia::host::MAX_INTERACT_TIMEOUT_MS;

    #[test]
    fn locator_validators_enforce_bounds() {
        let mut bad_q = LocatorQuery::default();
        assert_eq!(
            validate_locator_query(&mut bad_q).unwrap_err().code(),
            "invalid_config"
        );

        let bad_click = LocatorClickOptions {
            click_count: 0,
            ..Default::default()
        };
        assert_eq!(
            validate_locator_click_options(&bad_click)
                .unwrap_err()
                .code(),
            "invalid_click_count"
        );

        let bad_type = LocatorTypeOptions {
            text: "a".repeat(MAX_TYPE_TEXT_LEN + 1),
            clear: false,
            press_enter: false,
            humanize: true,
            wpm: None,
            timeout_ms: None,
        };
        assert_eq!(
            validate_locator_type_options(&bad_type).unwrap_err().code(),
            "invalid_text_length"
        );

        let bad_wpm = LocatorTypeOptions {
            wpm: Some(0.0),
            ..LocatorTypeOptions::new("hi")
        };
        assert_eq!(
            validate_locator_type_options(&bad_wpm).unwrap_err().code(),
            "invalid_wpm"
        );

        let bad_press = LocatorPressOptions::new("   ");
        assert_eq!(
            validate_locator_press_options(&bad_press)
                .unwrap_err()
                .code(),
            "invalid_key"
        );

        let space_press = LocatorPressOptions::new(" ");
        validate_locator_press_options(&space_press).unwrap();

        let bad_repeat = LocatorPressOptions {
            repeat: MAX_PRESS_REPEAT + 1,
            ..LocatorPressOptions::new("Enter")
        };
        assert_eq!(
            validate_locator_press_options(&bad_repeat)
                .unwrap_err()
                .code(),
            "invalid_repeat"
        );

        let empty_select = LocatorSelectOptions::default();
        assert_eq!(
            validate_locator_select_options(&empty_select)
                .unwrap_err()
                .code(),
            "missing_select_criteria"
        );

        let bad_wait = LocatorWaitOptions::attached().with_timeout_ms(MAX_INTERACT_TIMEOUT_MS + 1);
        assert_eq!(
            validate_locator_wait_options(&bad_wait).unwrap_err().code(),
            "invalid_timeout_ms"
        );
    }
}
