//! Python `TabInfo` and `Tab` classes for multi-tab control inside a `Browser`.

use std::sync::Arc;

use chromia::host::TabInfo as HostTabInfo;
use pyo3::prelude::*;

use crate::browser_files::exec_tab_set_input_files;
use crate::convert::{build_navigate_options, build_spa_wait, serialize_to_py};
use crate::errors::host_err_to_py;
use crate::frame::{Frame, FrameInfo, build_frame_target, exec_list_frames};
use crate::locator::LocatorCtx;
use crate::locator_pymethods::impl_pymethods_with_locator;
use crate::page::Page;
use crate::runtime::{
    BrowserSession, exec_tab_click, exec_tab_evaluate, exec_tab_hover, exec_tab_navigate,
    exec_tab_press, exec_tab_query_text, exec_tab_scroll, exec_tab_select_option, exec_tab_type,
    exec_tab_wait_for, tokio_rt,
};

/// Read-only status snapshot of a single browser tab.
#[pyclass(module = "chromia._native", from_py_object)]
#[derive(Clone)]
pub(crate) struct TabInfo {
    pub(crate) inner: HostTabInfo,
}

impl TabInfo {
    pub(crate) fn from_host(inner: HostTabInfo) -> Self {
        Self { inner }
    }
}

#[pymethods]
impl TabInfo {
    #[getter]
    fn tab_id(&self) -> &str {
        &self.inner.tab_id
    }

    #[getter]
    fn url(&self) -> Option<&str> {
        self.inner.url.as_deref()
    }

    #[getter]
    fn title(&self) -> Option<&str> {
        self.inner.title.as_deref()
    }

    #[getter]
    fn verdict(&self) -> Option<&str> {
        self.inner.verdict.as_deref()
    }

    #[getter]
    fn name(&self) -> Option<&str> {
        self.inner.name.as_deref()
    }

    #[getter]
    fn opener_tab_id(&self) -> Option<&str> {
        self.inner.opener_tab_id.as_deref()
    }

    #[getter]
    fn active(&self) -> bool {
        self.inner.active
    }

    #[getter]
    fn closed(&self) -> bool {
        self.inner.closed
    }

    #[getter]
    fn created_at(&self) -> &str {
        &self.inner.created_at
    }

    /// Return a plain Python dict representation of this tab snapshot.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        serialize_to_py(py, &self.inner)
    }

    fn __repr__(&self) -> String {
        format!(
            "TabInfo(tab_id={:?}, url={:?}, active={})",
            self.inner.tab_id, self.inner.url, self.inner.active
        )
    }
}

/// Handle to a single tab sharing cookies, storage, and subresource cache with
/// sibling tabs in the same [`crate::browser::Browser`].
#[pyclass(module = "chromia._native")]
pub(crate) struct Tab {
    pub(crate) session: Arc<BrowserSession>,
    pub(crate) tab_id: String,
}

impl Tab {
    fn locator_ctx(&self) -> LocatorCtx<'_> {
        LocatorCtx {
            session: &self.session,
            tab_id: Some(&self.tab_id),
            frame: None,
        }
    }
}

impl_pymethods_with_locator!(Tab {
    #[getter]
    fn tab_id(&self) -> &str {
        &self.tab_id
    }

    /// Return the current [`TabInfo`] metadata for this tab.
    fn info(&self) -> PyResult<TabInfo> {
        self.session.ensure_open()?;
        self.session
            .handle
            .tab_info(&self.tab_id)
            .map(TabInfo::from_host)
            .map_err(host_err_to_py)
    }

    /// Navigate this tab to `url` and return a [`Page`] bound to this tab.
    #[pyo3(signature = (url, max_iterations=5, *, timeout_ms=None, wait_for_selector=None, wait_for_function=None, wait_for_network_idle_ms=None, network_idle_max_inflight=None, include_html=true, include_text=true))]
    fn navigate(
        &self,
        py: Python<'_>,
        url: &str,
        max_iterations: u8,
        timeout_ms: Option<u64>,
        wait_for_selector: Option<String>,
        wait_for_function: Option<String>,
        wait_for_network_idle_ms: Option<u64>,
        network_idle_max_inflight: Option<usize>,
        include_html: bool,
        include_text: bool,
    ) -> PyResult<Page> {
        let wait = build_spa_wait(
            wait_for_selector,
            wait_for_function,
            wait_for_network_idle_ms,
            network_idle_max_inflight,
        );
        let options =
            build_navigate_options(max_iterations, timeout_ms, wait, include_html, include_text)?;
        let snap = exec_tab_navigate(py, &self.session, &self.tab_id, url, options)?;
        Ok(Page {
            session: Arc::clone(&self.session),
            tab_id: self.tab_id.clone(),
            snap,
        })
    }

    /// Capture a fresh [`Page`] snapshot of this tab's currently loaded DOM.
    fn snapshot(&self, py: Python<'_>) -> PyResult<Page> {
        self.session.ensure_open()?;
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tid = self.tab_id.clone();
        let snap = py
            .detach(move || rt.block_on(handle.tab_snapshot(&tid)))
            .map_err(host_err_to_py)?;
        Ok(Page {
            session: Arc::clone(&self.session),
            tab_id: self.tab_id.clone(),
            snap,
        })
    }

    /// Evaluate JavaScript in this tab.
    #[pyo3(signature = (js, *, await_promise=false, timeout_ms=None))]
    fn evaluate(
        &self,
        py: Python<'_>,
        js: &str,
        await_promise: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<String> {
        exec_tab_evaluate(
            py,
            &self.session,
            &self.tab_id,
            js,
            await_promise,
            timeout_ms,
        )
    }

    /// Return `document.querySelector(selector)?.textContent` in this tab.
    fn query_text(&self, py: Python<'_>, selector: &str) -> PyResult<Option<String>> {
        exec_tab_query_text(py, &self.session, &self.tab_id, selector)
    }

    /// Click an element matching `selector` in this tab.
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
        exec_tab_click(
            py,
            &self.session,
            &self.tab_id,
            selector,
            button,
            click_count,
            humanize,
            timeout_ms,
        )
    }

    /// Type text into an element matching `selector` in this tab.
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
        exec_tab_type(
            py,
            &self.session,
            &self.tab_id,
            selector,
            text,
            clear,
            press_enter,
            humanize,
            wpm,
            timeout_ms,
        )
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
        exec_tab_type(
            py,
            &self.session,
            &self.tab_id,
            selector,
            text,
            clear,
            press_enter,
            humanize,
            wpm,
            timeout_ms,
        )
    }

    /// Scroll the window or a target element in this tab.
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
        exec_tab_scroll(
            py,
            &self.session,
            &self.tab_id,
            selector,
            delta_x,
            delta_y,
            to_top,
            to_bottom,
            humanize,
        )
    }

    /// Wait for a selector, JS predicate, and/or network idle window in this tab.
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
        exec_tab_wait_for(
            py,
            &self.session,
            &self.tab_id,
            selector,
            function,
            network_idle_ms,
            network_idle_max_inflight,
            timeout_ms,
        )
    }

    /// Hover an element matching `selector` in this tab.
    #[pyo3(signature = (selector, *, humanize=true, timeout_ms=None))]
    fn hover(
        &self,
        py: Python<'_>,
        selector: &str,
        humanize: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        exec_tab_hover(
            py,
            &self.session,
            &self.tab_id,
            selector,
            humanize,
            timeout_ms,
        )
    }

    /// Press a key or shortcut chord in this tab.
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
        exec_tab_press(
            py,
            &self.session,
            &self.tab_id,
            key,
            selector,
            modifiers,
            repeat,
            humanize,
            timeout_ms,
        )
    }

    /// Select `<option>`(s) in a `<select>` element in this tab.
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
        exec_tab_select_option(
            py,
            &self.session,
            &self.tab_id,
            selector,
            value,
            values,
            label,
            labels,
            index,
            indices,
            timeout_ms,
        )
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `selector` in this tab.
    #[pyo3(signature = (selector, files, *, timeout_ms=None))]
    fn set_input_files(
        &self,
        py: Python<'_>,
        selector: &str,
        files: &Bound<'_, PyAny>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        exec_tab_set_input_files(py, &self.session, &self.tab_id, selector, files, timeout_ms)
    }

    /// Enumerate all active iframes inside this tab.
    fn frames(&self, py: Python<'_>) -> PyResult<Vec<FrameInfo>> {
        exec_list_frames(py, &self.session, Some(&self.tab_id))
    }

    /// Create a [`Frame`] locator targeting an iframe inside this tab.
    #[pyo3(signature = (*, selector=None, selector_chain=None, name=None, url_substring=None, frame_id=None, index=None))]
    fn frame(
        &self,
        selector: Option<String>,
        selector_chain: Option<Vec<String>>,
        name: Option<String>,
        url_substring: Option<String>,
        frame_id: Option<String>,
        index: Option<usize>,
    ) -> PyResult<Frame> {
        self.session.ensure_open()?;
        let target = build_frame_target(
            selector,
            selector_chain,
            name,
            url_substring,
            frame_id,
            index,
        )?;
        Ok(Frame {
            session: Arc::clone(&self.session),
            tab_id: Some(self.tab_id.clone()),
            target,
        })
    }

    /// Make this tab the active tab of its parent [`crate::browser::Browser`].
    fn activate(&self) -> PyResult<TabInfo> {
        self.session.ensure_open()?;
        self.session
            .handle
            .activate_tab(&self.tab_id)
            .map(TabInfo::from_host)
            .map_err(host_err_to_py)
    }

    /// Close this tab and join its dedicated V8 thread.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        self.session.ensure_open()?;
        let rt = tokio_rt()?;
        let handle = Arc::clone(&self.session.handle);
        let tid = self.tab_id.clone();
        py.detach(move || rt.block_on(handle.close_tab(&tid)))
            .map_err(host_err_to_py)
    }

    fn __repr__(&self) -> String {
        format!("Tab(tab_id={:?})", self.tab_id)
    }
});
