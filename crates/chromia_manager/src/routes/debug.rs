//! Debug inspector REST handlers (`GET /api/v1/instances/{id}/diagnostics` and `/preview`),
//! compiled strictly under `#[cfg(feature = "debug")]`.

use crate::AppState;
use crate::error::{ApiError, ApiQuery, redact_proxy_urls_in_text};
use crate::routes::sanitize::{extract_html_title, sanitize_preview_html, valid_base_href};
use axum::Json;
use axum::extract::{Path, State};
use chromia::page_diagnostics::DiagnosticsSnapshot;
use serde::{Deserialize, Serialize};

/// Default maximum number of layout boxes returned by `/diagnostics`.
pub const DEFAULT_MAX_LAYOUT_BOXES: usize = 250;

/// Hard upper bound on layout boxes returned by `/diagnostics`.
pub const MAX_LAYOUT_BOXES: usize = 500;

/// Query parameters for `GET /api/v1/instances/{id}/diagnostics`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DiagnosticsQuery {
    #[serde(default)]
    pub max_boxes: Option<usize>,
}

/// Response payload for `GET /api/v1/instances/{id}/preview` and
/// `GET /api/v1/instances/{id}/tabs/{tab_id}/preview`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewResponse {
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub url: String,
    pub title: String,
    pub base_href: String,
    pub html: String,
    pub sandbox_html: String,
}

/// Clamps caller-supplied `max_boxes` to `1..=MAX_LAYOUT_BOXES` (default `250`).
pub fn clamp_max_boxes(requested: Option<usize>) -> usize {
    requested
        .unwrap_or(DEFAULT_MAX_LAYOUT_BOXES)
        .clamp(1, MAX_LAYOUT_BOXES)
}

/// Shared implementation for fetching live diagnostics (used by REST and WebSocket).
pub async fn get_diagnostics_impl(
    state: &AppState,
    id: &str,
    max_boxes: Option<usize>,
) -> Result<DiagnosticsSnapshot, ApiError> {
    let limit = clamp_max_boxes(max_boxes);
    let mut snapshot = state.instances.diagnostics(id, limit).await?;
    scrub_diagnostics_credentials(&mut snapshot);
    Ok(snapshot)
}

/// Shared implementation for fetching live diagnostics for a specific tab
/// (used by REST and WebSocket).
pub async fn get_tab_diagnostics_impl(
    state: &AppState,
    id: &str,
    tab_id: &str,
    max_boxes: Option<usize>,
) -> Result<DiagnosticsSnapshot, ApiError> {
    let limit = clamp_max_boxes(max_boxes);
    let mut snapshot = state.instances.tab_diagnostics(id, tab_id, limit).await?;
    scrub_diagnostics_credentials(&mut snapshot);
    Ok(snapshot)
}

/// `GET /api/v1/instances/{id}/diagnostics?max_boxes=250`
pub async fn get_instance_diagnostics(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<DiagnosticsQuery>,
) -> Result<Json<DiagnosticsSnapshot>, ApiError> {
    let snapshot = get_diagnostics_impl(&state, &id, query.max_boxes).await?;
    Ok(Json(snapshot))
}

/// `GET /api/v1/instances/{id}/tabs/{tab_id}/diagnostics?max_boxes=250`
pub async fn get_tab_diagnostics(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiQuery(query): ApiQuery<DiagnosticsQuery>,
) -> Result<Json<DiagnosticsSnapshot>, ApiError> {
    let snapshot = get_tab_diagnostics_impl(&state, &id, &tab_id, query.max_boxes).await?;
    Ok(Json(snapshot))
}

/// `GET /api/v1/instances/{id}/preview`
pub async fn get_instance_preview(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<PreviewResponse>, ApiError> {
    // Fetch HTML content before metadata so `HostError::NoPage` short-circuits immediately
    // and a concurrent navigation completion cannot pair new HTML with a stale/`None` URL.
    let html = state.instances.content(&id).await?;
    let info = state.instances.instance_info(&id).await?;
    let raw_url = info.current_url.unwrap_or_default();
    let title = match state.instances.evaluate(&id, "document.title").await {
        Ok(t) if !t.is_empty() => t,
        _ => extract_html_title(&html).unwrap_or_default(),
    };

    Ok(Json(build_preview_response(
        id, None, &raw_url, html, title,
    )))
}

/// `GET /api/v1/instances/{id}/tabs/{tab_id}/preview`
pub async fn get_tab_preview(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
) -> Result<Json<PreviewResponse>, ApiError> {
    // Fetch HTML content before metadata so `HostError::NoPage` / `TabNotFound` short-circuit
    // immediately and cannot pair new HTML with a stale URL.
    let html = state.instances.tab_content(&id, &tab_id).await?;
    let info = state.instances.tab_info(&id, &tab_id).await?;
    let raw_url = info.url.unwrap_or_default();
    let title = match state
        .instances
        .tab_evaluate(&id, &tab_id, "document.title")
        .await
    {
        Ok(t) if !t.is_empty() => t,
        _ => info
            .title
            .filter(|t| !t.is_empty())
            .or_else(|| extract_html_title(&html))
            .unwrap_or_default(),
    };

    Ok(Json(build_preview_response(
        id,
        Some(tab_id),
        &raw_url,
        html,
        title,
    )))
}

fn build_preview_response(
    instance_id: String,
    tab_id: Option<String>,
    raw_url: &str,
    html: String,
    title: String,
) -> PreviewResponse {
    let base_href = valid_base_href(raw_url).unwrap_or_default();
    let base_opt = (!base_href.is_empty()).then_some(base_href.as_str());
    let sandbox_html = sanitize_preview_html(&html, base_opt);
    let url = redact_proxy_urls_in_text(raw_url);

    PreviewResponse {
        instance_id,
        tab_id,
        url,
        title,
        base_href,
        html,
        sandbox_html,
    }
}

/// Defense-in-depth scrubbing of any embedded proxy credentials in diagnostic strings.
fn scrub_diagnostics_credentials(snapshot: &mut DiagnosticsSnapshot) {
    snapshot.url = redact_proxy_urls_in_text(&snapshot.url);
    for err in &mut snapshot.script_errors {
        *err = redact_proxy_urls_in_text(err);
    }
    for write in &mut snapshot.cookie_writes {
        *write = redact_proxy_urls_in_text(write);
    }
    for entry in &mut snapshot.console_logs {
        entry.text = redact_proxy_urls_in_text(&entry.text);
        for arg in &mut entry.args {
            *arg = redact_proxy_urls_in_text(arg);
        }
    }
    for req in &mut snapshot.fetch_log {
        req.url = redact_proxy_urls_in_text(&req.url);
        if let Some(err) = req.error.as_mut() {
            *err = redact_proxy_urls_in_text(err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_max_boxes_enforces_bounds_and_default() {
        assert_eq!(clamp_max_boxes(None), DEFAULT_MAX_LAYOUT_BOXES);
        assert_eq!(clamp_max_boxes(Some(0)), 1);
        assert_eq!(clamp_max_boxes(Some(120)), 120);
        assert_eq!(clamp_max_boxes(Some(50_000)), MAX_LAYOUT_BOXES);
    }
}
