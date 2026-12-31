//! Shared async execution helpers for native V8 `evaluateJson`, zero-eval
//! batch `extract`, and all 19 `locator_*` / `handle_*` methods across
//! `NativeBrowser`, `NativeTab`, `NativePage`, and `NativeFrame`.

use std::sync::Arc;

use chromia::host::FrameTarget;
use napi::Result;
use serde_json::Value;

use crate::convert::{
    ClickOpts, EvaluateOptions, HoverOpts, SelectOptionOpts, TypeOpts, parse_timeout_ms,
    to_json_value,
};
use crate::errors::{host_err_to_napi, invalid_arg};
use crate::locator_types::{
    LocatorPressOpts, LocatorWaitOpts, build_locator_click_options, build_locator_hover_options,
    build_locator_press_options, build_locator_select_options, build_locator_type_options,
    build_locator_wait_options, parse_element_handle, parse_extract_spec, parse_locator_query,
};
use crate::runtime::BrowserSession;

/// Evaluate JS natively in V8 C++ (`v8::json::stringify`) and return the
/// parsed JSON [`Value`] directly across N-API.
pub(crate) async fn exec_evaluate_json(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    js: String,
    options: Option<EvaluateOptions>,
) -> Result<Value> {
    session.ensure_open()?;
    if js.trim().is_empty() {
        return Err(invalid_arg("js expression must be a non-empty string"));
    }
    let opts = options.unwrap_or_default();
    let await_promise = opts.await_promise.unwrap_or(false);
    let timeout = parse_timeout_ms(opts.timeout_ms, "evaluate")?;
    match (tab_id, forced_frame) {
        (Some(tid), Some(frame)) => session
            .handle
            .tab_evaluate_json_in_frame(&tid, frame, &js, await_promise, timeout)
            .await
            .map_err(host_err_to_napi),
        (None, Some(frame)) => session
            .handle
            .evaluate_json_in_frame(frame, &js, await_promise, timeout)
            .await
            .map_err(host_err_to_napi),
        (Some(tid), None) => session
            .handle
            .tab_evaluate_json_with_options(&tid, &js, await_promise, timeout)
            .await
            .map_err(host_err_to_napi),
        (None, None) => session
            .handle
            .evaluate_json_with_options(&js, await_promise, timeout)
            .await
            .map_err(host_err_to_napi),
    }
}

/// Execute a native, zero-eval batch structured DOM extraction.
pub(crate) async fn exec_extract(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    spec: Value,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_extract_spec(spec, forced_frame.as_ref())?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_extract(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .extract(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Count elements matching `query`.
pub(crate) async fn exec_locator_count(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
) -> Result<u32> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let count = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_count(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_count(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Inspect full DOM, CSSOM, form-control, and layout metadata for `query`.
pub(crate) async fn exec_locator_inspect(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let info = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_inspect(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_inspect(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&info)
}

/// Read clean visible text of the element matching `query`.
pub(crate) async fn exec_locator_text(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
) -> Result<String> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_text(&tid, parsed)
            .await
            .map_err(host_err_to_napi),
        None => session
            .handle
            .locator_text(parsed)
            .await
            .map_err(host_err_to_napi),
    }
}

/// Read HTML attribute `name` on the element matching `query`.
pub(crate) async fn exec_locator_get_attribute(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
    name: String,
) -> Result<Option<String>> {
    session.ensure_open()?;
    if name.trim().is_empty() {
        return Err(invalid_arg("attribute name must be non-empty"));
    }
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_get_attribute(&tid, parsed, &name)
            .await
            .map_err(host_err_to_napi),
        None => session
            .handle
            .locator_get_attribute(parsed, &name)
            .await
            .map_err(host_err_to_napi),
    }
}

/// Read viewport-space bounding box of the element matching `query`.
pub(crate) async fn exec_locator_bounding_box(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
) -> Result<Option<Value>> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let bb = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_bounding_box(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_bounding_box(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    bb.map(|b| to_json_value(&b)).transpose()
}

/// Return whether the element matching `query` is connected and visible.
pub(crate) async fn exec_locator_is_visible(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
) -> Result<bool> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_is_visible(&tid, parsed)
            .await
            .map_err(host_err_to_napi),
        None => session
            .handle
            .locator_is_visible(parsed)
            .await
            .map_err(host_err_to_napi),
    }
}

/// Scroll the element matching `query` into the viewport if off-screen.
pub(crate) async fn exec_locator_scroll_into_view(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_scroll_into_view(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_scroll_into_view(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Click the element matching `query` via the native Σ-Λ driver.
pub(crate) async fn exec_locator_click(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
    options: Option<ClickOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let opts = build_locator_click_options(options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_click(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_click(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Hover over the element matching `query` via the native Σ-Λ driver.
pub(crate) async fn exec_locator_hover(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
    options: Option<HoverOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let opts = build_locator_hover_options(options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_hover(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_hover(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Type text into the editable element matching `query`.
pub(crate) async fn exec_locator_type(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
    text: String,
    options: Option<TypeOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let opts = build_locator_type_options(text, options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_type(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_type(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Press a key or shortcut chord targeting the element matching `query`.
pub(crate) async fn exec_locator_press(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
    key: String,
    options: Option<LocatorPressOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let opts = build_locator_press_options(key, options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_press(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_press(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Select `<option>`(s) inside the `<select>` matching `query`.
pub(crate) async fn exec_locator_select_option(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
    options: SelectOptionOpts,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let opts = build_locator_select_options(options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_select_option(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_select_option(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Wait until `query` reaches `options.state`.
pub(crate) async fn exec_locator_wait_for(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
    options: Option<LocatorWaitOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let opts = build_locator_wait_options(options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_wait_for(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_wait_for(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Resolve `query` to a short-lived ABA-proof `ElementHandle`.
pub(crate) async fn exec_locator_resolve_handle(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    query: Value,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_locator_query(query, forced_frame.as_ref())?;
    let handle = match tab_id {
        Some(tid) => session
            .handle
            .tab_locator_resolve_handle(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .locator_resolve_handle(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&handle)
}

/// Return whether `handle` still satisfies all liveness invariants.
pub(crate) async fn exec_handle_is_valid(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    handle: Value,
) -> Result<bool> {
    session.ensure_open()?;
    let parsed = parse_element_handle(handle, forced_frame.as_ref())?;
    match tab_id {
        Some(tid) => session
            .handle
            .tab_handle_is_valid(&tid, parsed)
            .await
            .map_err(host_err_to_napi),
        None => session
            .handle
            .handle_is_valid(parsed)
            .await
            .map_err(host_err_to_napi),
    }
}

/// Inspect full DOM/CSSOM/layout metadata of a live `ElementHandle`.
pub(crate) async fn exec_handle_inspect(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    handle: Value,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_element_handle(handle, forced_frame.as_ref())?;
    let info = match tab_id {
        Some(tid) => session
            .handle
            .tab_handle_inspect(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .handle_inspect(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&info)
}

/// Scroll a live `ElementHandle` into the viewport if off-screen.
pub(crate) async fn exec_handle_scroll_into_view(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    handle: Value,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_element_handle(handle, forced_frame.as_ref())?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_handle_scroll_into_view(&tid, parsed)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .handle_scroll_into_view(parsed)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Click a validated live `ElementHandle` via the native Σ-Λ driver.
pub(crate) async fn exec_handle_click(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    handle: Value,
    options: Option<ClickOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_element_handle(handle, forced_frame.as_ref())?;
    let opts = build_locator_click_options(options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_handle_click(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .handle_click(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}

/// Hover over a validated live `ElementHandle` via the native Σ-Λ driver.
pub(crate) async fn exec_handle_hover(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
    forced_frame: Option<FrameTarget>,
    handle: Value,
    options: Option<HoverOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let parsed = parse_element_handle(handle, forced_frame.as_ref())?;
    let opts = build_locator_hover_options(options)?;
    let res = match tab_id {
        Some(tid) => session
            .handle
            .tab_handle_hover(&tid, parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .handle_hover(parsed, opts)
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&res)
}
