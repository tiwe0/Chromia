//! Advanced high-level page and tab interaction handlers (`hover`, `press`,
//! `select_option`), shared by both REST endpoints
//! (`/api/v1/instances/{id}/...` and `/api/v1/instances/{id}/tabs/{tab_id}/...`)
//! and the WebSocket JSON-RPC protocol (`page.*` and `tab.*`).

use crate::AppState;
use crate::error::{ApiError, ApiJson};
use crate::routes::frames::validate_frame_target;
use crate::routes::interact::validate_optional_timeout_ms;
use axum::Json;
use axum::extract::{Path, State};
use chromia::host::{
    FrameTarget, HoverOptions, HoverResult, MAX_PRESS_REPEAT, PressOptions, PressResult,
    SelectOptionOptions, SelectOptionResult,
};
use serde::Deserialize;

/// REST request body for `/hover` and `/tabs/{tab_id}/hover` with optional `frame`.
#[derive(Debug, Deserialize)]
pub struct HoverApiRequest {
    #[serde(default)]
    pub frame: Option<FrameTarget>,
    #[serde(flatten)]
    pub opts: HoverOptions,
}

/// REST request body for `/press` and `/tabs/{tab_id}/press` with optional `frame`.
#[derive(Debug, Deserialize)]
pub struct PressApiRequest {
    #[serde(default)]
    pub frame: Option<FrameTarget>,
    #[serde(flatten)]
    pub opts: PressOptions,
}

/// REST request body for `/select_option` and `/tabs/{tab_id}/select_option` with optional `frame`.
#[derive(Debug, Deserialize)]
pub struct SelectOptionApiRequest {
    #[serde(default)]
    pub frame: Option<FrameTarget>,
    #[serde(flatten)]
    pub opts: SelectOptionOptions,
}

// ============================================================================
// Validation Helpers
// ============================================================================

pub(crate) fn validate_hover_options(opts: &mut HoverOptions) -> Result<(), ApiError> {
    opts.selector = opts.selector.trim().to_string();
    if opts.selector.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_selector",
            "selector cannot be empty",
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_press_options(opts: &mut PressOptions) -> Result<(), ApiError> {
    if opts.key.is_empty() || (opts.key.trim().is_empty() && opts.key != " ") {
        return Err(ApiError::bad_request("invalid_key", "key cannot be empty"));
    }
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
    if opts.repeat == 0 || opts.repeat > MAX_PRESS_REPEAT {
        return Err(ApiError::bad_request(
            "invalid_repeat",
            format!("repeat must be in 1..={MAX_PRESS_REPEAT}"),
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

pub(crate) fn validate_select_option_options(
    opts: &mut SelectOptionOptions,
) -> Result<(), ApiError> {
    opts.selector = opts.selector.trim().to_string();
    if opts.selector.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_selector",
            "selector cannot be empty",
        ));
    }
    if opts.values.is_empty() && opts.labels.is_empty() && opts.indices.is_empty() {
        return Err(ApiError::bad_request(
            "missing_select_criteria",
            "provide at least one of 'values', 'labels', or 'indices'",
        ));
    }
    validate_optional_timeout_ms(opts.timeout_ms)
}

// ============================================================================
// Shared Instance & Tab Interaction Implementations (REST + WebSocket)
// ============================================================================

/// Shared implementation for hovering an element on an instance's active tab
/// (optionally inside a targeted `iframe`).
pub async fn hover_instance_with_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: HoverOptions,
    frame: Option<FrameTarget>,
) -> Result<HoverResult, ApiError> {
    validate_hover_options(&mut opts)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => state.instances.frame_hover(id, target, opts).await?,
        None => state.instances.hover(id, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for pressing a key/chord on an instance's active tab
/// (optionally inside a targeted `iframe`).
pub async fn press_instance_with_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: PressOptions,
    frame: Option<FrameTarget>,
) -> Result<PressResult, ApiError> {
    validate_press_options(&mut opts)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => state.instances.frame_press(id, target, opts).await?,
        None => state.instances.press(id, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for selecting `<option>`(s) on an instance's active tab
/// (optionally inside a targeted `iframe`).
pub async fn select_option_instance_with_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: SelectOptionOptions,
    frame: Option<FrameTarget>,
) -> Result<SelectOptionResult, ApiError> {
    validate_select_option_options(&mut opts)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => {
            state
                .instances
                .frame_select_option(id, target, opts)
                .await?
        }
        None => state.instances.select_option(id, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for hovering an element inside a specific tab
/// (optionally inside a targeted `iframe`).
pub async fn hover_tab_with_frame_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: HoverOptions,
    frame: Option<FrameTarget>,
) -> Result<HoverResult, ApiError> {
    validate_hover_options(&mut opts)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => {
            state
                .instances
                .tab_frame_hover(instance_id, tab_id, target, opts)
                .await?
        }
        None => state.instances.tab_hover(instance_id, tab_id, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for pressing a key/chord inside a specific tab
/// (optionally inside a targeted `iframe`).
pub async fn press_tab_with_frame_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: PressOptions,
    frame: Option<FrameTarget>,
) -> Result<PressResult, ApiError> {
    validate_press_options(&mut opts)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => {
            state
                .instances
                .tab_frame_press(instance_id, tab_id, target, opts)
                .await?
        }
        None => state.instances.tab_press(instance_id, tab_id, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for selecting `<option>`(s) inside a specific tab
/// (optionally inside a targeted `iframe`).
pub async fn select_option_tab_with_frame_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: SelectOptionOptions,
    frame: Option<FrameTarget>,
) -> Result<SelectOptionResult, ApiError> {
    validate_select_option_options(&mut opts)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => {
            state
                .instances
                .tab_frame_select_option(instance_id, tab_id, target, opts)
                .await?
        }
        None => {
            state
                .instances
                .tab_select_option(instance_id, tab_id, opts)
                .await?
        }
    };
    Ok(res)
}

// ============================================================================
// REST Route Wrappers
// ============================================================================

/// `POST /api/v1/instances/{id}/hover`
pub async fn hover_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<HoverApiRequest>,
) -> Result<Json<HoverResult>, ApiError> {
    Ok(Json(
        hover_instance_with_frame_impl(&state, &id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/press`
pub async fn press_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<PressApiRequest>,
) -> Result<Json<PressResult>, ApiError> {
    Ok(Json(
        press_instance_with_frame_impl(&state, &id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/select_option`
pub async fn select_option_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<SelectOptionApiRequest>,
) -> Result<Json<SelectOptionResult>, ApiError> {
    Ok(Json(
        select_option_instance_with_frame_impl(&state, &id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/hover`
pub async fn hover_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<HoverApiRequest>,
) -> Result<Json<HoverResult>, ApiError> {
    Ok(Json(
        hover_tab_with_frame_impl(&state, &id, &tab_id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/press`
pub async fn press_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<PressApiRequest>,
) -> Result<Json<PressResult>, ApiError> {
    Ok(Json(
        press_tab_with_frame_impl(&state, &id, &tab_id, req.opts, req.frame).await?,
    ))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/select_option`
pub async fn select_option_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<SelectOptionApiRequest>,
) -> Result<Json<SelectOptionResult>, ApiError> {
    Ok(Json(
        select_option_tab_with_frame_impl(&state, &id, &tab_id, req.opts, req.frame).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_hover_press_and_select_option_options() {
        let mut hover_ok = HoverOptions::new("  .menu  ");
        validate_hover_options(&mut hover_ok).unwrap();
        assert_eq!(hover_ok.selector, ".menu");

        let mut hover_empty = HoverOptions::new("  ");
        assert_eq!(
            validate_hover_options(&mut hover_empty).unwrap_err().code(),
            "invalid_selector"
        );

        let mut press_empty_key = PressOptions::new("  ");
        assert_eq!(
            validate_press_options(&mut press_empty_key)
                .unwrap_err()
                .code(),
            "invalid_key"
        );

        // Literal Space key and modifier+Space chords must be preserved verbatim.
        let mut press_space = PressOptions::new(" ");
        validate_press_options(&mut press_space).unwrap();
        assert_eq!(press_space.key, " ");
        let mut press_shift_space = PressOptions::new("Shift+ ");
        validate_press_options(&mut press_shift_space).unwrap();
        assert_eq!(press_shift_space.key, "Shift+ ");

        let mut press_bad_sel = PressOptions::new("Enter");
        press_bad_sel.selector = Some("   ".to_string());
        assert_eq!(
            validate_press_options(&mut press_bad_sel)
                .unwrap_err()
                .code(),
            "invalid_selector"
        );

        let mut press_bad_repeat = PressOptions::new("ArrowDown");
        press_bad_repeat.repeat = MAX_PRESS_REPEAT + 1;
        assert_eq!(
            validate_press_options(&mut press_bad_repeat)
                .unwrap_err()
                .code(),
            "invalid_repeat"
        );

        let mut press_zero_repeat = PressOptions::new("ArrowDown");
        press_zero_repeat.repeat = 0;
        assert_eq!(
            validate_press_options(&mut press_zero_repeat)
                .unwrap_err()
                .code(),
            "invalid_repeat"
        );

        let mut sel_empty = SelectOptionOptions {
            selector: "#country".to_string(),
            values: Vec::new(),
            labels: Vec::new(),
            indices: Vec::new(),
            timeout_ms: None,
        };
        assert_eq!(
            validate_select_option_options(&mut sel_empty)
                .unwrap_err()
                .code(),
            "missing_select_criteria"
        );

        let mut sel_ok = SelectOptionOptions::by_value(" #country ", "jp");
        validate_select_option_options(&mut sel_ok).unwrap();
        assert_eq!(sel_ok.selector, "#country");
    }
}
