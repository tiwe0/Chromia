//! WebSocket JSON-RPC handlers for Wave III file uploads and download stream
//! capture (`page.set_input_files`, `tab.set_input_files`, `downloads.list`,
//! `downloads.clear`, `downloads.wait`).
//!
//! Enforces the same in-memory base64-only security contract as REST (rejects
//! any filesystem `path` parameter with `filesystem_path_forbidden`).

use crate::AppState;
use crate::error::ApiError;
use crate::routes::files::{
    RestSetInputFilesRequest, clear_downloads_impl, list_downloads_impl,
    set_input_files_instance_impl, set_input_files_tab_impl, wait_for_download_impl,
};
use crate::ws::{parse_params, require_tab_id, resolve_instance_id, to_json_value};
use chromia::host::{DownloadQuery, WaitForDownloadOptions};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize)]
struct WsDownloadsInstanceParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WsPageSetInputFilesParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    req: RestSetInputFilesRequest,
}

#[derive(Debug, Deserialize)]
struct WsTabSetInputFilesParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(flatten)]
    req: RestSetInputFilesRequest,
}

#[derive(Debug, Deserialize)]
struct WsDownloadsListParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    query: DownloadQuery,
}

#[derive(Debug, Deserialize)]
struct WsDownloadsWaitParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    opts: WaitForDownloadOptions,
}

/// Attempts to dispatch a Wave III file upload or download WebSocket RPC
/// method. Returns `None` if `method` is not a file-transfer method.
pub(crate) async fn dispatch_files_method(
    state: &AppState,
    bound_instance_id: Option<&str>,
    method: &str,
    params: Value,
) -> Option<Result<Value, ApiError>> {
    match method {
        "page.set_input_files" => Some(
            async {
                let p: WsPageSetInputFilesParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = set_input_files_instance_impl(state, &inst_id, p.req).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.set_input_files" => Some(
            async {
                let p: WsTabSetInputFilesParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp = set_input_files_tab_impl(state, &inst_id, &tab_id, p.req).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "downloads.list" => Some(
            async {
                let p: WsDownloadsListParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = list_downloads_impl(state, &inst_id, p.query).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "downloads.clear" => Some(
            async {
                let p: WsDownloadsInstanceParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = clear_downloads_impl(state, &inst_id).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "downloads.wait" => Some(
            async {
                let p: WsDownloadsWaitParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = wait_for_download_impl(state, &inst_id, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chromia::host::UrlPattern;
    use serde_json::json;

    #[test]
    fn ws_file_transfer_param_structs_deserialize_cleanly() {
        let upload: WsPageSetInputFilesParams = parse_params(json!({
            "id": "inst-1",
            "selector": "#file",
            "files": [{
                "name": "hello.txt",
                "mime_type": "text/plain",
                "content_base64": "aGVsbG8="
            }]
        }))
        .unwrap();
        assert_eq!(upload.instance_id.as_deref(), Some("inst-1"));
        assert_eq!(upload.req.selector, "#file");
        assert_eq!(upload.req.files.len(), 1);
        assert_eq!(upload.req.files[0].name, "hello.txt");

        let tab_upload: WsTabSetInputFilesParams = parse_params(json!({
            "instance_id": "inst-1",
            "tab_id": "tab-2",
            "selector": "#multi",
            "files": []
        }))
        .unwrap();
        assert_eq!(tab_upload.tab_id.as_deref(), Some("tab-2"));
        assert!(tab_upload.req.files.is_empty());

        let list: WsDownloadsListParams = parse_params(json!({
            "instance_id": "inst-1",
            "since_seq": 2,
            "filename_pattern": { "glob": "*.csv" },
            "drain": true,
            "limit": 5
        }))
        .unwrap();
        assert_eq!(list.query.since_seq, Some(2));
        assert_eq!(
            list.query.filename_pattern,
            Some(UrlPattern::Glob("*.csv".into()))
        );
        assert!(list.query.drain);
        assert_eq!(list.query.limit, Some(5));

        let wait: WsDownloadsWaitParams = parse_params(json!({
            "instance_id": "inst-1",
            "tab_id": "tab-1",
            "url_pattern": { "substring": "/download" },
            "timeout_ms": 4000
        }))
        .unwrap();
        assert_eq!(wait.opts.tab_id.as_deref(), Some("tab-1"));
        assert_eq!(
            wait.opts.url_pattern,
            Some(UrlPattern::Substring("/download".into()))
        );
        assert_eq!(wait.opts.timeout_ms, Some(4000));
    }
}
