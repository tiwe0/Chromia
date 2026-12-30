//! Shared multi-threaded Tokio runtime and per-`Browser` [`BrowserSession`]
//! lifecycle & tab-operation helpers.
//!
//! Every blocking/async engine call runs strictly inside `py.detach(...)` so
//! Python threads and `asyncio` event loops are never stalled by V8 or network I/O.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chromia::host::{
    ClickOptions, ClickResult, CreateInstanceRequest, HoverOptions, HoverResult, InstanceHandle,
    InstanceManager, KeyModifier, MAX_PRESS_REPEAT, NetworkRulesConfig, PageSnapshot, PressOptions,
    PressResult, ResourceType, ScrollOptions, ScrollResult, SelectOptionOptions,
    SelectOptionResult, SpaWaitOptions, StealthProfile, TypeOptions, TypeResult, WaitForOptions,
    WaitForResult,
};
use chromia::profile_store::{FsProfileStore, ProfileConfig, ProfileStoreError};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::convert::{parse_mouse_button, parse_timeout_ms, serialize_to_py};
use crate::errors::{ChromiaError, host_err_to_py, store_err_to_py};

static TOKIO_RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();

/// Borrow the shared process-wide 2-thread Tokio runtime backing Python calls.
pub(crate) fn tokio_rt() -> PyResult<&'static tokio::runtime::Runtime> {
    let res = TOKIO_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("chromia-py-rt")
            .enable_all()
            .build()
            .map_err(|e| format!("failed to initialize chromia tokio runtime: {e}"))
    });
    res.as_ref()
        .map_err(|msg| ChromiaError::new_err(msg.clone()))
}

/// Configuration used to launch one isolated [`BrowserSession`].
pub(crate) struct LaunchOptions {
    pub(crate) profile: StealthProfile,
    pub(crate) proxy: Option<String>,
    pub(crate) align_geo: bool,
    pub(crate) profile_id: Option<String>,
    pub(crate) data_dir: Option<String>,
    pub(crate) max_tabs: usize,
    pub(crate) block_resource_types: Vec<ResourceType>,
    pub(crate) network_rules: Option<NetworkRulesConfig>,
    pub(crate) disable_subresource_cache: bool,
}

/// Shared session state backing a [`crate::browser::Browser`] and every
/// [`crate::tab::Tab`] / [`crate::page::Page`] spawned from it.
pub(crate) struct BrowserSession {
    pub(crate) manager: InstanceManager,
    pub(crate) instance_id: String,
    pub(crate) handle: Arc<InstanceHandle>,
    pub(crate) closed: AtomicBool,
}

impl BrowserSession {
    /// Launch a new isolated browser instance inside `py.detach(...)`.
    pub(crate) fn launch(py: Python<'_>, opts: LaunchOptions) -> PyResult<Arc<Self>> {
        if opts.profile_id.is_some() && opts.data_dir.is_none() {
            return Err(PyValueError::new_err(
                "data_dir must be specified when profile_id is set",
            ));
        }
        if opts.max_tabs == 0 {
            return Err(PyValueError::new_err("max_tabs must be at least 1"));
        }
        let rt = tokio_rt()?;
        py.detach(move || launch_blocking(rt, opts))
    }

    /// Return `Err(ChromiaError)` if `close()` has already been called.
    pub(crate) fn ensure_open(&self) -> PyResult<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(ChromiaError::new_err("browser is closed"));
        }
        Ok(())
    }

    /// Idempotently shut down and join all tab V8 threads, optionally saving
    /// persistent state back to `data_dir` when bound to a `profile_id`.
    pub(crate) fn close(&self, py: Python<'_>, save_state: bool) -> PyResult<()> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let rt = tokio_rt()?;
        let manager = self.manager.clone();
        let instance_id = self.instance_id.clone();
        py.detach(move || rt.block_on(manager.destroy_instance(&instance_id, save_state)))
            .map_err(host_err_to_py)
    }
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::SeqCst)
            && let Ok(rt) = tokio_rt()
        {
            let manager = self.manager.clone();
            let instance_id = self.instance_id.clone();
            rt.spawn(async move {
                let _ = manager.destroy_instance(&instance_id, false).await;
            });
        }
    }
}

fn launch_blocking(
    rt: &'static tokio::runtime::Runtime,
    opts: LaunchOptions,
) -> PyResult<Arc<BrowserSession>> {
    let mut created_profile: Option<(FsProfileStore, String)> = None;
    let (manager, bound_profile_id, inline_profile) = match (opts.data_dir, opts.profile_id) {
        (Some(dir), Some(pid)) => {
            let store = FsProfileStore::open(&dir).map_err(store_err_to_py)?;
            match store.get(&pid) {
                Ok(_) => {}
                Err(ProfileStoreError::NotFound(_)) => {
                    let cfg = ProfileConfig::from_stealth_profile(&pid, opts.profile.clone())
                        .with_id(&pid)
                        .with_proxy(opts.proxy.clone())
                        .with_auto_calibrate_geo(opts.align_geo);
                    store.create(&cfg).map_err(store_err_to_py)?;
                    created_profile = Some((store.clone(), pid.clone()));
                }
                Err(err) => return Err(store_err_to_py(err)),
            }
            (InstanceManager::with_fs_store(1, store), Some(pid), None)
        }
        (Some(dir), None) => {
            let store = FsProfileStore::open(&dir).map_err(store_err_to_py)?;
            (
                InstanceManager::with_fs_store(1, store),
                None,
                Some(opts.profile),
            )
        }
        (None, None) => (InstanceManager::new(1), None, Some(opts.profile)),
        (None, Some(_)) => {
            return Err(PyValueError::new_err(
                "data_dir must be specified when profile_id is set",
            ));
        }
    };

    let req = CreateInstanceRequest {
        profile_id: bound_profile_id,
        profile: inline_profile,
        proxy: opts.proxy,
        auto_calibrate_geo: Some(opts.align_geo),
        max_tabs: Some(opts.max_tabs),
        network_rules: opts.network_rules,
        block_resource_types: opts.block_resource_types,
        disable_subresource_cache: opts.disable_subresource_cache,
        ..Default::default()
    };

    let launch_res = rt.block_on(async {
        let info = manager.create_instance(req).await.map_err(host_err_to_py)?;
        let handle = manager
            .get_instance(&info.instance_id)
            .await
            .ok_or_else(|| ChromiaError::new_err("instance disappeared during launch"))?;
        Ok::<_, PyErr>((info.instance_id, handle))
    });
    let (instance_id, handle) = match launch_res {
        Ok(pair) => pair,
        Err(err) => {
            if let Some((store, pid)) = created_profile {
                let _ = store.delete(&pid);
            }
            return Err(err);
        }
    };

    Ok(Arc::new(BrowserSession {
        manager,
        instance_id,
        handle,
        closed: AtomicBool::new(false),
    }))
}

/// Shared tab-targeted navigation runner releasing the GIL.
pub(crate) fn exec_tab_navigate(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    url: &str,
    max_iterations: u8,
    timeout: Option<Duration>,
    wait: Option<SpaWaitOptions>,
) -> PyResult<PageSnapshot> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let url = url.to_string();
    py.detach(move || {
        rt.block_on(handle.tab_navigate_with_options(&tid, &url, max_iterations, timeout, wait))
    })
    .map_err(host_err_to_py)
}

/// Shared tab-targeted JS evaluate runner releasing the GIL.
pub(crate) fn exec_tab_evaluate(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    js: &str,
    await_promise: bool,
    timeout_ms: Option<u64>,
) -> PyResult<String> {
    session.ensure_open()?;
    let timeout = parse_timeout_ms(timeout_ms, "evaluate")?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let js = js.to_string();
    py.detach(move || {
        rt.block_on(handle.tab_evaluate_with_options(&tid, &js, await_promise, timeout))
    })
    .map_err(host_err_to_py)
}

/// Shared tab-targeted `query_text` runner releasing the GIL.
pub(crate) fn exec_tab_query_text(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    selector: &str,
) -> PyResult<Option<String>> {
    session.ensure_open()?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let selector = selector.to_string();
    py.detach(move || rt.block_on(handle.tab_query_text(&tid, &selector)))
        .map_err(host_err_to_py)
}

/// Shared tab-targeted `click` runner releasing the GIL.
pub(crate) fn exec_tab_click(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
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
    let tid = tab_id.to_string();
    let res: ClickResult = py
        .detach(move || rt.block_on(handle.tab_click(&tid, opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Shared tab-targeted `type_text` / `type` runner releasing the GIL.
pub(crate) fn exec_tab_type(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    selector: &str,
    text: &str,
    clear: bool,
    press_enter: bool,
    humanize: bool,
    wpm: Option<f32>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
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
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let res: TypeResult = py
        .detach(move || rt.block_on(handle.tab_type_text(&tid, opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Shared tab-targeted `scroll` runner releasing the GIL.
pub(crate) fn exec_tab_scroll(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    selector: Option<String>,
    delta_x: f64,
    delta_y: f64,
    to_top: bool,
    to_bottom: bool,
    humanize: bool,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let opts = ScrollOptions {
        selector,
        delta_x,
        delta_y,
        to_top,
        to_bottom,
        humanize,
    };
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let res: ScrollResult = py
        .detach(move || rt.block_on(handle.tab_scroll(&tid, opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Shared tab-targeted `wait_for` runner releasing the GIL.
pub(crate) fn exec_tab_wait_for(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    selector: Option<String>,
    function: Option<String>,
    network_idle_ms: Option<u64>,
    network_idle_max_inflight: Option<usize>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "wait_for")?;
    let opts = WaitForOptions {
        selector,
        function,
        network_idle_ms,
        network_idle_max_inflight,
        timeout_ms,
    };
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let res: WaitForResult = py
        .detach(move || rt.block_on(handle.tab_wait_for(&tid, opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Validate and parse optional key modifier names (`control`/`ctrl`, `shift`, `alt`/`option`, `meta`/`cmd`/`command`).
pub(crate) fn parse_key_modifiers(raw: Option<Vec<String>>) -> PyResult<Vec<KeyModifier>> {
    let Some(items) = raw else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let m = match item.trim().to_ascii_lowercase().as_str() {
            "control" | "ctrl" => KeyModifier::Control,
            "shift" => KeyModifier::Shift,
            "alt" | "option" => KeyModifier::Alt,
            "meta" | "cmd" | "command" => KeyModifier::Meta,
            _ => {
                return Err(PyValueError::new_err(format!(
                    "invalid key modifier {item:?}: expected 'control', 'shift', 'alt', or 'meta'"
                )));
            }
        };
        out.push(m);
    }
    Ok(out)
}

/// Validate `press(key, ...)` while preserving literal Space (`" "`) and
/// modifier chords ending in Space (e.g. `"Shift+ "`).
pub(crate) fn validate_press_key(key: &str) -> PyResult<String> {
    if key.is_empty() || (key.trim().is_empty() && key != " ") {
        return Err(PyValueError::new_err("key cannot be empty"));
    }
    Ok(key.to_string())
}

/// Validate `press(..., repeat=...)` (`1..=MAX_PRESS_REPEAT`).
pub(crate) fn parse_press_repeat(repeat: u8) -> PyResult<u8> {
    if repeat == 0 || repeat > MAX_PRESS_REPEAT {
        return Err(PyValueError::new_err(format!(
            "repeat must be in 1..={MAX_PRESS_REPEAT}"
        )));
    }
    Ok(repeat)
}

/// Merge singular (`value`/`label`/`index`) and plural (`values`/`labels`/`indices`)
/// selection criteria and validate at least one criterion and `timeout_ms`.
pub(crate) fn build_select_option_options(
    selector: &str,
    value: Option<String>,
    values: Option<Vec<String>>,
    label: Option<String>,
    labels: Option<Vec<String>>,
    index: Option<usize>,
    indices: Option<Vec<usize>>,
    timeout_ms: Option<u64>,
) -> PyResult<SelectOptionOptions> {
    let sel = selector.trim();
    if sel.is_empty() {
        return Err(PyValueError::new_err("selector cannot be empty"));
    }
    let _ = parse_timeout_ms(timeout_ms, "select_option")?;
    let mut all_values = values.unwrap_or_default();
    if let Some(v) = value {
        all_values.push(v);
    }
    let mut all_labels = labels.unwrap_or_default();
    if let Some(l) = label {
        all_labels.push(l);
    }
    let mut all_indices = indices.unwrap_or_default();
    if let Some(i) = index {
        all_indices.push(i);
    }
    if all_values.is_empty() && all_labels.is_empty() && all_indices.is_empty() {
        return Err(PyValueError::new_err(
            "provide at least one of value/values, label/labels, or index/indices",
        ));
    }
    Ok(SelectOptionOptions {
        selector: sel.to_string(),
        values: all_values,
        labels: all_labels,
        indices: all_indices,
        timeout_ms,
    })
}

/// Shared tab-targeted `hover` runner releasing the GIL.
pub(crate) fn exec_tab_hover(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    selector: &str,
    humanize: bool,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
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
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let res: HoverResult = py
        .detach(move || rt.block_on(handle.tab_hover(&tid, opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Shared tab-targeted `press` runner releasing the GIL.
pub(crate) fn exec_tab_press(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    key: &str,
    selector: Option<String>,
    modifiers: Option<Vec<String>>,
    repeat: u8,
    humanize: bool,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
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
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let res: PressResult = py
        .detach(move || rt.block_on(handle.tab_press(&tid, opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Shared tab-targeted `select_option` runner releasing the GIL.
pub(crate) fn exec_tab_select_option(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    selector: &str,
    value: Option<String>,
    values: Option<Vec<String>>,
    label: Option<String>,
    labels: Option<Vec<String>>,
    index: Option<usize>,
    indices: Option<Vec<usize>>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let opts = build_select_option_options(
        selector, value, values, label, labels, index, indices, timeout_ms,
    )?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let res: SelectOptionResult = py
        .detach(move || rt.block_on(handle.tab_select_option(&tid, opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Active-tab `hover` runner releasing the GIL.
pub(crate) fn exec_active_hover(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    selector: &str,
    humanize: bool,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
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
    let handle = Arc::clone(&session.handle);
    let res: HoverResult = py
        .detach(move || rt.block_on(handle.hover(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Active-tab `press` runner releasing the GIL.
pub(crate) fn exec_active_press(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    key: &str,
    selector: Option<String>,
    modifiers: Option<Vec<String>>,
    repeat: u8,
    humanize: bool,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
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
    let handle = Arc::clone(&session.handle);
    let res: PressResult = py
        .detach(move || rt.block_on(handle.press(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}

/// Active-tab `select_option` runner releasing the GIL.
pub(crate) fn exec_active_select_option(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    selector: &str,
    value: Option<String>,
    values: Option<Vec<String>>,
    label: Option<String>,
    labels: Option<Vec<String>>,
    index: Option<usize>,
    indices: Option<Vec<usize>>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let opts = build_select_option_options(
        selector, value, values, label, labels, index, indices, timeout_ms,
    )?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let res: SelectOptionResult = py
        .detach(move || rt.block_on(handle.select_option(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &res)
}
