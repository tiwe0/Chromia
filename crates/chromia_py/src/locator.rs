//! Shared GIL-releasing runners for native V8 `evaluate_json`, batch DOM
//! `extract`, stateless `Locator`, and ABA-proof `ElementHandle` operations
//! across `Browser`, `Tab`, `Page`, and `Frame`.

use std::sync::Arc;

use chromia::host::{
    ElementHandle, ExtractSpec, FrameTarget, HostError, LocatorClickOptions, LocatorHoverOptions,
    LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorTypeOptions,
    LocatorWaitOptions,
};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyString;
use serde::de::DeserializeOwned;

use crate::convert::{deserialize_from_py, json_to_py, parse_timeout_ms, serialize_to_py};
use crate::errors::host_err_to_py;
use crate::runtime::{BrowserSession, tokio_rt};

/// Target realm descriptor borrowed from `Browser`, `Tab`, `Page`, or `Frame`.
pub(crate) struct LocatorCtx<'a> {
    pub(crate) session: &'a Arc<BrowserSession>,
    pub(crate) tab_id: Option<&'a str>,
    pub(crate) frame: Option<&'a FrameTarget>,
}

fn parse_opt<T: DeserializeOwned + Default>(obj: Option<&Bound<'_, PyAny>>) -> PyResult<T> {
    match obj {
        None => Ok(T::default()),
        Some(v) if v.is_none() => Ok(T::default()),
        Some(v) => deserialize_from_py(v),
    }
}

fn attach_frame_target(
    slot: &mut Option<FrameTarget>,
    frame: Option<&FrameTarget>,
    label: &str,
) -> PyResult<()> {
    let Some(expected) = frame else {
        return Ok(());
    };
    if let Some(existing) = slot.as_ref() {
        let normalized = existing
            .normalized()
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        if &normalized != expected {
            return Err(PyValueError::new_err(format!(
                "{label} frame target conflicts with scoped Frame"
            )));
        }
        *slot = Some(normalized);
    } else {
        *slot = Some(expected.clone());
    }
    Ok(())
}

fn parse_locator_query(
    obj: &Bound<'_, PyAny>,
    frame: Option<&FrameTarget>,
) -> PyResult<LocatorQuery> {
    let mut query = if obj.is_instance_of::<PyString>() {
        LocatorQuery::new(obj.extract::<String>()?)
    } else {
        deserialize_from_py::<LocatorQuery>(obj)?
    };
    attach_frame_target(&mut query.frame, frame, "locator query")?;
    query
        .validate()
        .map_err(|e| host_err_to_py(HostError::Locator(e)))?;
    Ok(query)
}

fn parse_element_handle(
    obj: &Bound<'_, PyAny>,
    frame: Option<&FrameTarget>,
) -> PyResult<ElementHandle> {
    let mut handle: ElementHandle = deserialize_from_py(obj)?;
    if let Some(expected) = frame {
        let actual = handle
            .frame
            .as_ref()
            .map(|f| f.normalized())
            .transpose()
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        if actual.as_ref() != Some(expected) {
            return Err(PyValueError::new_err(
                "element handle does not belong to this scoped Frame",
            ));
        }
        handle.frame = actual;
    }
    Ok(handle)
}

/// Evaluate JavaScript and serialize natively in V8 C++ (`v8::json::stringify`)
/// into Python objects (`None`, `bool`, `int`, `float`, `str`, `list`, `dict`).
pub(crate) fn exec_evaluate_json(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    js: &str,
    await_promise: bool,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    if js.trim().is_empty() {
        return Err(PyValueError::new_err(
            "js expression must be a non-empty string",
        ));
    }
    let timeout = parse_timeout_ms(timeout_ms, "evaluate_json")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let frame_target = ctx.frame.cloned();
    let script = js.to_string();
    let val = py
        .detach(move || match (tid, frame_target) {
            (Some(t), Some(f)) => rt.block_on(handle.tab_evaluate_json_in_frame(
                &t,
                f,
                &script,
                await_promise,
                timeout,
            )),
            (None, Some(f)) => {
                rt.block_on(handle.evaluate_json_in_frame(f, &script, await_promise, timeout))
            }
            (Some(t), None) => rt.block_on(handle.tab_evaluate_json_with_options(
                &t,
                &script,
                await_promise,
                timeout,
            )),
            (None, None) => {
                rt.block_on(handle.evaluate_json_with_options(&script, await_promise, timeout))
            }
        })
        .map_err(host_err_to_py)?;
    json_to_py(py, &val)
}

/// Execute a native, zero-eval batch structured DOM extraction.
pub(crate) fn exec_extract(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    spec_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let mut spec: ExtractSpec = deserialize_from_py(spec_obj)?;
    attach_frame_target(&mut spec.frame, ctx.frame, "extract spec")?;
    spec.validate()
        .map_err(|e| host_err_to_py(HostError::Extract(e)))?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_extract(&t, spec)),
            None => rt.block_on(handle.extract(spec)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Count elements matching `query`.
pub(crate) fn exec_locator_count(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
) -> PyResult<usize> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    py.detach(move || match tid {
        Some(t) => rt.block_on(handle.tab_locator_count(&t, query)),
        None => rt.block_on(handle.locator_count(query)),
    })
    .map_err(host_err_to_py)
}

/// Inspect DOM, CSSOM, form-control, and layout metadata for `query`.
pub(crate) fn exec_locator_inspect(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let info = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_inspect(&t, query)),
            None => rt.block_on(handle.locator_inspect(query)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &info)
}

/// Read clean visible text of the element matching `query`.
pub(crate) fn exec_locator_text(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
) -> PyResult<String> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    py.detach(move || match tid {
        Some(t) => rt.block_on(handle.tab_locator_text(&t, query)),
        None => rt.block_on(handle.locator_text(query)),
    })
    .map_err(host_err_to_py)
}

/// Read HTML attribute `name` on the element matching `query`.
pub(crate) fn exec_locator_get_attribute(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
    name: &str,
) -> PyResult<Option<String>> {
    ctx.session.ensure_open()?;
    if name.trim().is_empty() {
        return Err(PyValueError::new_err("attribute name must be non-empty"));
    }
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let attr = name.to_string();
    py.detach(move || match tid {
        Some(t) => rt.block_on(handle.tab_locator_get_attribute(&t, query, &attr)),
        None => rt.block_on(handle.locator_get_attribute(query, &attr)),
    })
    .map_err(host_err_to_py)
}

/// Read viewport-space bounding box of the element matching `query`.
pub(crate) fn exec_locator_bounding_box(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let bbox = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_bounding_box(&t, query)),
            None => rt.block_on(handle.locator_bounding_box(query)),
        })
        .map_err(host_err_to_py)?;
    match bbox {
        Some(b) => serialize_to_py(py, &b),
        None => Ok(py.None()),
    }
}

/// Return whether the element matching `query` is connected and visible.
pub(crate) fn exec_locator_is_visible(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
) -> PyResult<bool> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    py.detach(move || match tid {
        Some(t) => rt.block_on(handle.tab_locator_is_visible(&t, query)),
        None => rt.block_on(handle.locator_is_visible(query)),
    })
    .map_err(host_err_to_py)
}

/// Scroll the element matching `query` into the viewport if off-screen.
pub(crate) fn exec_locator_scroll_into_view(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_scroll_into_view(&t, query)),
            None => rt.block_on(handle.locator_scroll_into_view(query)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Click the element matching `query` via the native Σ-Λ driver.
pub(crate) fn exec_locator_click(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
    opts_obj: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let opts: LocatorClickOptions = parse_opt(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "locator_click")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_click(&t, query, opts)),
            None => rt.block_on(handle.locator_click(query, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Hover over the element matching `query` via the native Σ-Λ driver.
pub(crate) fn exec_locator_hover(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
    opts_obj: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let opts: LocatorHoverOptions = parse_opt(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "locator_hover")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_hover(&t, query, opts)),
            None => rt.block_on(handle.locator_hover(query, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Type text into the editable element matching `query`.
pub(crate) fn exec_locator_type(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
    opts_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let opts: LocatorTypeOptions = deserialize_from_py(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "locator_type")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_type(&t, query, opts)),
            None => rt.block_on(handle.locator_type(query, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Press a key or shortcut chord targeting the element matching `query`.
pub(crate) fn exec_locator_press(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
    opts_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let opts: LocatorPressOptions = deserialize_from_py(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "locator_press")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_press(&t, query, opts)),
            None => rt.block_on(handle.locator_press(query, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Select `<option>`(s) inside the `<select>` matching `query`.
pub(crate) fn exec_locator_select_option(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
    opts_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let opts: LocatorSelectOptions = deserialize_from_py(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "locator_select_option")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_select_option(&t, query, opts)),
            None => rt.block_on(handle.locator_select_option(query, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Wait until `query` reaches the requested lifecycle/visibility state.
pub(crate) fn exec_locator_wait_for(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
    opts_obj: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let opts: LocatorWaitOptions = parse_opt(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "locator_wait_for")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_wait_for(&t, query, opts)),
            None => rt.block_on(handle.locator_wait_for(query, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Resolve `query` to a short-lived ABA-proof `ElementHandle` dict.
pub(crate) fn exec_locator_resolve_handle(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    query_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let query = parse_locator_query(query_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let el_handle = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_locator_resolve_handle(&t, query)),
            None => rt.block_on(handle.locator_resolve_handle(query)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &el_handle)
}

/// Return whether an `ElementHandle` dict still satisfies all liveness checks.
pub(crate) fn exec_handle_is_valid(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    handle_obj: &Bound<'_, PyAny>,
) -> PyResult<bool> {
    ctx.session.ensure_open()?;
    let el_handle = parse_element_handle(handle_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    py.detach(move || match tid {
        Some(t) => rt.block_on(handle.tab_handle_is_valid(&t, el_handle)),
        None => rt.block_on(handle.handle_is_valid(el_handle)),
    })
    .map_err(host_err_to_py)
}

/// Inspect full DOM/CSSOM/layout metadata of a live `ElementHandle`.
pub(crate) fn exec_handle_inspect(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    handle_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let el_handle = parse_element_handle(handle_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let info = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_handle_inspect(&t, el_handle)),
            None => rt.block_on(handle.handle_inspect(el_handle)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &info)
}

/// Scroll a live `ElementHandle` into the viewport if off-screen.
pub(crate) fn exec_handle_scroll_into_view(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    handle_obj: &Bound<'_, PyAny>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let el_handle = parse_element_handle(handle_obj, ctx.frame)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_handle_scroll_into_view(&t, el_handle)),
            None => rt.block_on(handle.handle_scroll_into_view(el_handle)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Click a validated live `ElementHandle` via the native Σ-Λ driver.
pub(crate) fn exec_handle_click(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    handle_obj: &Bound<'_, PyAny>,
    opts_obj: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let el_handle = parse_element_handle(handle_obj, ctx.frame)?;
    let opts: LocatorClickOptions = parse_opt(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "handle_click")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_handle_click(&t, el_handle, opts)),
            None => rt.block_on(handle.handle_click(el_handle, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Hover over a validated live `ElementHandle` via the native Σ-Λ driver.
pub(crate) fn exec_handle_hover(
    py: Python<'_>,
    ctx: LocatorCtx<'_>,
    handle_obj: &Bound<'_, PyAny>,
    opts_obj: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyAny>> {
    ctx.session.ensure_open()?;
    let el_handle = parse_element_handle(handle_obj, ctx.frame)?;
    let opts: LocatorHoverOptions = parse_opt(opts_obj)?;
    let _ = parse_timeout_ms(opts.timeout_ms, "handle_hover")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&ctx.session.handle);
    let tid = ctx.tab_id.map(str::to_string);
    let res = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_handle_hover(&t, el_handle, opts)),
            None => rt.block_on(handle.handle_hover(el_handle, opts)),
        })
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}
