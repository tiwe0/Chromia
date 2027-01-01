//! File upload (`set_input_files`) and download stream capture (`downloads`,
//! `wait_for_download`) handlers shared by REST endpoints and the WebSocket
//! JSON-RPC protocol (`page.set_input_files`, `tab.set_input_files`,
//! `downloads.{list,clear,wait}`).
//!
//! Security contract:
//! - Remote REST/WS callers MUST ONLY pass in-memory base64 payloads
//!   (`{ name, mime_type?, content_base64 }`). Any attempt to supply a server
//!   filesystem `path` is rejected with `400 Bad Request`
//!   (`filesystem_path_forbidden`).
//! - Pre-decode base64 length, per-file (`16 MiB`), cumulative (`32 MiB`), and
//!   file-count (`16`) bounds are validated BEFORE dispatching to V8.
//! - Raw file/download bytes and cookies are NEVER logged.

use crate::AppState;
use crate::error::{ApiError, ApiJson, ApiQuery};
use crate::routes::frames::validate_frame_target;
use axum::Json;
use axum::extract::{Path, State};
use chromia::host::{
    CapturedDownload, DownloadQuery, FrameTarget, InputFilePayload, MAX_INTERACT_TIMEOUT_MS,
    MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_FILES, MAX_UPLOAD_TOTAL_BYTES,
    MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS, SetInputFilesOptions, SetInputFilesResult, UrlPattern,
    WaitForDownloadOptions,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Route-specific HTTP body cap for `/set_input_files` endpoints (`48 MiB`),
/// comfortably fitting `32 MiB` decoded files in base64 (`~42.7 MiB`) + JSON
/// overhead while ensuring oversized payloads still fail with `400 Bad Request`
/// rather than unbounded allocation.
pub const MAX_SET_INPUT_FILES_HTTP_BODY_BYTES: usize = 48 * 1024 * 1024;

/// Remote-safe input file payload accepted over REST and WebSocket.
///
/// Explicitly inspects `path` / `file_path` / `filepath` solely to reject
/// remote filesystem access attempts with a clear `400 Bad Request`.
#[derive(Debug, Clone, Deserialize)]
pub struct RestInputFilePayload {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default, alias = "file_path", alias = "filepath")]
    pub path: Option<Value>,
}

/// Request payload for `POST /api/v1/instances/{id}/set_input_files` and
/// `POST /api/v1/instances/{id}/tabs/{tab_id}/set_input_files`.
#[derive(Debug, Clone, Deserialize)]
pub struct RestSetInputFilesRequest {
    pub selector: String,
    #[serde(default)]
    pub files: Vec<RestInputFilePayload>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// Query string parameters for `GET /api/v1/instances/{id}/downloads`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DownloadsListQuery {
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub filename_pattern: Option<String>,
    #[serde(default)]
    pub filename_glob: Option<String>,
    #[serde(default)]
    pub filename_regex: Option<String>,
    #[serde(default)]
    pub drain: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Response body for `GET /api/v1/instances/{id}/downloads` and WS `downloads.list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadsListResponse {
    pub instance_id: String,
    pub downloads: Vec<CapturedDownload>,
    pub total: usize,
}

/// Response body for `DELETE /api/v1/instances/{id}/downloads` and WS `downloads.clear`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClearDownloadsResponse {
    pub cleared: bool,
    pub count: usize,
    pub instance_id: String,
}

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

/// Validate a remote REST/WS `set_input_files` payload and convert it into a
/// validated [`SetInputFilesOptions`] without ever touching the server filesystem.
pub(crate) fn validate_rest_set_input_files(
    req: RestSetInputFilesRequest,
) -> Result<SetInputFilesOptions, ApiError> {
    let selector = req.selector.trim().to_string();
    if selector.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_selector",
            "selector cannot be empty",
        ));
    }
    match req.timeout_ms {
        Some(0) => {
            return Err(ApiError::bad_request(
                "invalid_timeout_ms",
                "timeout_ms must be greater than 0",
            ));
        }
        Some(ms) if ms > MAX_INTERACT_TIMEOUT_MS => {
            return Err(ApiError::bad_request(
                "invalid_timeout_ms",
                format!("timeout_ms must not exceed {MAX_INTERACT_TIMEOUT_MS}"),
            ));
        }
        _ => {}
    }
    if req.files.len() > MAX_UPLOAD_FILES {
        return Err(ApiError::bad_request(
            "too_many_files",
            format!("files count exceeds maximum of {MAX_UPLOAD_FILES}"),
        ));
    }

    let mut payloads = Vec::with_capacity(req.files.len());
    for file in req.files {
        if file.path.is_some() {
            return Err(ApiError::bad_request(
                "filesystem_path_forbidden",
                "filesystem paths are not permitted over REST/WS; supply in-memory content_base64",
            ));
        }
        let Some(content_base64) = file.content_base64 else {
            return Err(ApiError::bad_request(
                "missing_content_base64",
                "each file entry must provide 'content_base64'",
            ));
        };
        payloads.push(InputFilePayload {
            name: file.name,
            mime_type: file.mime_type,
            content_base64,
        });
    }

    let opts = SetInputFilesOptions {
        selector,
        files: payloads,
        timeout_ms: req.timeout_ms,
    };

    // Perform strict pre-decode length check, base64 decoding, per-file/total
    // byte bounds, and filename sanitization before dispatching to V8.
    opts.validate_and_decode().map_err(|err| {
        let msg = err.to_string();
        let lower = msg.to_ascii_lowercase();
        if lower.contains("invalid base64") {
            ApiError::bad_request("invalid_base64", msg)
        } else if lower.contains("exceeds maximum")
            || lower.contains(&MAX_UPLOAD_FILE_BYTES.to_string())
            || lower.contains(&MAX_UPLOAD_TOTAL_BYTES.to_string())
        {
            ApiError::bad_request("upload_too_large", msg)
        } else if lower.contains("too many files") {
            ApiError::bad_request("too_many_files", msg)
        } else {
            ApiError::bad_request("invalid_file_payload", msg)
        }
    })?;

    Ok(opts)
}

pub(crate) fn rest_downloads_query_to_host(
    raw: DownloadsListQuery,
) -> Result<DownloadQuery, ApiError> {
    let sub = normalize_optional_id(raw.filename_pattern);
    let glob = normalize_optional_id(raw.filename_glob);
    let regex = normalize_optional_id(raw.filename_regex);

    let pattern_count =
        usize::from(sub.is_some()) + usize::from(glob.is_some()) + usize::from(regex.is_some());
    if pattern_count > 1 {
        return Err(ApiError::bad_request(
            "conflicting_filename_pattern",
            "provide at most one of filename_pattern, filename_glob, or filename_regex",
        ));
    }
    let filename_pattern = if let Some(s) = sub {
        Some(UrlPattern::Substring(s))
    } else if let Some(g) = glob {
        Some(UrlPattern::Glob(g))
    } else {
        regex.map(UrlPattern::Regex)
    };
    if let Some(ref pat) = filename_pattern {
        pat.compile()
            .map_err(|e| ApiError::bad_request("invalid_filename_pattern", e.to_string()))?;
    }

    Ok(DownloadQuery {
        tab_id: normalize_optional_id(raw.tab_id),
        since_seq: raw.since_seq,
        filename_pattern,
        drain: raw.drain,
        limit: raw.limit,
    })
}

pub(crate) fn validate_wait_for_download_options(
    opts: &mut WaitForDownloadOptions,
) -> Result<(), ApiError> {
    opts.tab_id = normalize_optional_id(opts.tab_id.take());
    match opts.timeout_ms {
        Some(0) => {
            return Err(ApiError::bad_request(
                "invalid_timeout_ms",
                "timeout_ms must be greater than 0",
            ));
        }
        Some(ms) if ms > MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS => {
            return Err(ApiError::bad_request(
                "invalid_timeout_ms",
                format!("timeout_ms must not exceed {MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS}"),
            ));
        }
        _ => {}
    }
    if let Some(ref pat) = opts.filename_pattern {
        pat.compile()
            .map_err(|e| ApiError::bad_request("invalid_filename_pattern", e.to_string()))?;
    }
    if let Some(ref pat) = opts.url_pattern {
        pat.compile()
            .map_err(|e| ApiError::bad_request("invalid_url_pattern", e.to_string()))?;
    }
    Ok(())
}

// ============================================================================
// Shared Implementations (REST + WebSocket)
// ============================================================================

/// Shared implementation for setting `<input type="file">` files on an
/// instance's active tab (optionally inside a targeted `iframe`).
pub async fn set_input_files_instance_impl(
    state: &AppState,
    id: &str,
    mut req: RestSetInputFilesRequest,
) -> Result<SetInputFilesResult, ApiError> {
    let frame = req.frame.take();
    let opts = validate_rest_set_input_files(req)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => {
            state
                .instances
                .frame_set_input_files(id, target, opts)
                .await?
        }
        None => state.instances.set_input_files(id, opts).await?,
    };
    Ok(res)
}

/// Shared implementation for setting `<input type="file">` files inside a
/// specific tab (optionally inside a targeted `iframe`).
pub async fn set_input_files_tab_impl(
    state: &AppState,
    instance_id: &str,
    tab_id: &str,
    mut req: RestSetInputFilesRequest,
) -> Result<SetInputFilesResult, ApiError> {
    let frame = req.frame.take();
    let opts = validate_rest_set_input_files(req)?;
    let frame = frame.as_ref().map(validate_frame_target).transpose()?;
    let res = match frame {
        Some(target) => {
            state
                .instances
                .tab_frame_set_input_files(instance_id, tab_id, target, opts)
                .await?
        }
        None => {
            state
                .instances
                .tab_set_input_files(instance_id, tab_id, opts)
                .await?
        }
    };
    Ok(res)
}

/// Shared implementation for querying (and optionally draining) captured
/// downloads for an instance.
pub async fn list_downloads_impl(
    state: &AppState,
    id: &str,
    mut query: DownloadQuery,
) -> Result<DownloadsListResponse, ApiError> {
    query.tab_id = normalize_optional_id(query.tab_id.take());
    if let Some(ref pat) = query.filename_pattern {
        pat.compile()
            .map_err(|e| ApiError::bad_request("invalid_filename_pattern", e.to_string()))?;
    }
    let downloads = state.instances.get_downloads(id, &query).await?;
    let total = downloads.len();
    Ok(DownloadsListResponse {
        instance_id: id.to_string(),
        downloads,
        total,
    })
}

/// Shared implementation for clearing all retained downloads for an instance.
pub async fn clear_downloads_impl(
    state: &AppState,
    id: &str,
) -> Result<ClearDownloadsResponse, ApiError> {
    let count = state.instances.clear_downloads(id).await?;
    Ok(ClearDownloadsResponse {
        cleared: true,
        count,
        instance_id: id.to_string(),
    })
}

/// Shared implementation for awaiting the next matching download on an instance.
pub async fn wait_for_download_impl(
    state: &AppState,
    id: &str,
    mut opts: WaitForDownloadOptions,
) -> Result<CapturedDownload, ApiError> {
    validate_wait_for_download_options(&mut opts)?;
    let dl = state.instances.wait_for_download(id, opts).await?;
    Ok(dl)
}

// ============================================================================
// REST Endpoint Handlers
// ============================================================================

/// `POST /api/v1/instances/{id}/set_input_files`
pub async fn set_input_files_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<RestSetInputFilesRequest>,
) -> Result<Json<SetInputFilesResult>, ApiError> {
    Ok(Json(set_input_files_instance_impl(&state, &id, req).await?))
}

/// `POST /api/v1/instances/{id}/tabs/{tab_id}/set_input_files`
pub async fn set_input_files_tab(
    State(state): State<AppState>,
    Path((id, tab_id)): Path<(String, String)>,
    ApiJson(req): ApiJson<RestSetInputFilesRequest>,
) -> Result<Json<SetInputFilesResult>, ApiError> {
    Ok(Json(
        set_input_files_tab_impl(&state, &id, &tab_id, req).await?,
    ))
}

/// `GET /api/v1/instances/{id}/downloads`
pub async fn list_downloads(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiQuery(raw): ApiQuery<DownloadsListQuery>,
) -> Result<Json<DownloadsListResponse>, ApiError> {
    let query = rest_downloads_query_to_host(raw)?;
    Ok(Json(list_downloads_impl(&state, &id, query).await?))
}

/// `DELETE /api/v1/instances/{id}/downloads`
pub async fn clear_downloads(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ClearDownloadsResponse>, ApiError> {
    Ok(Json(clear_downloads_impl(&state, &id).await?))
}

/// `POST /api/v1/instances/{id}/wait_for_download`
pub async fn wait_for_download(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ApiJson(opts): ApiJson<WaitForDownloadOptions>,
) -> Result<Json<CapturedDownload>, ApiError> {
    Ok(Json(wait_for_download_impl(&state, &id, opts).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rest_upload_validation_blocks_paths_bad_base64_and_oversized_payloads() {
        let with_path: RestSetInputFilesRequest = serde_json::from_value(json!({
            "selector": "#f",
            "files": [{ "name": "passwd", "path": "/etc/passwd", "content_base64": "YQ==" }]
        }))
        .unwrap();
        assert_eq!(
            validate_rest_set_input_files(with_path).unwrap_err().code(),
            "filesystem_path_forbidden"
        );

        let bad_b64: RestSetInputFilesRequest = serde_json::from_value(json!({
            "selector": "#f",
            "files": [{ "name": "bad.bin", "content_base64": "%%%invalid%%%" }]
        }))
        .unwrap();
        assert_eq!(
            validate_rest_set_input_files(bad_b64).unwrap_err().code(),
            "invalid_base64"
        );

        let oversized_b64 = "A".repeat((MAX_UPLOAD_FILE_BYTES / 3 + 4) * 4);
        let too_big: RestSetInputFilesRequest = serde_json::from_value(json!({
            "selector": "#f",
            "files": [{ "name": "huge.bin", "content_base64": oversized_b64 }]
        }))
        .unwrap();
        assert_eq!(
            validate_rest_set_input_files(too_big).unwrap_err().code(),
            "upload_too_large"
        );

        let empty_clear: RestSetInputFilesRequest = serde_json::from_value(json!({
            "selector": " #f ",
            "files": []
        }))
        .unwrap();
        let ok = validate_rest_set_input_files(empty_clear).unwrap();
        assert_eq!(ok.selector, "#f");
        assert!(ok.files.is_empty());
    }

    #[test]
    fn wait_for_download_validation_bounds_timeout_and_patterns() {
        let mut zero = WaitForDownloadOptions {
            timeout_ms: Some(0),
            ..Default::default()
        };
        assert_eq!(
            validate_wait_for_download_options(&mut zero)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );

        let mut huge = WaitForDownloadOptions {
            timeout_ms: Some(MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS + 1),
            ..Default::default()
        };
        assert_eq!(
            validate_wait_for_download_options(&mut huge)
                .unwrap_err()
                .code(),
            "invalid_timeout_ms"
        );

        let conflict = DownloadsListQuery {
            filename_pattern: Some("a".into()),
            filename_glob: Some("*.csv".into()),
            ..Default::default()
        };
        assert_eq!(
            rest_downloads_query_to_host(conflict).unwrap_err().code(),
            "conflicting_filename_pattern"
        );
    }
}
