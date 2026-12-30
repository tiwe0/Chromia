//! Native `<input type="file">` `FileList` injection (`Page::set_input_files`)
//! and `<a href="..." download="...">` stream capture hooks.
//!
//! Security & stealth invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero JS-visible globals or `Symbol.for`.
//! - Bounded payload limits (`MAX_UPLOAD_FILES = 16`,
//!   `MAX_UPLOAD_FILE_BYTES = 16 MiB`, `MAX_UPLOAD_TOTAL_BYTES = 32 MiB`) with
//!   pre-decode base64 length checks preventing unbounded transient allocations.
//! - Filenames are sanitized (stripping `/` and `\`) for `C:\fakepath\<basename>`.
//! - Raw file bytes, base64 payloads, and cookies are NEVER logged.

use crate::dom::NodeId;
use crate::js_runtime::extensions::fetch_ext::{FetchState, fetch_client};
use crate::js_runtime::extensions::worker_ext::get_blob_bytes;
use crate::js_runtime::webidl::blob::{new_file, new_file_list};
use crate::js_runtime::webidl::builder::reflect::resolve_reflected_url;
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, has_attr, with_dom};
use crate::js_runtime::webidl::dom::forms::validity::is_disabled_or_in_disabled_fieldset;
use crate::js_runtime::webidl::dom::forms::{input_type_of, set_input_files_native};
use crate::js_runtime::webidl::dom::wrapper::try_node_id;
use crate::js_runtime::webidl::events::new_event;
use crate::net::download::{DownloadInput, DownloadInterceptor, decode_data_url_for_download};
use crate::net::{HttpClient, intercept_hooks};
use crate::page::Page;
use crate::page_interact::{InteractError, MAX_INTERACT_TIMEOUT_MS};
use crate::page_spa::V8ActionGuard;
use crate::stealth::humanize::actions;
use crate::stealth::humanize::events::dispatch_trusted;
use crate::tab_context::TabContextBinding;
use base64::Engine as _;
use deno_core::{JsRuntime, v8};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::task::JoinHandle;

/// Maximum number of files accepted by a single [`Page::set_input_files`] call.
pub const MAX_UPLOAD_FILES: usize = 16;
/// Maximum decoded byte size per uploaded file (`16 MiB`).
pub const MAX_UPLOAD_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum cumulative decoded bytes across all files in one call (`32 MiB`).
pub const MAX_UPLOAD_TOTAL_BYTES: usize = 32 * 1024 * 1024;

/// Maximum standard-base64 character length that can decode to
/// [`MAX_UPLOAD_FILE_BYTES`] (`4 * ceil(16 MiB / 3)`).
const MAX_UPLOAD_FILE_BASE64_LEN: usize = MAX_UPLOAD_FILE_BYTES.div_ceil(3) * 4;
/// Maximum cumulative standard-base64 length across a single upload call.
const MAX_UPLOAD_TOTAL_BASE64_LEN: usize = MAX_UPLOAD_TOTAL_BYTES.div_ceil(3) * 4 + 64;
/// Default V8 dispatch guard for `set_input_files` event listeners.
const FILE_ACTION_DISPATCH_DEADLINE: Duration = Duration::from_secs(10);
/// Default HTTP `<a download>` completion budget inside `Page::click`.
const CLICK_DOWNLOAD_AWAIT_BUDGET: Duration = Duration::from_secs(10);
/// Maximum sanitized basename byte length.
const MAX_UPLOAD_BASENAME_BYTES: usize = 255;

/// Single in-memory file payload for [`SetInputFilesOptions`].
///
/// Remote REST/WS callers MUST supply base64 bytes (`content_base64`) and are
/// never permitted to specify server filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputFilePayload {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub content_base64: String,
}

impl InputFilePayload {
    /// Construct a file payload directly from in-memory bytes.
    pub fn from_bytes(
        name: impl Into<String>,
        mime_type: Option<impl Into<String>>,
        bytes: &[u8],
    ) -> Self {
        Self {
            name: name.into(),
            mime_type: mime_type.map(Into::into),
            content_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }
    }

    /// Local Rust helper reading a file from disk with a pre-read size guard
    /// (`<= MAX_UPLOAD_FILE_BYTES`). Never exposed to remote REST/WS callers.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, InteractError> {
        let path = path.as_ref();
        let meta = std::fs::metadata(path).map_err(|e| {
            InteractError::InvalidOptions(format!("failed to stat upload file: {e}"))
        })?;
        if !meta.is_file() {
            return Err(InteractError::InvalidOptions(
                "upload path must refer to a regular file".to_string(),
            ));
        }
        if meta.len() > MAX_UPLOAD_FILE_BYTES as u64 {
            return Err(InteractError::InvalidOptions(format!(
                "file size exceeds maximum of {MAX_UPLOAD_FILE_BYTES} bytes"
            )));
        }
        let bytes = std::fs::read(path).map_err(|e| {
            InteractError::InvalidOptions(format!("failed to read upload file: {e}"))
        })?;
        if bytes.len() > MAX_UPLOAD_FILE_BYTES {
            return Err(InteractError::InvalidOptions(format!(
                "file size exceeds maximum of {MAX_UPLOAD_FILE_BYTES} bytes"
            )));
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                InteractError::InvalidOptions(
                    "upload path must have a valid UTF-8 filename".to_string(),
                )
            })?
            .to_string();
        let mime_type = Some(infer_mime_from_filename(&name).to_string());
        Ok(Self::from_bytes(name, mime_type, &bytes))
    }

    /// Validate base64 encoding, byte limits, and filename sanitization.
    pub fn decode_validated(&self) -> Result<DecodedInputFile, InteractError> {
        let name = sanitize_upload_filename(&self.name)?;
        if self.content_base64.len() > MAX_UPLOAD_FILE_BASE64_LEN {
            return Err(InteractError::InvalidOptions(format!(
                "file '{name}' exceeds maximum size of {MAX_UPLOAD_FILE_BYTES} bytes"
            )));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(self.content_base64.as_bytes())
            .map_err(|_| {
                InteractError::InvalidOptions(format!(
                    "file '{name}' contains invalid base64 content"
                ))
            })?;
        if bytes.len() > MAX_UPLOAD_FILE_BYTES {
            return Err(InteractError::InvalidOptions(format!(
                "file '{name}' exceeds maximum size of {MAX_UPLOAD_FILE_BYTES} bytes"
            )));
        }
        let mime_type = self
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| infer_mime_from_filename(&name).to_string());
        Ok(DecodedInputFile {
            name,
            mime_type,
            bytes,
        })
    }
}

/// Validated and decoded file ready for native WebIDL `File` construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedInputFile {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Parameters for [`Page::set_input_files`].
///
/// An empty `files` vector clears the target `<input type="file">`'s `FileList`
/// and sets `input.value = ""`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetInputFilesOptions {
    pub selector: String,
    #[serde(default)]
    pub files: Vec<InputFilePayload>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl SetInputFilesOptions {
    /// Construct options targeting `selector` with `files`.
    pub fn new(selector: impl Into<String>, files: Vec<InputFilePayload>) -> Self {
        Self {
            selector: selector.into(),
            files,
            timeout_ms: None,
        }
    }

    /// Validate selector, timeout, file count, base64 payloads, and cumulative
    /// byte bounds before entering V8.
    pub fn validate_and_decode(
        &self,
    ) -> Result<(String, Vec<DecodedInputFile>, Option<Duration>, usize), InteractError> {
        let selector = self.selector.trim();
        if selector.is_empty() {
            return Err(InteractError::InvalidOptions(
                "selector must be non-empty".to_string(),
            ));
        }
        let timeout = match self.timeout_ms {
            None => None,
            Some(0) => {
                return Err(InteractError::InvalidOptions(
                    "timeout_ms must be greater than 0".to_string(),
                ));
            }
            Some(ms) if ms > MAX_INTERACT_TIMEOUT_MS => {
                return Err(InteractError::InvalidOptions(format!(
                    "timeout_ms must not exceed {MAX_INTERACT_TIMEOUT_MS}"
                )));
            }
            Some(ms) => Some(Duration::from_millis(ms)),
        };
        if self.files.len() > MAX_UPLOAD_FILES {
            return Err(InteractError::InvalidOptions(format!(
                "too many files: {} exceeds maximum of {MAX_UPLOAD_FILES}",
                self.files.len()
            )));
        }

        // Pre-decode cumulative base64 length check before allocating Vecs.
        let mut total_b64_len = 0usize;
        for f in &self.files {
            if f.content_base64.len() > MAX_UPLOAD_FILE_BASE64_LEN {
                return Err(InteractError::InvalidOptions(format!(
                    "file payload exceeds maximum size of {MAX_UPLOAD_FILE_BYTES} bytes"
                )));
            }
            total_b64_len = total_b64_len.saturating_add(f.content_base64.len());
            if total_b64_len > MAX_UPLOAD_TOTAL_BASE64_LEN {
                return Err(InteractError::InvalidOptions(format!(
                    "total upload payload exceeds maximum of {MAX_UPLOAD_TOTAL_BYTES} bytes"
                )));
            }
        }

        let mut decoded = Vec::with_capacity(self.files.len());
        let mut total_bytes = 0usize;
        for file in &self.files {
            let item = file.decode_validated()?;
            total_bytes = total_bytes.saturating_add(item.bytes.len());
            if total_bytes > MAX_UPLOAD_TOTAL_BYTES {
                return Err(InteractError::InvalidOptions(format!(
                    "total upload size exceeds maximum of {MAX_UPLOAD_TOTAL_BYTES} bytes"
                )));
            }
            decoded.push(item);
        }

        Ok((selector.to_string(), decoded, timeout, total_bytes))
    }
}

/// Result returned by [`Page::set_input_files`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetInputFilesResult {
    pub selector: String,
    pub file_count: usize,
    pub file_names: Vec<String>,
    pub total_bytes: usize,
}

/// Sanitize a file upload name by stripping directory components (`/` and `\`)
/// and control characters for `File.name` and `C:\fakepath\<basename>`.
pub fn sanitize_upload_filename(raw: &str) -> Result<String, InteractError> {
    if raw.trim().is_empty() {
        return Err(InteractError::InvalidOptions(
            "file name must be non-empty".to_string(),
        ));
    }
    let last_seg = raw
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or("");
    let cleaned: String = last_seg
        .chars()
        .filter(|&c| !c.is_control() && c != '/' && c != '\\')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(InteractError::InvalidOptions(
            "file name must contain a valid basename".to_string(),
        ));
    }
    if trimmed.len() <= MAX_UPLOAD_BASENAME_BYTES {
        return Ok(trimmed.to_string());
    }
    let mut end = MAX_UPLOAD_BASENAME_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Ok(trimmed[..end].to_string())
}

/// Infer a common MIME type from a filename extension.
pub fn infer_mime_from_filename(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "gzip" => "application/gzip",
        "tar" => "application/x-tar",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn now_epoch_ms_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

impl Page {
    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `opts.selector` (or clear it when
    /// `opts.files` is empty), updating `input.value` to
    /// `C:\fakepath\<first_basename>` and dispatching trusted `input` and
    /// `change` events guarded by `V8ActionGuard`.
    pub async fn set_input_files(
        &mut self,
        opts: &SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, InteractError> {
        let (selector, decoded, timeout, total_bytes) = opts.validate_and_decode()?;
        let file_count = decoded.len();
        let file_names: Vec<String> = decoded.iter().map(|f| f.name.clone()).collect();

        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.pause_ambient_humanize();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        self.await_selector_if_requested(&selector, timeout).await?;

        let dispatch_budget = timeout.unwrap_or(FILE_ACTION_DISPATCH_DEADLINE);
        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            dispatch_budget,
        );

        let inject_res = if guard.was_fired() {
            Ok(())
        } else {
            self.event_loop
                .runtime_mut()
                .with_scope(|scope| inject_files_in_scope(scope, &selector, decoded))
        };

        if let Err(err) = inject_res {
            let timed_out = guard.finish();
            self.event_loop.runtime_mut().drain_cross_tab_events();
            if timed_out {
                return Err(InteractError::WaitTimeout(format!(
                    "set_input_files event handler timed out after {}ms",
                    dispatch_budget.as_millis()
                )));
            }
            return Err(err);
        }

        if !guard.was_fired() {
            let _ = self
                .event_loop
                .run_until_idle(Duration::from_millis(60))
                .await;
        }
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if timed_out {
            return Err(InteractError::WaitTimeout(format!(
                "set_input_files event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(SetInputFilesResult {
            selector,
            file_count,
            file_names,
            total_bytes,
        })
    }

    /// Await any async HTTP `<a download>` fetch tasks spawned during a click
    /// (bounded by `budget`) so callers reading downloads right after
    /// `Page::click` observe completed transfers deterministically.
    pub(crate) async fn await_pending_downloads(&mut self, budget: Duration) {
        let tasks = take_pending_download_tasks(&self.event_loop.runtime_mut().op_state());
        if tasks.is_empty() {
            return;
        }
        let cap = budget.min(CLICK_DOWNLOAD_AWAIT_BUDGET);
        let deadline = tokio::time::Instant::now() + cap;
        for handle in tasks {
            let _ = tokio::time::timeout_at(deadline, handle).await;
        }
    }
}

pub(crate) fn inject_files_in_scope(
    scope: &mut v8::PinScope,
    selector: &str,
    decoded: Vec<DecodedInputFile>,
) -> Result<(), InteractError> {
    let el = actions::query_selector(scope, selector).map_err(InteractError::from)?;
    let tag = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if !tag.eq_ignore_ascii_case("input") {
        return Err(InteractError::InvalidOptions(format!(
            "element matching '{selector}' is <{}>, expected <input type=\"file\">",
            tag.to_ascii_lowercase()
        )));
    }
    let node_id = try_node_id(scope, el.into()).ok_or_else(|| {
        InteractError::Engine(format!("element matching '{selector}' has no DOM node ID"))
    })?;
    let ty = input_type_of(scope, node_id);
    if ty != "file" {
        return Err(InteractError::InvalidOptions(format!(
            "element matching '{selector}' has type='{ty}', expected type='file'"
        )));
    }
    let is_disabled = with_dom(scope, |dom| {
        is_disabled_or_in_disabled_fieldset(dom, node_id)
    })
    .unwrap_or(false)
        || get_prop(scope, el, "disabled").is_some_and(|v| v.boolean_value(scope));
    if is_disabled {
        return Err(InteractError::InvalidOptions(format!(
            "file input matching '{selector}' is disabled"
        )));
    }
    let is_multiple = with_dom(scope, |dom| has_attr(dom, node_id, "multiple")).unwrap_or(false)
        || get_prop(scope, el, "multiple").is_some_and(|v| v.boolean_value(scope));
    if decoded.len() > 1 && !is_multiple {
        return Err(InteractError::InvalidOptions(format!(
            "file input matching '{selector}' does not have the 'multiple' attribute (received {} files)",
            decoded.len()
        )));
    }

    let now_ms = now_epoch_ms_f64();
    let fakepath = decoded
        .first()
        .map(|f| format!("C:\\fakepath\\{}", f.name))
        .unwrap_or_default();

    let mut file_vals: Vec<v8::Local<v8::Value>> = Vec::with_capacity(decoded.len());
    for file in decoded {
        let obj =
            new_file(scope, file.bytes, file.name, file.mime_type, now_ms).ok_or_else(|| {
                InteractError::Engine("failed to allocate native WebIDL File".to_string())
            })?;
        file_vals.push(obj.into());
    }
    let file_list = new_file_list(scope, &file_vals).ok_or_else(|| {
        InteractError::Engine("failed to allocate native WebIDL FileList".to_string())
    })?;

    set_input_files_native(scope, el, node_id, file_list, fakepath);

    if let Some(ev) = new_event(scope, "input", true, false) {
        dispatch_trusted(scope, el, ev);
    }
    if let Some(ev) = new_event(scope, "change", true, false) {
        dispatch_trusted(scope, el, ev);
    }
    Ok(())
}

// ============================================================================
// Pure-Rust `<a href="..." download="...">` stream capture hooks
// ============================================================================

/// Pure-Rust OpState holder tracking async HTTP `<a download>` fetch tasks
/// spawned from V8 click activation so `Page::click` can await completion.
#[derive(Default)]
struct PendingDownloadTasks {
    handles: Vec<JoinHandle<()>>,
}

const MAX_PENDING_DOWNLOAD_TASKS: usize = 64;

fn push_pending_download_task(scope: &v8::PinScope, handle: JoinHandle<()>) {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    if !op_state.has::<PendingDownloadTasks>() {
        op_state.put(PendingDownloadTasks::default());
    }
    let handles = &mut op_state.borrow_mut::<PendingDownloadTasks>().handles;
    handles.retain(|h| !h.is_finished());
    if handles.len() >= MAX_PENDING_DOWNLOAD_TASKS {
        let drop_count = handles.len() + 1 - MAX_PENDING_DOWNLOAD_TASKS;
        handles.drain(..drop_count);
    }
    handles.push(handle);
}

fn take_pending_download_tasks(
    op_state_rc: &std::rc::Rc<std::cell::RefCell<deno_core::OpState>>,
) -> Vec<JoinHandle<()>> {
    let mut op_state = op_state_rc.borrow_mut();
    if let Some(tracker) = op_state.try_borrow_mut::<PendingDownloadTasks>() {
        std::mem::take(&mut tracker.handles)
    } else {
        Vec::new()
    }
}

struct DownloadEnv {
    downloads: Arc<DownloadInterceptor>,
    client: Option<HttpClient>,
    tab_id: String,
    referer: Option<String>,
}

/// Resolve the active [`DownloadEnv`] purely from Rust `OpState` (zero JS globals).
fn resolve_download_env(scope: &mut v8::PinScope) -> Option<DownloadEnv> {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let (client, tab_id, downloads) = {
        let op_state = op_state_rc.borrow();
        let client = op_state
            .try_borrow::<FetchState>()
            .and_then(|fs| fs.client.clone())
            .or_else(fetch_client);
        let binding = op_state.try_borrow::<TabContextBinding>().cloned();
        let tab_id = binding
            .as_ref()
            .map(|b| b.tab_id.clone())
            .or_else(|| client.as_ref().and_then(|c| c.tab_id().map(str::to_owned)))
            .unwrap_or_else(|| "tab-1".to_string());
        let downloads = binding
            .as_ref()
            .map(|b| Arc::clone(b.context.download_interceptor()))
            .or_else(|| {
                client
                    .as_ref()
                    .and_then(|c| c.download_interceptor().cloned())
            });
        (client, tab_id, downloads)
    };
    let downloads = downloads?;
    let global = scope.get_current_context().global(scope);
    let referer = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_prop(scope, loc, "href"))
        .and_then(|v| to_rust_string(scope, v))
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"));
    Some(DownloadEnv {
        downloads,
        client,
        tab_id,
        referer,
    })
}

/// Trigger a native `<a href="..." download="...">` download capture for
/// `blob:`, `data:`, `http://`, or `https://` URLs with zero JS globals.
pub(crate) fn trigger_anchor_download(
    scope: &mut v8::PinScope,
    raw_href: &str,
    download_attr: &str,
) {
    let trimmed = raw_href.trim();
    if trimmed.is_empty() {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:") {
        return;
    }

    let Some(DownloadEnv {
        downloads,
        client,
        tab_id,
        referer,
    }) = resolve_download_env(scope)
    else {
        return;
    };
    let explicit_name = (!download_attr.trim().is_empty()).then(|| download_attr.to_string());

    if lower.starts_with("blob:") {
        if let Some((bytes, content_type)) = get_blob_bytes(trimmed) {
            downloads.record(DownloadInput {
                tab_id: &tab_id,
                url: trimmed,
                suggested_filename: explicit_name.as_deref(),
                content_disposition: None,
                content_type: (!content_type.is_empty()).then_some(content_type.as_str()),
                status: 200,
                body: &bytes,
            });
        }
        return;
    }

    if lower.starts_with("data:") {
        if let Some((content_type, bytes)) = decode_data_url_for_download(trimmed) {
            downloads.record(DownloadInput {
                tab_id: &tab_id,
                url: trimmed,
                suggested_filename: explicit_name.as_deref(),
                content_disposition: None,
                content_type: Some(content_type.as_str()),
                status: 200,
                body: &bytes,
            });
        }
        return;
    }

    let resolved = resolve_reflected_url(scope, trimmed);
    if !(resolved.starts_with("http://") || resolved.starts_with("https://")) {
        return;
    }
    let Some(http_client) = client else {
        return;
    };
    if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
        let handle = rt_handle.spawn(async move {
            match intercept_hooks::get_follow_for_download(
                &http_client,
                &resolved,
                referer.as_deref(),
                Some(&tab_id),
                10,
            )
            .await
            {
                Ok(resp) if resp.ok() => {
                    downloads.record_http_response(
                        &tab_id,
                        &resp.url,
                        resp.status,
                        &resp.headers,
                        &resp.body,
                        explicit_name.as_deref(),
                    );
                }
                _ => {}
            }
        });
        push_pending_download_task(scope, handle);
    }
}

/// Inspect a DOM node (and its ancestors) during `HTMLElement.prototype.click()`
/// and fire [`trigger_anchor_download`] if an enclosing `<a href="..." download>`
/// was activated (including detached programmatic `document.createElement('a')`).
pub(crate) fn maybe_trigger_anchor_download_on_node(scope: &mut v8::PinScope, node_id: u32) {
    let found = with_dom(scope, |dom| {
        let mut cur = Some(NodeId::from_raw(node_id));
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            let raw = nid.to_raw();
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element())
                && el.name.local.eq_ignore_ascii_case("a")
                && let Some(href) = get_attr(dom, raw, "href")
                && has_attr(dom, raw, "download")
            {
                let dl_attr = get_attr(dom, raw, "download").unwrap_or_default();
                return Some((href, dl_attr));
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        None
    })
    .flatten();

    if let Some((href, dl_attr)) = found {
        trigger_anchor_download(scope, &href, &dl_attr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_upload_filename_strips_directories_and_rejects_traversal() {
        assert_eq!(
            sanitize_upload_filename("report.csv").unwrap(),
            "report.csv"
        );
        assert_eq!(
            sanitize_upload_filename("/tmp/sub/report.csv").unwrap(),
            "report.csv"
        );
        assert_eq!(
            sanitize_upload_filename("C:\\Users\\alice\\photo.png").unwrap(),
            "photo.png"
        );
        assert_eq!(
            sanitize_upload_filename("../../etc/passwd").unwrap(),
            "passwd"
        );
        assert!(sanitize_upload_filename("").is_err());
        assert!(sanitize_upload_filename("..").is_err());
        assert!(sanitize_upload_filename("///").is_err());
    }

    #[test]
    fn set_input_files_options_enforces_count_base64_and_total_bounds() {
        let bad_b64 = SetInputFilesOptions::new(
            "#f",
            vec![InputFilePayload {
                name: "a.txt".into(),
                mime_type: None,
                content_base64: "!!!not-base64!!!".into(),
            }],
        );
        assert!(matches!(
            bad_b64.validate_and_decode(),
            Err(InteractError::InvalidOptions(_))
        ));

        let too_many = SetInputFilesOptions::new(
            "#f",
            (0..=MAX_UPLOAD_FILES)
                .map(|i| {
                    InputFilePayload::from_bytes(format!("f{i}.txt"), Some("text/plain"), b"x")
                })
                .collect(),
        );
        assert!(matches!(
            too_many.validate_and_decode(),
            Err(InteractError::InvalidOptions(_))
        ));

        let valid = SetInputFilesOptions::new(
            " #upload ",
            vec![InputFilePayload::from_bytes(
                "dir/hello.txt",
                None::<&str>,
                b"hello",
            )],
        );
        let (sel, files, timeout, total) = valid.validate_and_decode().unwrap();
        assert_eq!(sel, "#upload");
        assert!(timeout.is_none());
        assert_eq!(total, 5);
        assert_eq!(files[0].name, "hello.txt");
        assert_eq!(files[0].mime_type, "text/plain");
        assert_eq!(files[0].bytes, b"hello");
    }
}
