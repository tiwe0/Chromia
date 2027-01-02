//! Python `Browser` class backed by an isolated `chromia::host::InstanceHandle`
//! with multi-tab context, Σ-Λ humanize actions, Wave A network capture/policy/
//! `APIRequestContext`, C1 `SubresourceCache`, and persistent profile state.

use std::collections::HashMap;
use std::sync::Arc;

use chromia::host::{ScrollOptions, TypeOptions, WaitForOptions};
use pyo3::prelude::*;

use crate::browser_files::{exec_active_set_input_files, exec_downloads, exec_wait_for_download};
use crate::browser_interact::{
    exec_activate_tab, exec_active_click, exec_active_evaluate, exec_active_navigate,
    exec_active_query_text, exec_active_scroll, exec_active_tab, exec_active_type_text,
    exec_active_wait_for, exec_browser_new, exec_close_tab, exec_export_state, exec_import_state,
    exec_new_tab_args, exec_save_state, exec_tab_lookup, exec_tabs,
};
use crate::browser_network;
use crate::convert::{build_navigate_options, build_spa_wait, serialize_to_py};
use crate::frame::{Frame, FrameInfo, build_frame_target, exec_list_frames};
use crate::locator::LocatorCtx;
use crate::locator_pymethods::impl_pymethods_with_locator;
use crate::page::Page;
use crate::profile::Profile;
use crate::runtime::{
    BrowserSession, exec_active_hover, exec_active_press, exec_active_select_option,
};
use crate::tab::{Tab, TabInfo};

/// An isolated stealth headless browser instance with multi-tab context,
/// native Σ-Λ interactions, network capture/blocking/mocking, V8-free HTTP
/// requests, and per-instance immutable subresource caching.
#[pyclass(module = "chromia._native")]
pub(crate) struct Browser {
    session: Arc<BrowserSession>,
}

impl Browser {
    fn locator_ctx(&self) -> LocatorCtx<'_> {
        LocatorCtx {
            session: &self.session,
            tab_id: None,
            frame: None,
        }
    }
}

impl_pymethods_with_locator!(Browser {
    #[new]
    #[pyo3(signature = (
        profile=None,
        *,
        proxy=None,
        align_geo=false,
        profile_id=None,
        data_dir=None,
        max_tabs=32,
        block_resource_types=None,
        network_rules=None,
        disable_subresource_cache=false
    ))]
    fn new(
        py: Python<'_>,
        profile: Option<Profile>,
        proxy: Option<String>,
        align_geo: bool,
        profile_id: Option<String>,
        data_dir: Option<String>,
        max_tabs: usize,
        block_resource_types: Option<Vec<String>>,
        network_rules: Option<&Bound<'_, PyAny>>,
        disable_subresource_cache: bool,
    ) -> PyResult<Self> {
        let session = exec_browser_new(
            py,
            profile,
            proxy,
            align_geo,
            profile_id,
            data_dir,
            max_tabs,
            block_resource_types,
            network_rules,
            disable_subresource_cache,
        )?;
        Ok(Self { session })
    }

    /// Navigate the active tab to `url` and return a [`Page`] bound to that tab.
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
        exec_active_navigate(py, &self.session, url, options)
    }

    /// Evaluate JavaScript in the active tab.
    #[pyo3(signature = (js, *, await_promise=false, timeout_ms=None))]
    fn evaluate(
        &self,
        py: Python<'_>,
        js: &str,
        await_promise: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<String> {
        exec_active_evaluate(py, &self.session, js, await_promise, timeout_ms)
    }

    /// Return `document.querySelector(selector)?.textContent` on the active tab.
    fn query_text(&self, py: Python<'_>, selector: &str) -> PyResult<Option<String>> {
        exec_active_query_text(py, &self.session, selector)
    }

    /// Click an element matching `selector` on the active tab.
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
        exec_active_click(
            py,
            &self.session,
            selector,
            button,
            click_count,
            humanize,
            timeout_ms,
        )
    }

    /// Type text into an element matching `selector` on the active tab.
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
        exec_active_type_text(
            py,
            &self.session,
            TypeOptions {
                selector: selector.to_string(),
                text: text.to_string(),
                clear,
                press_enter,
                humanize,
                wpm,
                timeout_ms,
            },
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

    /// Scroll the window or a target element on the active tab.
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
        exec_active_scroll(
            py,
            &self.session,
            ScrollOptions {
                selector,
                delta_x,
                delta_y,
                to_top,
                to_bottom,
                humanize,
            },
        )
    }

    /// Wait for a selector, JS predicate, and/or network idle window on the active tab.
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
        exec_active_wait_for(
            py,
            &self.session,
            WaitForOptions {
                selector,
                function,
                network_idle_ms,
                network_idle_max_inflight,
                timeout_ms,
            },
        )
    }

    /// Hover an element matching `selector` on the active tab with native Σ-Λ motion.
    #[pyo3(signature = (selector, *, humanize=true, timeout_ms=None))]
    fn hover(
        &self,
        py: Python<'_>,
        selector: &str,
        humanize: bool,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        exec_active_hover(py, &self.session, selector, humanize, timeout_ms)
    }

    /// Press a key or shortcut chord (e.g. `"Control+A"`, `"Enter"`) on the active tab.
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
        exec_active_press(
            py,
            &self.session,
            key,
            selector,
            modifiers,
            repeat,
            humanize,
            timeout_ms,
        )
    }

    /// Select `<option>`(s) in a `<select>` element by value, label, or index on the active tab.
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
        exec_active_select_option(
            py,
            &self.session,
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
    /// `<input type="file">` matching `selector` on the active tab.
    ///
    /// `files` accepts a path string / `os.PathLike` (read client-side in
    /// Python), a dict `{name, mime_type?, content_base64}` or
    /// `{name, mime_type?, content: bytes}`, or a list/tuple of any of those
    /// (empty list `[]` clears `input.files`).
    #[pyo3(signature = (selector, files, *, timeout_ms=None))]
    fn set_input_files(
        &self,
        py: Python<'_>,
        selector: &str,
        files: &Bound<'_, PyAny>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        exec_active_set_input_files(py, &self.session, selector, files, timeout_ms)
    }

    /// Enumerate all active iframes (same-origin, nested, srcdoc, and cross-origin)
    /// on the active tab.
    fn frames(&self, py: Python<'_>) -> PyResult<Vec<FrameInfo>> {
        exec_list_frames(py, &self.session, None)
    }

    /// Create a [`Frame`] locator targeting an iframe on the active tab.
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
            tab_id: None,
            target,
        })
    }

    // -----------------------------------------------------------------------
    // Multi-tab lifecycle
    // -----------------------------------------------------------------------

    /// Open a new tab sharing cookies, storage, and subresource cache with this browser.
    #[pyo3(signature = (url=None, *, name=None, activate=true, max_iterations=5, timeout_ms=None, wait_for_selector=None, wait_for_function=None, wait_for_network_idle_ms=None, network_idle_max_inflight=None))]
    fn new_tab(
        &self,
        py: Python<'_>,
        url: Option<String>,
        name: Option<String>,
        activate: bool,
        max_iterations: u8,
        timeout_ms: Option<u64>,
        wait_for_selector: Option<String>,
        wait_for_function: Option<String>,
        wait_for_network_idle_ms: Option<u64>,
        network_idle_max_inflight: Option<usize>,
    ) -> PyResult<Tab> {
        exec_new_tab_args(
            py,
            &self.session,
            url,
            name,
            activate,
            max_iterations,
            timeout_ms,
            wait_for_selector,
            wait_for_function,
            wait_for_network_idle_ms,
            network_idle_max_inflight,
        )
    }

    /// List all currently open tabs in creation order.
    fn tabs(&self) -> PyResult<Vec<TabInfo>> {
        exec_tabs(&self.session)
    }

    /// Look up an open [`Tab`] handle by `tab_id`.
    fn tab(&self, tab_id: &str) -> PyResult<Tab> {
        exec_tab_lookup(&self.session, tab_id)
    }

    /// Return a [`Tab`] handle for the currently active tab.
    fn active_tab(&self) -> PyResult<Tab> {
        exec_active_tab(&self.session)
    }

    /// Switch the active tab to `tab_id` and return its [`TabInfo`].
    fn activate_tab(&self, tab_id: &str) -> PyResult<TabInfo> {
        exec_activate_tab(&self.session, tab_id)
    }

    /// Close `tab_id` and join its V8 worker thread.
    fn close_tab(&self, py: Python<'_>, tab_id: &str) -> PyResult<()> {
        exec_close_tab(py, &self.session, tab_id)
    }

    // -----------------------------------------------------------------------
    // Wave A / Wave II network interception, direct APIRequestContext & C1 cache
    // -----------------------------------------------------------------------

    /// Atomically validate and replace this browser's network capture and policy rules.
    fn set_network_rules(&self, py: Python<'_>, rules: &Bound<'_, PyAny>) -> PyResult<()> {
        browser_network::set_network_rules(&self.session, py, rules)
    }

    /// Return the currently active network capture and policy rules as a dict.
    fn network_rules(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        browser_network::network_rules(&self.session, py)
    }

    /// Query (and optionally drain) captured HTTP responses from the bounded capture ring.
    #[pyo3(signature = (*, rule_id=None, since_seq=None, tab_id=None, drain=false, limit=None))]
    fn captured_responses(
        &self,
        py: Python<'_>,
        rule_id: Option<String>,
        since_seq: Option<u64>,
        tab_id: Option<String>,
        drain: bool,
        limit: Option<usize>,
    ) -> PyResult<Py<PyAny>> {
        browser_network::captured_responses(
            &self.session,
            py,
            rule_id,
            since_seq,
            tab_id,
            drain,
            limit,
        )
    }

    /// Await the next captured HTTP response matching the given filter options.
    #[pyo3(signature = (*, rule_id=None, url_pattern=None, methods=None, status=None, tab_id=None, since_seq=None, timeout_ms=None))]
    fn wait_for_response(
        &self,
        py: Python<'_>,
        rule_id: Option<String>,
        url_pattern: Option<&Bound<'_, PyAny>>,
        methods: Option<Vec<String>>,
        status: Option<u16>,
        tab_id: Option<String>,
        since_seq: Option<u64>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        browser_network::wait_for_response(
            &self.session,
            py,
            rule_id,
            url_pattern,
            methods,
            status,
            tab_id,
            since_seq,
            timeout_ms,
        )
    }

    /// Query (and optionally drain) captured WebSocket frames from the bounded capture ring.
    #[pyo3(signature = (*, rule_id=None, since_seq=None, tab_id=None, ws_id=None, direction=None, drain=false, limit=None))]
    fn captured_ws_frames(
        &self,
        py: Python<'_>,
        rule_id: Option<String>,
        since_seq: Option<u64>,
        tab_id: Option<String>,
        ws_id: Option<u64>,
        direction: Option<String>,
        drain: bool,
        limit: Option<usize>,
    ) -> PyResult<Py<PyAny>> {
        browser_network::captured_ws_frames(
            &self.session,
            py,
            rule_id,
            since_seq,
            tab_id,
            ws_id,
            direction,
            drain,
            limit,
        )
    }

    /// Await the next captured WebSocket frame matching the given filter options.
    #[pyo3(signature = (*, rule_id=None, url_pattern=None, direction=None, payload_pattern=None, tab_id=None, since_seq=None, timeout_ms=None))]
    fn wait_for_ws_frame(
        &self,
        py: Python<'_>,
        rule_id: Option<String>,
        url_pattern: Option<&Bound<'_, PyAny>>,
        direction: Option<String>,
        payload_pattern: Option<&Bound<'_, PyAny>>,
        tab_id: Option<String>,
        since_seq: Option<u64>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        browser_network::wait_for_ws_frame(
            &self.session,
            py,
            rule_id,
            url_pattern,
            direction,
            payload_pattern,
            tab_id,
            since_seq,
            timeout_ms,
        )
    }

    /// Execute a direct V8-free HTTP(S) request reusing this browser's TLS/H2
    /// fingerprint, proxy, shared CookieJar, meter, and interceptor.
    #[pyo3(signature = (url, *, method="GET", headers=None, body=None, body_base64=None, header_mode="fetch", referer=None, follow_redirects=true, timeout_ms=None))]
    fn request(
        &self,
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
        browser_network::request(
            &self.session,
            py,
            url,
            method,
            headers,
            body,
            body_base64,
            header_mode,
            referer,
            follow_redirects,
            timeout_ms,
        )
    }

    /// Snapshot cumulative network bandwidth and request counters as a dict.
    fn bandwidth_stats(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        browser_network::bandwidth_stats(&self.session, py)
    }

    /// Snapshot per-instance static subresource cache metrics, or `None` if disabled.
    fn subresource_cache_stats(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        browser_network::subresource_cache_stats(&self.session, py)
    }

    /// Purge all cached static subresources for this browser instance.
    fn clear_subresource_cache(&self) -> PyResult<()> {
        browser_network::clear_subresource_cache(&self.session)
    }

    // -----------------------------------------------------------------------
    // Wave III download stream capture
    // -----------------------------------------------------------------------

    /// Query (and optionally drain) captured downloads from this browser's
    /// bounded FIFO download ring.
    #[pyo3(signature = (*, tab_id=None, since_seq=None, filename_pattern=None, drain=false, limit=None))]
    fn downloads(
        &self,
        py: Python<'_>,
        tab_id: Option<String>,
        since_seq: Option<u64>,
        filename_pattern: Option<&Bound<'_, PyAny>>,
        drain: bool,
        limit: Option<usize>,
    ) -> PyResult<Py<PyAny>> {
        exec_downloads(
            py,
            &self.session,
            tab_id,
            since_seq,
            filename_pattern,
            drain,
            limit,
        )
    }

    /// Clear all retained downloads for this browser instance and return the
    /// number of cleared entries.
    fn clear_downloads(&self) -> PyResult<usize> {
        self.session.ensure_open()?;
        Ok(self.session.handle.clear_downloads())
    }

    /// Await the next captured download matching the given filter options.
    #[pyo3(signature = (*, tab_id=None, since_seq=None, filename_pattern=None, url_pattern=None, timeout_ms=None))]
    fn wait_for_download(
        &self,
        py: Python<'_>,
        tab_id: Option<String>,
        since_seq: Option<u64>,
        filename_pattern: Option<&Bound<'_, PyAny>>,
        url_pattern: Option<&Bound<'_, PyAny>>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Py<PyAny>> {
        exec_wait_for_download(
            py,
            &self.session,
            tab_id,
            since_seq,
            filename_pattern,
            url_pattern,
            timeout_ms,
        )
    }

    // -----------------------------------------------------------------------
    // Persistence & lifecycle
    // -----------------------------------------------------------------------

    /// Export unified live cookies, `localStorage`, and `IndexedDB` as a JSON string.
    fn export_state(&self, py: Python<'_>) -> PyResult<String> {
        exec_export_state(py, &self.session)
    }

    /// Import cookies, `localStorage`, and `IndexedDB` from a JSON string.
    fn import_state(&self, py: Python<'_>, state_json: &str) -> PyResult<()> {
        exec_import_state(py, &self.session, state_json)
    }

    /// Persist live state to the bound profile store (`profile_id` + `data_dir`).
    fn save_state(&self, py: Python<'_>) -> PyResult<()> {
        exec_save_state(py, &self.session)
    }

    /// Return a dict snapshot of this browser instance's runtime metadata.
    fn info(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        self.session.ensure_open()?;
        let info = self.session.handle.info();
        serialize_to_py(py, &info)
    }

    /// Shut down and join all tab worker threads (idempotent).
    #[pyo3(signature = (save_state=false))]
    fn close(&self, py: Python<'_>, save_state: bool) -> PyResult<()> {
        self.session.close(py, save_state)
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    #[pyo3(signature = (_exc_type=None, _exc_value=None, _traceback=None))]
    fn __exit__(
        &self,
        py: Python<'_>,
        _exc_type: Option<Py<PyAny>>,
        _exc_value: Option<Py<PyAny>>,
        _traceback: Option<Py<PyAny>>,
    ) -> PyResult<bool> {
        self.session.close(py, false)?;
        Ok(false)
    }

    fn __repr__(&self) -> String {
        format!("Browser(instance_id={:?})", self.session.instance_id)
    }
});
