//! Active-tab navigation, tab creation, Σ-Λ interaction, and state persistence
//! runners for Python [`crate::browser::Browser`].
//!
//! Kept in a dedicated module alongside `browser_files.rs` and
//! `browser_network.rs` so `browser.rs` stays strictly below the 800-line
//! ceiling. Every blocking/async call releases the Python GIL via
//! `py.detach(...)`.

use std::sync::Arc;

use chromia::host::{
    ClickOptions, CreateTabRequest, HostError, ScrollOptions, SpaWaitOptions, TypeOptions,
    WaitForOptions,
};
use chromia::profile_store::PersistedState;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::convert::{parse_mouse_button, parse_timeout_ms, serialize_to_py};
use crate::errors::{display_to_chromia_err, host_err_to_py};
use crate::page::Page;
use crate::runtime::{BrowserSession, tokio_rt};
use crate::tab::Tab;

/// Active-tab `navigate` runner for [`crate::browser::Browser`].
pub(crate) fn exec_active_navigate(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    url: &str,
    max_iterations: u8,
    timeout_ms: Option<u64>,
    wait: Option<SpaWaitOptions>,
) -> PyResult<Page> {
    session.ensure_open()?;
    let timeout = parse_timeout_ms(timeout_ms, "navigation")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let url = url.to_string();
    let (tab_id, snap) = py
        .detach(move || {
            rt.block_on(async {
                if let Some(tid) = handle.info().active_tab_id {
                    match handle
                        .tab_navigate_with_options(
                            &tid,
                            &url,
                            max_iterations,
                            timeout,
                            wait.clone(),
                        )
                        .await
                    {
                        Ok(snap) => return Ok((tid, snap)),
                        Err(HostError::TabNotFound(_)) => {}
                        Err(err) => return Err(err),
                    }
                }
                let snap = handle
                    .navigate_with_options(&url, max_iterations, timeout, wait)
                    .await?;
                let tid = handle
                    .info()
                    .active_tab_id
                    .unwrap_or_else(|| "tab-1".to_string());
                Ok((tid, snap))
            })
        })
        .map_err(host_err_to_py)?;
    Ok(Page {
        session: Arc::clone(session),
        tab_id,
        snap,
    })
}

/// `new_tab` runner for [`crate::browser::Browser`].
pub(crate) fn exec_new_tab(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    req: CreateTabRequest,
) -> PyResult<Tab> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let info = py
        .detach(move || rt.block_on(handle.create_tab(req)))
        .map_err(host_err_to_py)?;
    Ok(Tab {
        session: Arc::clone(session),
        tab_id: info.tab_id,
    })
}

/// Active-tab `click` runner for [`crate::browser::Browser`].
pub(crate) fn exec_active_click(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    selector: &str,
    button: &str,
    click_count: u8,
    humanize: bool,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "click")?;
    let opts = ClickOptions {
        selector: selector.to_string(),
        button: parse_mouse_button(button)?,
        click_count,
        humanize,
        timeout_ms,
    };
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let res = py
        .detach(move || rt.block_on(handle.click(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Active-tab `type_text` runner for [`crate::browser::Browser`].
pub(crate) fn exec_active_type_text(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    opts: TypeOptions,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(opts.timeout_ms, "type_text")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let res = py
        .detach(move || rt.block_on(handle.type_text(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Active-tab `scroll` runner for [`crate::browser::Browser`].
pub(crate) fn exec_active_scroll(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    opts: ScrollOptions,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let res = py
        .detach(move || rt.block_on(handle.scroll(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Active-tab `wait_for` runner for [`crate::browser::Browser`].
pub(crate) fn exec_active_wait_for(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    opts: WaitForOptions,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(opts.timeout_ms, "wait_for")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let res = py
        .detach(move || rt.block_on(handle.wait_for(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Export live cookies, `localStorage`, and `IndexedDB` as a JSON string.
pub(crate) fn exec_export_state(py: Python<'_>, session: &Arc<BrowserSession>) -> PyResult<String> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let state = py
        .detach(move || rt.block_on(handle.export_state()))
        .map_err(host_err_to_py)?;
    serde_json::to_string(&state).map_err(display_to_chromia_err)
}

/// Import cookies, `localStorage`, and `IndexedDB` from a JSON string.
pub(crate) fn exec_import_state(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    state_json: &str,
) -> PyResult<()> {
    session.ensure_open()?;
    let state: PersistedState = serde_json::from_str(state_json)
        .map_err(|e| PyValueError::new_err(format!("invalid state_json: {e}")))?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    py.detach(move || rt.block_on(handle.import_state(state)))
        .map_err(host_err_to_py)
}

/// Persist live state to the bound profile store (`profile_id` + `data_dir`).
pub(crate) fn exec_save_state(py: Python<'_>, session: &Arc<BrowserSession>) -> PyResult<()> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let manager = session.manager.clone();
    let instance_id = session.instance_id.clone();
    py.detach(move || rt.block_on(manager.save_state(&instance_id)))
        .map_err(host_err_to_py)?;
    Ok(())
}
