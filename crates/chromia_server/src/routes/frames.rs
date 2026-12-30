//! Same-origin & cross-origin `<iframe>` enumeration and frame-targeted
//! interaction handlers shared by both REST (`/api/v1/instances/{id}/frames`,
//! `/api/v1/instances/{id}/tabs/{tab_id}/frames`, and optional `frame` field on
//! interact/evaluate/query routes) and WebSocket JSON-RPC (`page.*`, `tab.*`).

use axum::Json;
use axum::extract::{Path, State};
use chromia::host::{
    ClickOptions, ClickResult, FrameInfo, FrameTarget, ScrollOptions, ScrollResult, TypeOptions,
    TypeResult, WaitForOptions, WaitForResult,
};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::error::ApiError;
use crate::routes::interact::{
    validate_click_options, validate_scroll_options, validate_type_options,
    validate_wait_for_options,
};

/// Response body for `GET /api/v1/instances/{id}/frames`,
/// `GET /api/v1/instances/{id}/tabs/{tab_id}/frames`, and WebSocket
/// `page.frames` / `tab.frames`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameListResponse {
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub frames: Vec<FrameInfo>,
    pub total: usize,
}

/// REST request body for `/click` with optional `frame` target.
#[derive(Debug, Clone, Deserialize)]
pub struct ClickApiRequest {
    #[serde(flatten)]
    pub opts: ClickOptions,
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// REST request body for `/type` with optional `frame` target.
#[derive(Debug, Clone, Deserialize)]
pub struct TypeApiRequest {
    #[serde(flatten)]
    pub opts: TypeOptions,
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// REST request body for `/scroll` with optional `frame` target.
#[derive(Debug, Clone, Deserialize)]
pub struct ScrollApiRequest {
    #[serde(flatten)]
    pub opts: ScrollOptions,
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// REST request body for `/wait_for` with optional `frame` target.
#[derive(Debug, Clone, Deserialize)]
pub struct WaitForApiRequest {
    #[serde(flatten)]
    pub opts: WaitForOptions,
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// Validate and normalize a [`FrameTarget`], mapping invalid criteria to HTTP 400.
pub(crate) fn validate_frame_target(target: &FrameTarget) -> Result<FrameTarget, ApiError> {
    target
        .normalized()
        .map_err(|e| ApiError::bad_request("invalid_frame_target", e.to_string()))
}

// ============================================================================
// Shared Frame Enumeration & Targeted Interaction Implementations (REST + WS)
// ============================================================================

/// Shared implementation for listing all active frames on an instance's active tab.
pub async fn list_frames_instance_impl(
    state: &AppState,
    id: &str,
) -> Result<FrameListResponse, ApiError> {
    let frames = state.instances.list_frames(id).await?;
    let total = frames.len();
    Ok(FrameListResponse {
        instance_id: id.to_string(),
        tab_id: None,
        frames,
        total,
    })
}

/// Shared implementation for listing all active frames inside a specific tab.
pub async fn list_frames_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
) -> Result<FrameListResponse, ApiError> {
    let frames = state.instances.tab_list_frames(instance_id, tab_id).await?;
    let total = frames.len();
    Ok(FrameListResponse {
        instance_id: instance_id.to_string(),
        tab_id: Some(tab_id.to_string()),
        frames,
        total,
    })
}

/// Shared implementation for clicking inside an optional target frame on an instance's active tab.
pub async fn click_instance_with_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: ClickOptions,
    frame: Option<FrameTarget>,
) -> Result<ClickResult, ApiError> {
    validate_click_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state.instances.frame_click(id, norm, opts).await?)
        }
        None => Ok(state.instances.click(id, opts).await?),
    }
}

/// Shared implementation for typing inside an optional target frame on an instance's active tab.
pub async fn type_instance_with_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: TypeOptions,
    frame: Option<FrameTarget>,
) -> Result<TypeResult, ApiError> {
    validate_type_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state.instances.frame_type_text(id, norm, opts).await?)
        }
        None => Ok(state.instances.type_text(id, opts).await?),
    }
}

/// Shared implementation for scrolling inside an optional target frame on an instance's active tab.
pub async fn scroll_instance_with_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: ScrollOptions,
    frame: Option<FrameTarget>,
) -> Result<ScrollResult, ApiError> {
    validate_scroll_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state.instances.frame_scroll(id, norm, opts).await?)
        }
        None => Ok(state.instances.scroll(id, opts).await?),
    }
}

/// Shared implementation for waiting inside an optional target frame on an instance's active tab.
pub async fn wait_for_instance_with_frame_impl(
    state: &AppState,
    id: &str,
    mut opts: WaitForOptions,
    frame: Option<FrameTarget>,
) -> Result<WaitForResult, ApiError> {
    validate_wait_for_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state.instances.frame_wait_for(id, norm, opts).await?)
        }
        None => Ok(state.instances.wait_for(id, opts).await?),
    }
}

/// Shared implementation for clicking inside an optional target frame in a specific tab.
pub async fn click_tab_with_frame_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: ClickOptions,
    frame: Option<FrameTarget>,
) -> Result<ClickResult, ApiError> {
    validate_click_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state
                .instances
                .tab_frame_click(instance_id, tab_id, norm, opts)
                .await?)
        }
        None => Ok(state.instances.tab_click(instance_id, tab_id, opts).await?),
    }
}

/// Shared implementation for typing inside an optional target frame in a specific tab.
pub async fn type_tab_with_frame_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: TypeOptions,
    frame: Option<FrameTarget>,
) -> Result<TypeResult, ApiError> {
    validate_type_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state
                .instances
                .tab_frame_type_text(instance_id, tab_id, norm, opts)
                .await?)
        }
        None => Ok(state
            .instances
            .tab_type_text(instance_id, tab_id, opts)
            .await?),
    }
}

/// Shared implementation for scrolling inside an optional target frame in a specific tab.
pub async fn scroll_tab_with_frame_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: ScrollOptions,
    frame: Option<FrameTarget>,
) -> Result<ScrollResult, ApiError> {
    validate_scroll_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state
                .instances
                .tab_frame_scroll(instance_id, tab_id, norm, opts)
                .await?)
        }
        None => Ok(state
            .instances
            .tab_scroll(instance_id, tab_id, opts)
            .await?),
    }
}

/// Shared implementation for waiting inside an optional target frame in a specific tab.
pub async fn wait_for_tab_with_frame_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut opts: WaitForOptions,
    frame: Option<FrameTarget>,
) -> Result<WaitForResult, ApiError> {
    validate_wait_for_options(&mut opts)?;
    match frame {
        Some(target) => {
            let norm = validate_frame_target(&target)?;
            Ok(state
                .instances
                .tab_frame_wait_for(instance_id, tab_id, norm, opts)
                .await?)
        }
        None => Ok(state
            .instances
            .tab_wait_for(instance_id, tab_id, opts)
            .await?),
    }
}

// ============================================================================
// REST Route Wrappers
// ============================================================================

/// `GET /api/v1/instances/{id}/frames`
pub async fn list_frames_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<FrameListResponse>, ApiError> {
    Ok(Json(list_frames_instance_impl(&state, &id).await?))
}

/// `GET /api/v1/instances/{id}/tabs/{tab_id}/frames`
pub async fn list_frames_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
) -> Result<Json<FrameListResponse>, ApiError> {
    Ok(Json(list_frames_tab_impl(&state, &id, &tab_id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_frame_target_rejects_empty_and_conflicting_specs() {
        let empty = FrameTarget::default();
        assert_eq!(
            validate_frame_target(&empty).unwrap_err().code(),
            "invalid_frame_target"
        );

        let conflict = FrameTarget {
            selector: Some("#a".into()),
            selector_chain: vec!["#a".into(), "#b".into()],
            ..Default::default()
        };
        assert_eq!(
            validate_frame_target(&conflict).unwrap_err().code(),
            "invalid_frame_target"
        );

        let ok = validate_frame_target(&FrameTarget {
            name: Some("  auth  ".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(ok.name.as_deref(), Some("auth"));
    }

    #[test]
    fn click_api_request_deserializes_with_and_without_frame() {
        let plain: ClickApiRequest = serde_json::from_str(r##"{"selector":"#btn"}"##).unwrap();
        assert!(plain.frame.is_none());
        assert_eq!(plain.opts.selector, "#btn");

        let framed: ClickApiRequest = serde_json::from_str(
            r##"{"selector":"#submit","frame":{"selector_chain":["iframe#outer","iframe#inner"]}}"##,
        )
        .unwrap();
        let target = framed.frame.expect("frame present");
        assert_eq!(target.selector_chain, vec!["iframe#outer", "iframe#inner"]);
    }
}
