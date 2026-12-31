//! Python `Page` snapshot bound to a specific `(BrowserSession, tab_id)`.
//!
//! Static properties (`url`, `title`, `html`, `text`, `verdict`, `is_challenge`,
//! `tab_id`) remain readable even after `Browser.close()`, while live methods
//! (`evaluate`, `query_text`, `click`, `type_text`, `type`, `scroll`, `wait_for`)
//! route directly to `self.tab_id`.

use std::sync::Arc;

use chromia::host::PageSnapshot;
use pyo3::prelude::*;

use crate::browser_files::exec_tab_set_input_files;
use crate::frame::{Frame, FrameInfo, build_frame_target, exec_list_frames};
use crate::locator::LocatorCtx;
use crate::locator_pymethods::impl_pymethods_with_locator;
use crate::runtime::{
    BrowserSession, exec_tab_click, exec_tab_evaluate, exec_tab_hover, exec_tab_press,
    exec_tab_query_text, exec_tab_scroll, exec_tab_select_option, exec_tab_type, exec_tab_wait_for,
};

/// A rendered page snapshot bound to the tab that produced it.
#[pyclass(module = "chromia._native")]
pub(crate) struct Page {
    pub(crate) session: Arc<BrowserSession>,
    pub(crate) tab_id: String,
    pub(crate) snap: PageSnapshot,
}

impl Page {
    fn locator_ctx(&self) -> LocatorCtx<'_> {
        LocatorCtx {
            session: &self.session,
            tab_id: Some(&self.tab_id),
            frame: None,
        }
    }
}

impl_pymethods_with_locator!(Page {
    #[getter]
    fn url(&self) -> &str {
        &self.snap.url
    }

    #[getter]
    fn title(&self) -> &str {
        &self.snap.title
    }

    #[getter]
    fn html(&self) -> &str {
        &self.snap.html
    }

    #[getter]
    fn text(&self) -> &str {
        &self.snap.text
    }

    /// One of: `pass`, `thin-shell`, `render-incomplete`, `edge-block`,
    /// `sensor-fail`, `challenge-incomplete` (compares equal to `Verdict`).
    #[getter]
    fn verdict(&self) -> &str {
        &self.snap.verdict
    }

    #[getter]
    fn is_challenge(&self) -> bool {
        self.snap.is_challenge
    }

    /// Identifier of the browser tab that rendered this page.
    #[getter]
    fn tab_id(&self) -> &str {
        &self.tab_id
    }

    /// Evaluate JavaScript in this page's tab.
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

    /// Return `document.querySelector(selector)?.textContent` in this page's tab.
    fn query_text(&self, py: Python<'_>, selector: &str) -> PyResult<Option<String>> {
        exec_tab_query_text(py, &self.session, &self.tab_id, selector)
    }

    /// Click an element matching `selector` using the native Rust Σ-Λ humanize engine.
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

    /// Type text into an element matching `selector`.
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

    /// Scroll the window or a target element in this page's tab.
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

    /// Wait for a selector, JS predicate, and/or network idle window in this page's tab.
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

    /// Hover an element matching `selector` in this page's tab.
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

    /// Press a key or shortcut chord in this page's tab.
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

    /// Select `<option>`(s) in a `<select>` element in this page's tab.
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
    /// `<input type="file">` matching `selector` in this page's tab.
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

    /// Enumerate all active iframes inside this page's tab.
    fn frames(&self, py: Python<'_>) -> PyResult<Vec<FrameInfo>> {
        exec_list_frames(py, &self.session, Some(&self.tab_id))
    }

    /// Create a [`Frame`] locator targeting an iframe inside this page's tab.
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

    fn __repr__(&self) -> String {
        format!(
            "Page(tab_id={:?}, url={:?}, verdict={:?}, bytes={})",
            self.tab_id,
            self.snap.url,
            self.snap.verdict,
            self.snap.html.len()
        )
    }
});
