//! Wave III file upload (`setInputFiles`) and download stream capture
//! (`downloads`, `clearDownloads`, `waitForDownload`) helpers for
//! `NativeBrowser`, `NativeTab`, `NativePage`, and `NativeFrame`.
//!
//! Local file paths are resolved client-side inside `tokio::task::spawn_blocking`
//! so disk reads never block Tokio workers or the Node.js event loop. File
//! payloads and base64 contents are never logged.

use std::path::PathBuf;
use std::sync::Arc;

use chromia::host::{
    DownloadQuery, FrameTarget, InputFilePayload, MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_FILES,
    SetInputFilesOptions, WaitForDownloadOptions,
};
use napi::Result;
use serde_json::{Map, Value};

use crate::convert::{
    DownloadQueryOpts, SetInputFilesOpts, WaitForDownloadOpts, parse_safe_u64, parse_timeout_ms,
    parse_url_pattern, to_json_value,
};
use crate::errors::{display_to_napi, host_err_to_napi, invalid_arg};
use crate::runtime::BrowserSession;

/// Client-side upload entry parsed from JS before async local-path resolution.
#[derive(Debug)]
pub(crate) enum InputFileSpec {
    LocalPath(PathBuf),
    Payload(InputFilePayload),
}

/// Parse a JS `files` argument accepting:
/// - a single local file path string,
/// - a single file object (`{ name, mimeType?, content? | contentBase64? }`),
/// - or an array of any mix of paths and file objects (empty array clears).
pub(crate) fn parse_input_files(val: Value) -> Result<Vec<InputFileSpec>> {
    match val {
        Value::String(_) | Value::Object(_) => Ok(vec![parse_single_input_file(val)?]),
        Value::Array(items) => {
            if items.len() > MAX_UPLOAD_FILES {
                return Err(invalid_arg(format!(
                    "too many files: {} exceeds maximum of {MAX_UPLOAD_FILES}",
                    items.len()
                )));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(parse_single_input_file(item)?);
            }
            Ok(out)
        }
        _ => Err(invalid_arg(
            "files must be a file path string, a file object, or an array of paths/objects",
        )),
    }
}

fn parse_single_input_file(val: Value) -> Result<InputFileSpec> {
    match val {
        Value::String(s) => {
            if s.trim().is_empty() {
                return Err(invalid_arg("file path must not be empty"));
            }
            Ok(InputFileSpec::LocalPath(PathBuf::from(s)))
        }
        Value::Object(map) => parse_input_file_object(map),
        _ => Err(invalid_arg(
            "each file entry must be a path string or an object with 'name' and 'content' or 'contentBase64'",
        )),
    }
}

fn take_opt_alias(map: &mut Map<String, Value>, camel: &str, snake: &str) -> Result<Option<Value>> {
    let a = map.remove(camel).filter(|v| !v.is_null());
    let b = map.remove(snake).filter(|v| !v.is_null());
    match (a, b) {
        (Some(_), Some(_)) => Err(invalid_arg(format!(
            "file object cannot specify both '{camel}' and '{snake}'"
        ))),
        (Some(v), None) | (None, Some(v)) => Ok(Some(v)),
        (None, None) => Ok(None),
    }
}

fn parse_input_file_object(mut map: Map<String, Value>) -> Result<InputFileSpec> {
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "name" | "mimeType" | "mime_type" | "content" | "contentBase64" | "content_base64"
        ) {
            return Err(invalid_arg(format!(
                "unknown key {key:?} in file object; expected 'name', optional 'mimeType', and either 'content' or 'contentBase64' (pass a string directly for a local file path)"
            )));
        }
    }

    let name = match map.remove("name") {
        Some(Value::String(s)) if !s.trim().is_empty() => s,
        Some(Value::String(_)) => {
            return Err(invalid_arg("file object 'name' must be non-empty"));
        }
        Some(_) => {
            return Err(invalid_arg("file object 'name' must be a string"));
        }
        None => {
            return Err(invalid_arg("file object missing required 'name' field"));
        }
    };

    let mime_type = match take_opt_alias(&mut map, "mimeType", "mime_type")? {
        Some(Value::String(s)) => Some(s),
        Some(_) => return Err(invalid_arg("file object 'mimeType' must be a string")),
        None => None,
    };

    let content_val = map.remove("content").filter(|v| !v.is_null());
    let b64_val = take_opt_alias(&mut map, "contentBase64", "content_base64")?;

    match (content_val, b64_val) {
        (Some(_), Some(_)) => Err(invalid_arg(
            "file object cannot specify both 'content' and 'contentBase64'",
        )),
        (None, None) => Err(invalid_arg(
            "file object must specify either 'content' (Buffer/Uint8Array/string) or 'contentBase64' (string)",
        )),
        (Some(raw), None) => {
            let bytes = extract_content_bytes(raw, &name)?;
            Ok(InputFileSpec::Payload(InputFilePayload::from_bytes(
                name, mime_type, &bytes,
            )))
        }
        (None, Some(Value::String(content_base64))) => {
            Ok(InputFileSpec::Payload(InputFilePayload {
                name,
                mime_type,
                content_base64,
            }))
        }
        (None, Some(_)) => Err(invalid_arg("file object 'contentBase64' must be a string")),
    }
}

fn extract_content_bytes(raw: Value, name: &str) -> Result<Vec<u8>> {
    match raw {
        Value::String(s) => {
            if s.len() > MAX_UPLOAD_FILE_BYTES {
                return Err(invalid_arg(format!(
                    "file '{name}' exceeds maximum size of {MAX_UPLOAD_FILE_BYTES} bytes"
                )));
            }
            Ok(s.into_bytes())
        }
        Value::Array(items) => {
            if items.len() > MAX_UPLOAD_FILE_BYTES {
                return Err(invalid_arg(format!(
                    "file '{name}' exceeds maximum size of {MAX_UPLOAD_FILE_BYTES} bytes"
                )));
            }
            let mut bytes = Vec::with_capacity(items.len());
            for item in items {
                let Some(n) = item.as_u64() else {
                    return Err(invalid_arg(
                        "file object 'content' byte array entries must be integers in 0..=255",
                    ));
                };
                if n > 255 {
                    return Err(invalid_arg(
                        "file object 'content' byte array entries must be integers in 0..=255",
                    ));
                }
                bytes.push(n as u8);
            }
            Ok(bytes)
        }
        _ => Err(invalid_arg(
            "file object 'content' must be a Buffer, Uint8Array, or string",
        )),
    }
}

/// Resolve client-side [`InputFileSpec`] entries into [`InputFilePayload`]s,
/// offloading any local disk reads via `tokio::task::spawn_blocking`.
pub(crate) async fn resolve_input_files(
    specs: Vec<InputFileSpec>,
) -> Result<Vec<InputFilePayload>> {
    let has_local = specs
        .iter()
        .any(|s| matches!(s, InputFileSpec::LocalPath(_)));
    if !has_local {
        let mut out = Vec::with_capacity(specs.len());
        for spec in specs {
            if let InputFileSpec::Payload(p) = spec {
                out.push(p);
            }
        }
        return Ok(out);
    }

    tokio::task::spawn_blocking(move || {
        let mut payloads = Vec::with_capacity(specs.len());
        for spec in specs {
            match spec {
                InputFileSpec::LocalPath(path) => {
                    let p = InputFilePayload::from_path(&path)
                        .map_err(|e| invalid_arg(e.to_string()))?;
                    payloads.push(p);
                }
                InputFileSpec::Payload(p) => payloads.push(p),
            }
        }
        Ok(payloads)
    })
    .await
    .map_err(display_to_napi)?
}

fn validate_set_input_files_args(
    selector: String,
    files: Value,
    options: Option<SetInputFilesOpts>,
) -> Result<(String, Vec<InputFileSpec>, Option<u64>)> {
    if selector.trim().is_empty() {
        return Err(invalid_arg("selector cannot be empty"));
    }
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "setInputFiles")?;
    let specs = parse_input_files(files)?;
    Ok((selector, specs, opts.timeout_ms.map(u64::from)))
}

/// Active-tab `setInputFiles` runner for `NativeBrowser`.
pub(crate) async fn exec_active_set_input_files(
    session: Arc<BrowserSession>,
    selector: String,
    files: Value,
    options: Option<SetInputFilesOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let (selector, specs, timeout_ms) = validate_set_input_files_args(selector, files, options)?;
    let payloads = resolve_input_files(specs).await?;
    let host_opts = SetInputFilesOptions {
        selector,
        files: payloads,
        timeout_ms,
    };
    let res = session
        .handle
        .set_input_files(host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Tab-targeted `setInputFiles` runner shared by `NativeTab` and `NativePage`.
pub(crate) async fn exec_tab_set_input_files(
    session: Arc<BrowserSession>,
    tab_id: String,
    selector: String,
    files: Value,
    options: Option<SetInputFilesOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let (selector, specs, timeout_ms) = validate_set_input_files_args(selector, files, options)?;
    let payloads = resolve_input_files(specs).await?;
    let host_opts = SetInputFilesOptions {
        selector,
        files: payloads,
        timeout_ms,
    };
    let res = session
        .handle
        .tab_set_input_files(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Frame-targeted `setInputFiles` runner backing `NativeFrame::set_input_files`.
pub(crate) async fn exec_frame_set_input_files(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    target: FrameTarget,
    selector: String,
    files: Value,
    options: Option<SetInputFilesOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let (selector, specs, timeout_ms) = validate_set_input_files_args(selector, files, options)?;
    let payloads = resolve_input_files(specs).await?;
    let host_opts = SetInputFilesOptions {
        selector,
        files: payloads,
        timeout_ms,
    };
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_frame_set_input_files(&tid, target, host_opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .frame_set_input_files(target, host_opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Query (and optionally drain) captured downloads from the bounded FIFO ring.
pub(crate) fn exec_downloads(
    session: &BrowserSession,
    options: Option<DownloadQueryOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let filename_pattern = match opts.filename_pattern {
        Some(v) => Some(parse_url_pattern(v)?),
        None => None,
    };
    let query = DownloadQuery {
        tab_id: opts.tab_id,
        since_seq: parse_safe_u64(opts.since_seq, "sinceSeq")?,
        filename_pattern,
        drain: opts.drain.unwrap_or(false),
        limit: opts.limit.map(|v| v as usize),
    };
    let items = session
        .handle
        .get_downloads(&query)
        .map_err(host_err_to_napi)?;
    to_json_value(&items)
}

/// Clear all retained downloads on this instance, returning the count cleared.
pub(crate) fn exec_clear_downloads(session: &BrowserSession) -> Result<u32> {
    session.ensure_open()?;
    Ok(session.handle.clear_downloads() as u32)
}

/// Race-freely await the next captured download matching `options`.
pub(crate) async fn exec_wait_for_download(
    session: Arc<BrowserSession>,
    options: Option<WaitForDownloadOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "waitForDownload")?;
    let filename_pattern = match opts.filename_pattern {
        Some(v) => Some(parse_url_pattern(v)?),
        None => None,
    };
    let url_pattern = match opts.url_pattern {
        Some(v) => Some(parse_url_pattern(v)?),
        None => None,
    };
    let host_opts = WaitForDownloadOptions {
        tab_id: opts.tab_id,
        since_seq: parse_safe_u64(opts.since_seq, "sinceSeq")?,
        filename_pattern,
        url_pattern,
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let dl = session
        .handle
        .wait_for_download(host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&dl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_input_files_accepts_paths_payloads_and_empty_clear() {
        let single = parse_input_files(json!("/tmp/demo.txt")).unwrap();
        assert_eq!(single.len(), 1);
        assert!(matches!(single[0], InputFileSpec::LocalPath(_)));

        let empty = parse_input_files(json!([])).unwrap();
        assert!(empty.is_empty());

        let mixed = parse_input_files(json!([
            "/tmp/a.txt",
            { "name": "b.txt", "mimeType": "text/plain", "contentBase64": "aGVsbG8=" },
            { "name": "c.txt", "content": "world" }
        ]))
        .unwrap();
        assert_eq!(mixed.len(), 3);
    }

    #[test]
    fn parse_input_files_rejects_unknown_conflicting_and_missing_keys() {
        assert!(parse_input_files(json!("")).is_err());
        assert!(parse_input_files(json!({ "name": "a.txt" })).is_err());
        assert!(
            parse_input_files(json!({
                "name": "a.txt",
                "content": "hi",
                "contentBase64": "aGk="
            }))
            .is_err()
        );
        assert!(
            parse_input_files(json!({
                "name": "a.txt",
                "contentBase64": "aGk=",
                "path": "/etc/passwd"
            }))
            .is_err()
        );
        assert!(
            parse_input_files(json!({
                "name": "a.txt",
                "mimeType": "text/plain",
                "mime_type": "text/plain",
                "contentBase64": "aGk="
            }))
            .is_err()
        );
        assert!(
            parse_input_files(json!({
                "name": "a.txt",
                "contentBase64": "aGk=",
                "content_base64": "aGk="
            }))
            .is_err()
        );

        let too_many: Vec<Value> = (0..=MAX_UPLOAD_FILES)
            .map(|i| json!(format!("/tmp/f{i}.txt")))
            .collect();
        assert!(parse_input_files(Value::Array(too_many)).is_err());
    }
}
