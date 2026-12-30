//! Network capture, WebSocket bypass capture, direct `APIRequestContext`, and
//! per-instance `SubresourceCache` helpers backing [`crate::browser::Browser`].

use std::collections::HashMap;
use std::sync::Arc;

use chromia::host::{
    ApiRequestOptions, CaptureQuery, NetworkRulesConfig, WaitForResponseOptions,
    WaitForWsFrameOptions, WsCaptureQuery,
};
use pyo3::prelude::*;

use crate::convert::{
    deserialize_from_py, parse_header_mode, parse_timeout_ms, parse_url_pattern,
    parse_ws_direction_filter, serialize_to_py,
};
use crate::errors::host_err_to_py;
use crate::runtime::{BrowserSession, tokio_rt};

/// Atomically validate and replace `session`'s network capture and policy rules.
pub(crate) fn set_network_rules(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
    rules: &Bound<'_, PyAny>,
) -> PyResult<()> {
    session.ensure_open()?;
    let cfg: NetworkRulesConfig = deserialize_from_py(rules)?;
    let handle = Arc::clone(&session.handle);
    py.detach(move || handle.set_network_rules(cfg))
        .map_err(host_err_to_py)
}

/// Return `session`'s currently active network capture and policy rules as a dict.
pub(crate) fn network_rules(session: &Arc<BrowserSession>, py: Python<'_>) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let cfg = session.handle.network_rules();
    serialize_to_py(py, &cfg)
}

/// Query (and optionally drain) captured HTTP responses from the bounded capture ring.
pub(crate) fn captured_responses(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
    rule_id: Option<String>,
    since_seq: Option<u64>,
    tab_id: Option<String>,
    drain: bool,
    limit: Option<usize>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let query = CaptureQuery {
        rule_id,
        since_seq,
        tab_id,
        drain,
        limit,
    };
    let handle = Arc::clone(&session.handle);
    let items = py.detach(move || handle.get_captured_responses(&query));
    serialize_to_py(py, &items)
}

/// Await the next captured HTTP response matching the given filter options.
pub(crate) fn wait_for_response(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
    rule_id: Option<String>,
    url_pattern: Option<&Bound<'_, PyAny>>,
    methods: Option<Vec<String>>,
    status: Option<u16>,
    tab_id: Option<String>,
    since_seq: Option<u64>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "wait_for_response")?;
    let parsed_pattern = match url_pattern {
        Some(obj) => Some(parse_url_pattern(obj)?),
        None => None,
    };
    let opts = WaitForResponseOptions {
        rule_id,
        url_pattern: parsed_pattern,
        methods: methods.unwrap_or_default(),
        status,
        tab_id,
        since_seq,
        timeout_ms,
    };
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let exchange = py
        .detach(move || rt.block_on(handle.wait_for_response(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &exchange)
}

/// Query (and optionally drain) captured WebSocket frames from the bounded capture ring.
pub(crate) fn captured_ws_frames(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
    rule_id: Option<String>,
    since_seq: Option<u64>,
    tab_id: Option<String>,
    ws_id: Option<u64>,
    direction: Option<String>,
    drain: bool,
    limit: Option<usize>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let parsed_dir = match direction {
        Some(ref d) => Some(parse_ws_direction_filter(d)?),
        None => None,
    };
    let query = WsCaptureQuery {
        rule_id,
        since_seq,
        tab_id,
        ws_id,
        direction: parsed_dir,
        drain,
        limit,
    };
    let handle = Arc::clone(&session.handle);
    let frames = py.detach(move || handle.get_captured_ws_frames(&query));
    serialize_to_py(py, &frames)
}

/// Await the next captured WebSocket frame matching the given filter options.
pub(crate) fn wait_for_ws_frame(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
    rule_id: Option<String>,
    url_pattern: Option<&Bound<'_, PyAny>>,
    direction: Option<String>,
    payload_pattern: Option<&Bound<'_, PyAny>>,
    tab_id: Option<String>,
    since_seq: Option<u64>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "wait_for_ws_frame")?;
    let parsed_url = match url_pattern {
        Some(obj) => Some(parse_url_pattern(obj)?),
        None => None,
    };
    let parsed_dir = match direction {
        Some(ref d) => Some(parse_ws_direction_filter(d)?),
        None => None,
    };
    let parsed_payload = match payload_pattern {
        Some(obj) => Some(parse_url_pattern(obj)?),
        None => None,
    };
    let opts = WaitForWsFrameOptions {
        rule_id,
        url_pattern: parsed_url,
        direction: parsed_dir,
        payload_pattern: parsed_payload,
        tab_id,
        since_seq,
        timeout_ms,
    };
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let frame = py
        .detach(move || rt.block_on(handle.wait_for_ws_frame(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &frame)
}

/// Execute a direct V8-free HTTP(S) request reusing `session`'s TLS/H2 stack.
pub(crate) fn request(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
    url: &str,
    method: &str,
    headers: Option<HashMap<String, String>>,
    body: Option<String>,
    body_base64: Option<String>,
    header_mode: &str,
    referer: Option<String>,
    follow_redirects: bool,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "request")?;
    let mode = parse_header_mode(header_mode)?;
    let opts = ApiRequestOptions {
        method: method.to_string(),
        url: url.to_string(),
        headers: headers.unwrap_or_default(),
        body,
        body_base64,
        header_mode: mode,
        referer,
        follow_redirects,
        timeout_ms,
    };
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let resp = py
        .detach(move || rt.block_on(handle.api_request(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &resp)
}

/// Snapshot cumulative network bandwidth and request counters as a dict.
pub(crate) fn bandwidth_stats(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let snap = session.handle.bandwidth_stats();
    serialize_to_py(py, &snap)
}

/// Snapshot per-instance static subresource cache metrics, or `None` if disabled.
pub(crate) fn subresource_cache_stats(
    session: &Arc<BrowserSession>,
    py: Python<'_>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    match session.handle.subresource_cache_stats() {
        Some(stats) => serialize_to_py(py, &stats),
        None => Ok(py.None()),
    }
}

/// Purge all cached static subresources for `session`.
pub(crate) fn clear_subresource_cache(session: &Arc<BrowserSession>) -> PyResult<()> {
    session.ensure_open()?;
    session.handle.clear_subresource_cache();
    Ok(())
}
