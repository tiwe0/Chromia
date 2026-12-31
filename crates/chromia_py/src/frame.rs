//! Python `FrameInfo` and `Frame` locator classes for same-origin, nested,
//! `srcdoc`, and cross-origin `<iframe>` targeting inside `Browser`, `Tab`,
//! and `Page`.
//!
//! Every blocking/async engine call releases the Python GIL via `py.detach(...)`.

use std::sync::Arc;

use chromia::host::{
    ClickOptions, FrameInfo as HostFrameInfo, FrameTarget, HoverOptions, PressOptions,
    ScrollOptions, SetInputFilesOptions, SetInputFilesResult, TypeOptions, WaitForOptions,
};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::browser_files::SetFilesDetachError;
use crate::convert::{
    parse_input_files, parse_mouse_button, parse_timeout_ms, resolve_input_files, serialize_to_py,
};
use crate::errors::host_err_to_py;
use crate::locator::LocatorCtx;
use crate::locator_pymethods::impl_pymethods_with_locator;
use crate::runtime::{
    BrowserSession, build_select_option_options, parse_key_modifiers, parse_press_repeat, tokio_rt,
    validate_press_key,
};

/// Read-only metadata snapshot describing one active `<iframe>` on a page.
#[pyclass(module = "chromia._native", from_py_object)]
#[derive(Clone)]
pub(crate) struct FrameInfo {
    pub(crate) inner: HostFrameInfo,
}

impl FrameInfo {
    pub(crate) fn from_host(inner: HostFrameInfo) -> Self {
        Self { inner }
    }
}

#[pymethods]
impl FrameInfo {
    #[getter]
    fn frame_id(&self) -> &str {
        &self.inner.frame_id
    }

    #[getter]
    fn index(&self) -> usize {
        self.inner.index
    }

    #[getter]
    fn name(&self) -> Option<&str> {
        self.inner.name.as_deref()
    }

    #[getter]
    fn id_attr(&self) -> Option<&str> {
        self.inner.id_attr.as_deref()
    }

    #[getter]
    fn url(&self) -> &str {
        &self.inner.url
    }

    #[getter]
    fn src(&self) -> Option<&str> {
        self.inner.src.as_deref()
    }

    #[getter]
    fn same_origin(&self) -> bool {
        self.inner.same_origin
    }

    #[getter]
    fn parent_frame_id(&self) -> Option<&str> {
        self.inner.parent_frame_id.as_deref()
    }

    #[getter]
    fn element_count(&self) -> usize {
        self.inner.element_count
    }

    /// Bounding rectangle in parent viewport as a dict `{x, y, width, height}`.
    #[getter]
    fn rect(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        serialize_to_py(py, &self.inner.rect)
    }

    /// Return a plain Python dict representation of this frame snapshot.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        serialize_to_py(py, &self.inner)
    }

    fn __repr__(&self) -> String {
        format!(
            "FrameInfo(frame_id={:?}, name={:?}, url={:?}, same_origin={})",
            self.inner.frame_id, self.inner.name, self.inner.url, self.inner.same_origin
        )
    }
}

/// Validate and build a [`FrameTarget`] from Python keyword arguments.
pub(crate) fn build_frame_target(
    selector: Option<String>,
    selector_chain: Option<Vec<String>>,
    name: Option<String>,
    url_substring: Option<String>,
    frame_id: Option<String>,
    index: Option<usize>,
) -> PyResult<FrameTarget> {
    let raw = FrameTarget {
        frame_id,
        name,
        selector,
        selector_chain: selector_chain.unwrap_or_default(),
        url_substring,
        index,
    };
    raw.normalized()
        .map_err(|e| PyValueError::new_err(e.to_string()))
}

/// Shared GIL-releasing iframe enumeration helper for `Browser`, `Tab`, and `Page`.
pub(crate) fn exec_list_frames(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: Option<&str>,
) -> PyResult<Vec<FrameInfo>> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.map(str::to_string);
    let frames = py
        .detach(move || match tid {
            Some(t) => rt.block_on(handle.tab_list_frames(&t)),
            None => rt.block_on(handle.list_frames()),
        })
        .map_err(host_err_to_py)?;
    Ok(frames.into_iter().map(FrameInfo::from_host).collect())
}

/// Locator targeting a specific same-origin, nested, `srcdoc`, or cross-origin
/// `<iframe>` on a `Browser`, `Tab`, or `Page`.
#[pyclass(module = "chromia._native")]
pub(crate) struct Frame {
    pub(crate) session: Arc<BrowserSession>,
    pub(crate) tab_id: Option<String>,
    pub(crate) target: FrameTarget,
}

impl Frame {
    fn locator_ctx(&self) -> LocatorCtx<'_> {
        LocatorCtx {
            session: &self.session,
            tab_id: self.tab_id.as_deref(),
            frame: Some(&self.target),
        }
    }
}

impl_pymethods_with_locator!(Frame {
    /// Evaluate JavaScript inside this targeted iframe.
    #[pyo3(signature = (js, *, await_promise=false, timeout_ms=None))]
    fn evaluate(
        &self,
        py: Python<'_>,
        js: &str,
        await_promise: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<String> {
        self.session.ensure_open()?;
        let timeout = parse_timeout_ms(timeout_ms, "evaluate")?;
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let js = js.to_string();
        py.detach(move || match tab_id {
            Some(t) => rt.block_on(handle.tab_frame_evaluate_with_options(
                &t,
                target,
                &js,
                await_promise,
                timeout,
            )),
            None => {
                rt.block_on(handle.frame_evaluate_with_options(target, &js, await_promise, timeout))
            }
        })
        .map_err(host_err_to_py)
    }

    /// Return `document.querySelector(selector)?.textContent` inside this iframe.
    fn query_text(&self, py: Python<'_>, selector: &str) -> PyResult<Option<String>> {
        self.session.ensure_open()?;
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let selector = selector.to_string();
        py.detach(move || match tab_id {
            Some(t) => rt.block_on(handle.tab_frame_query_text(&t, target, &selector)),
            None => rt.block_on(handle.frame_query_text(target, &selector)),
        })
        .map_err(host_err_to_py)
    }

    /// Click an element matching `selector` inside this iframe via native Σ-Λ.
    #[pyo3(signature = (selector, *, button="left", click_count=1, humanize=true, timeout_ms=None))]
    fn click(
        &self,
        py: Python<'_>,
        selector: &str,
        button: &str,
        click_count: u8,
        humanize: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let _ = parse_timeout_ms(timeout_ms, "click")?;
        let opts = ClickOptions {
            selector: selector.to_string(),
            button: parse_mouse_button(button)?,
            click_count,
            humanize,
            timeout_ms,
        };
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let res = py
            .detach(move || match tab_id {
                Some(t) => rt.block_on(handle.tab_frame_click(&t, target, opts)),
                None => rt.block_on(handle.frame_click(target, opts)),
            })
            .map_err(host_err_to_py)?;
        serialize_to_py(py, &res)
    }

    /// Type text into an editable element matching `selector` inside this iframe.
    #[pyo3(signature = (selector, text, *, clear=false, press_enter=false, humanize=true, wpm=None, timeout_ms=None))]
    fn type_text(
        &self,
        py: Python<'_>,
        selector: &str,
        text: &str,
        clear: bool,
        press_enter: bool,
        humanize: bool,
        wpm: Option<f32>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let _ = parse_timeout_ms(timeout_ms, "type_text")?;
        let opts = TypeOptions {
            selector: selector.to_string(),
            text: text.to_string(),
            clear,
            press_enter,
            humanize,
            wpm,
            timeout_ms,
        };
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let res = py
            .detach(move || match tab_id {
                Some(t) => rt.block_on(handle.tab_frame_type_text(&t, target, opts)),
                None => rt.block_on(handle.frame_type_text(target, opts)),
            })
            .map_err(host_err_to_py)?;
        serialize_to_py(py, &res)
    }

    /// Alias of [`Self::type_text`].
    #[pyo3(name = "type", signature = (selector, text, *, clear=false, press_enter=false, humanize=true, wpm=None, timeout_ms=None))]
    fn type_alias(
        &self,
        py: Python<'_>,
        selector: &str,
        text: &str,
        clear: bool,
        press_enter: bool,
        humanize: bool,
        wpm: Option<f32>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.type_text(
            py,
            selector,
            text,
            clear,
            press_enter,
            humanize,
            wpm,
            timeout_ms,
        )
    }

    /// Scroll this iframe's window or a scrollable container inside it.
    #[pyo3(signature = (*, selector=None, delta_x=0.0, delta_y=0.0, to_top=false, to_bottom=false, humanize=true))]
    fn scroll(
        &self,
        py: Python<'_>,
        selector: Option<String>,
        delta_x: f64,
        delta_y: f64,
        to_top: bool,
        to_bottom: bool,
        humanize: bool,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let opts = ScrollOptions {
            selector,
            delta_x,
            delta_y,
            to_top,
            to_bottom,
            humanize,
        };
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let res = py
            .detach(move || match tab_id {
                Some(t) => rt.block_on(handle.tab_frame_scroll(&t, target, opts)),
                None => rt.block_on(handle.frame_scroll(target, opts)),
            })
            .map_err(host_err_to_py)?;
        serialize_to_py(py, &res)
    }

    /// Wait for a selector, JS predicate, or network idle inside this iframe.
    #[pyo3(signature = (*, selector=None, function=None, network_idle_ms=None, network_idle_max_inflight=None, timeout_ms=None))]
    fn wait_for(
        &self,
        py: Python<'_>,
        selector: Option<String>,
        function: Option<String>,
        network_idle_ms: Option<u64>,
        network_idle_max_inflight: Option<usize>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let _ = parse_timeout_ms(timeout_ms, "wait_for")?;
        let opts = WaitForOptions {
            selector,
            function,
            network_idle_ms,
            network_idle_max_inflight,
            timeout_ms,
        };
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let res = py
            .detach(move || match tab_id {
                Some(t) => rt.block_on(handle.tab_frame_wait_for(&t, target, opts)),
                None => rt.block_on(handle.frame_wait_for(target, opts)),
            })
            .map_err(host_err_to_py)?;
        serialize_to_py(py, &res)
    }

    /// Hover an element matching `selector` inside this iframe via native Σ-Λ.
    #[pyo3(signature = (selector, *, humanize=true, timeout_ms=None))]
    fn hover(
        &self,
        py: Python<'_>,
        selector: &str,
        humanize: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let sel = selector.trim();
        if sel.is_empty() {
            return Err(PyValueError::new_err("selector cannot be empty"));
        }
        let _ = parse_timeout_ms(timeout_ms, "hover")?;
        let opts = HoverOptions {
            selector: sel.to_string(),
            humanize,
            timeout_ms,
        };
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let res = py
            .detach(move || match tab_id {
                Some(t) => rt.block_on(handle.tab_frame_hover(&t, target, opts)),
                None => rt.block_on(handle.frame_hover(target, opts)),
            })
            .map_err(host_err_to_py)?;
        serialize_to_py(py, &res)
    }

    /// Press a key or shortcut chord (e.g. `"Control+A"`, `" "`, `"Enter"`) inside this iframe.
    #[pyo3(signature = (key, *, selector=None, modifiers=None, repeat=1, humanize=true, timeout_ms=None))]
    fn press(
        &self,
        py: Python<'_>,
        key: &str,
        selector: Option<String>,
        modifiers: Option<Vec<String>>,
        repeat: u8,
        humanize: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let k = validate_press_key(key)?;
        let _ = parse_timeout_ms(timeout_ms, "press")?;
        let opts = PressOptions {
            key: k,
            selector,
            modifiers: parse_key_modifiers(modifiers)?,
            repeat: parse_press_repeat(repeat)?,
            humanize,
            timeout_ms,
        };
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let res = py
            .detach(move || match tab_id {
                Some(t) => rt.block_on(handle.tab_frame_press(&t, target, opts)),
                None => rt.block_on(handle.frame_press(target, opts)),
            })
            .map_err(host_err_to_py)?;
        serialize_to_py(py, &res)
    }

    /// Select `<option>`(s) in a `<select>` element inside this iframe.
    #[pyo3(signature = (selector, *, value=None, values=None, label=None, labels=None, index=None, indices=None, timeout_ms=None))]
    fn select_option(
        &self,
        py: Python<'_>,
        selector: &str,
        value: Option<String>,
        values: Option<Vec<String>>,
        label: Option<String>,
        labels: Option<Vec<String>>,
        index: Option<usize>,
        indices: Option<Vec<usize>>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let opts = build_select_option_options(
            selector, value, values, label, labels, index, indices, timeout_ms,
        )?;
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let res = py
            .detach(move || match tab_id {
                Some(t) => rt.block_on(handle.tab_frame_select_option(&t, target, opts)),
                None => rt.block_on(handle.frame_select_option(target, opts)),
            })
            .map_err(host_err_to_py)?;
        serialize_to_py(py, &res)
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `selector` inside this iframe.
    #[pyo3(signature = (selector, files, *, timeout_ms=None))]
    fn set_input_files(
        &self,
        py: Python<'_>,
        selector: &str,
        files: &Bound<'_, PyAny>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let _ = parse_timeout_ms(timeout_ms, "set_input_files")?;
        let specs = parse_input_files(files)?;
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tab_id = self.tab_id.clone();
        let target = self.target.clone();
        let selector = selector.to_string();
        let res: SetInputFilesResult = py
            .detach(move || {
                let payloads =
                    resolve_input_files(specs).map_err(SetFilesDetachError::InvalidInput)?;
                let opts = SetInputFilesOptions {
                    selector,
                    files: payloads,
                    timeout_ms,
                };
                match tab_id {
                    Some(t) => rt.block_on(handle.tab_frame_set_input_files(&t, target, opts)),
                    None => rt.block_on(handle.frame_set_input_files(target, opts)),
                }
                .map_err(SetFilesDetachError::Host)
            })
            .map_err(SetFilesDetachError::into_py_err)?;
        serialize_to_py(py, &res)
    }

    fn __repr__(&self) -> String {
        format!("Frame(tab_id={:?}, target={:?})", self.tab_id, self.target)
    }
});
