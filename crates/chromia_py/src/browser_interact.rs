//! Active-tab navigation, tab creation, Σ-Λ interaction, and state persistence
//! runners for Python [`crate::browser::Browser`].
//!
//! Kept in a dedicated module alongside `browser_files.rs` and
//! `browser_network.rs` so `browser.rs` stays strictly below the 800-line
//! ceiling. Every blocking/async call releases the Python GIL via
//! `py.detach(...)`.

use std::sync::Arc;

use chromia::host::{
    ClickOptions, CreateTabRequest, HostError, NetworkRulesConfig, ScrollOptions, TypeOptions,
    WaitForOptions, stealth::presets,
};
use chromia::profile_store::PersistedState;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::convert::{
    build_spa_wait, deserialize_from_py, parse_mouse_button, parse_resource_types,
    parse_timeout_ms, serialize_to_py,
};
use crate::errors::{TabNotFoundError, display_to_chromia_err, host_err_to_py};
use crate::page::Page;
use crate::profile::Profile;
use crate::runtime::{BrowserSession, LaunchOptions, tokio_rt};
use crate::tab::{Tab, TabInfo};

/// Construct and launch a new [`BrowserSession`] from `Browser.__init__` args.
pub(crate) fn exec_browser_new(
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
) -> PyResult<Arc<BrowserSession>> {
    let stealth = profile
        .map(|p| p.inner)
        .unwrap_or_else(presets::chrome_160_macos);
    let block_types = match block_resource_types {
        Some(items) => parse_resource_types(items)?,
        None => Vec::new(),
    };
    let rules = match network_rules {
        Some(obj) => Some(deserialize_from_py::<NetworkRulesConfig>(obj)?),
        None => None,
    };
    BrowserSession::launch(
        py,
        LaunchOptions {
            profile: stealth,
            proxy,
            align_geo,
            profile_id,
            data_dir,
            max_tabs,
            block_resource_types: block_types,
            network_rules: rules,
            disable_subresource_cache,
        },
    )
}

/// Active-tab `evaluate` runner releasing the GIL.
pub(crate) fn exec_active_evaluate(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    js: &str,
    await_promise: bool,
    timeout_ms: Option<u64>,
) -> PyResult<String> {
    session.ensure_open()?;
    let timeout = parse_timeout_ms(timeout_ms, "evaluate")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let js = js.to_string();
    py.detach(move || rt.block_on(handle.evaluate_with_options(&js, await_promise, timeout)))
        .map_err(host_err_to_py)
}

/// Active-tab `query_text` runner releasing the GIL.
pub(crate) fn exec_active_query_text(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    selector: &str,
) -> PyResult<Option<String>> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let selector = selector.to_string();
    py.detach(move || rt.block_on(handle.query_text(&selector)))
        .map_err(host_err_to_py)
}

/// Active-tab `new_tab` runner accepting raw keyword arguments.
pub(crate) fn exec_new_tab_args(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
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
    session.ensure_open()?;
    let timeout = parse_timeout_ms(timeout_ms, "navigation")?;
    let wait = build_spa_wait(
        wait_for_selector,
        wait_for_function,
        wait_for_network_idle_ms,
        network_idle_max_inflight,
    );
    exec_new_tab(
        py,
        session,
        CreateTabRequest {
            url,
            name,
            activate,
            max_iterations: Some(max_iterations),
            timeout,
            wait,
        },
    )
}

/// List all open tabs in creation order.
pub(crate) fn exec_tabs(session: &Arc<BrowserSession>) -> PyResult<Vec<TabInfo>> {
    session.ensure_open()?;
    Ok(session
        .handle
        .list_tabs()
        .into_iter()
        .map(TabInfo::from_host)
        .collect())
}

/// Look up an open tab by `tab_id`.
pub(crate) fn exec_tab_lookup(session: &Arc<BrowserSession>, tab_id: &str) -> PyResult<Tab> {
    session.ensure_open()?;
    let _ = session.handle.tab_info(tab_id).map_err(host_err_to_py)?;
    Ok(Tab {
        session: Arc::clone(session),
        tab_id: tab_id.to_string(),
    })
}

/// Return a [`Tab`] handle for the active tab.
pub(crate) fn exec_active_tab(session: &Arc<BrowserSession>) -> PyResult<Tab> {
    session.ensure_open()?;
    let tab_id = session
        .handle
        .info()
        .active_tab_id
        .ok_or_else(|| TabNotFoundError::new_err("no active tab open"))?;
    Ok(Tab {
        session: Arc::clone(session),
        tab_id,
    })
}

/// Activate `tab_id` and return its [`TabInfo`].
pub(crate) fn exec_activate_tab(session: &Arc<BrowserSession>, tab_id: &str) -> PyResult<TabInfo> {
    session.ensure_open()?;
    session
        .handle
        .activate_tab(tab_id)
        .map(TabInfo::from_host)
        .map_err(host_err_to_py)
}

/// Close `tab_id` and join its V8 worker thread.
pub(crate) fn exec_close_tab(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
) -> PyResult<()> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    py.detach(move || rt.block_on(handle.close_tab(&tid)))
        .map_err(host_err_to_py)
}

/// Active-tab `navigate` runner for [`crate::browser::Browser`].
pub(crate) fn exec_active_navigate(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    url: &str,
    max_iterations: u8,
    timeout_ms: Option<u64>,
    wait_for_selector: Option<String>,
    wait_for_function: Option<String>,
    wait_for_network_idle_ms: Option<u64>,
    network_idle_max_inflight: Option<usize>,
) -> PyResult<Page> {
    let wait = build_spa_wait(
        wait_for_selector,
        wait_for_function,
        wait_for_network_idle_ms,
        network_idle_max_inflight,
    );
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
