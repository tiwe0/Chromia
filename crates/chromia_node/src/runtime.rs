//! Async `BrowserSession` lifecycle and shared tab-targeted interaction helpers
//! for `chromia_node`.
//!
//! Every engine operation executes asynchronously on napi-rs's Tokio runtime so
//! the Node.js event loop is never blocked by V8 execution or network I/O.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chromia::host::{
    ClickOptions, CreateInstanceRequest, HoverOptions, InstanceHandle, InstanceManager,
    NetworkRulesConfig, PageSnapshot, PressOptions, ResourceType, ScrollOptions, StealthProfile,
    TypeOptions, WaitForOptions,
};
use chromia::profile_store::{FsProfileStore, ProfileConfig, ProfileStoreError};
use napi::Result;
use serde_json::Value;

use crate::convert::{
    ClickOpts, EvaluateOptions, HoverOpts, NavigateOptions, PressOpts, ScrollOpts,
    SelectOptionOpts, TypeOpts, WaitForOpts, build_query_html_js, build_select_option_options,
    build_spa_wait, parse_key_modifiers, parse_max_iterations, parse_mouse_button,
    parse_press_repeat, parse_timeout_ms, to_json_value, validate_press_key,
};
use crate::errors::{
    closed_err, display_to_napi, host_err_to_napi, invalid_arg, store_err_to_napi,
};

/// Validated launch configuration for one isolated [`BrowserSession`].
pub(crate) struct LaunchConfig {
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

/// Shared session state backing a `NativeBrowser` and every `NativeTab` /
/// `NativePage` spawned from it.
pub(crate) struct BrowserSession {
    pub(crate) manager: InstanceManager,
    pub(crate) instance_id: String,
    pub(crate) handle: Arc<InstanceHandle>,
    pub(crate) closed: AtomicBool,
}

impl BrowserSession {
    /// Launch a new isolated browser instance asynchronously.
    pub(crate) async fn launch(cfg: LaunchConfig) -> Result<Arc<Self>> {
        if cfg.profile_id.is_some() && cfg.data_dir.is_none() {
            return Err(invalid_arg(
                "dataDir must be specified when profileId is set",
            ));
        }
        if cfg.max_tabs == 0 {
            return Err(invalid_arg("maxTabs must be at least 1"));
        }

        let mut created_profile: Option<(FsProfileStore, String)> = None;
        let (manager, bound_profile_id, inline_profile) = match (cfg.data_dir, cfg.profile_id) {
            (Some(dir), Some(pid)) => {
                let profile_for_store = cfg.profile.clone();
                let proxy_for_store = cfg.proxy.clone();
                let align_geo = cfg.align_geo;
                let pid_for_store = pid.clone();
                let (store, created) = tokio::task::spawn_blocking(move || {
                    let store = FsProfileStore::open(&dir).map_err(store_err_to_napi)?;
                    match store.get(&pid_for_store) {
                        Ok(_) => Ok((store, false)),
                        Err(ProfileStoreError::NotFound(_)) => {
                            let pcfg = ProfileConfig::from_stealth_profile(
                                &pid_for_store,
                                profile_for_store,
                            )
                            .with_id(&pid_for_store)
                            .with_proxy(proxy_for_store)
                            .with_auto_calibrate_geo(align_geo);
                            store.create(&pcfg).map_err(store_err_to_napi)?;
                            Ok((store, true))
                        }
                        Err(err) => Err(store_err_to_napi(err)),
                    }
                })
                .await
                .map_err(display_to_napi)??;
                if created {
                    created_profile = Some((store.clone(), pid.clone()));
                }
                (InstanceManager::with_fs_store(1, store), Some(pid), None)
            }
            (Some(dir), None) => {
                let store = tokio::task::spawn_blocking(move || {
                    FsProfileStore::open(&dir).map_err(store_err_to_napi)
                })
                .await
                .map_err(display_to_napi)??;
                (
                    InstanceManager::with_fs_store(1, store),
                    None,
                    Some(cfg.profile),
                )
            }
            (None, None) => (InstanceManager::new(1), None, Some(cfg.profile)),
            (None, Some(_)) => {
                return Err(invalid_arg(
                    "dataDir must be specified when profileId is set",
                ));
            }
        };

        let req = CreateInstanceRequest {
            profile_id: bound_profile_id,
            profile: inline_profile,
            proxy: cfg.proxy,
            auto_calibrate_geo: Some(cfg.align_geo),
            max_tabs: Some(cfg.max_tabs),
            network_rules: cfg.network_rules,
            block_resource_types: cfg.block_resource_types,
            disable_subresource_cache: cfg.disable_subresource_cache,
            ..Default::default()
        };

        let info = match manager.create_instance(req).await {
            Ok(info) => info,
            Err(err) => {
                if let Some((store, pid)) = created_profile {
                    let _ = tokio::task::spawn_blocking(move || store.delete(&pid)).await;
                }
                return Err(host_err_to_napi(err));
            }
        };

        let handle = match manager.get_instance(&info.instance_id).await {
            Some(h) => h,
            None => {
                if let Some((store, pid)) = created_profile {
                    let _ = tokio::task::spawn_blocking(move || store.delete(&pid)).await;
                }
                return Err(display_to_napi("instance disappeared during launch"));
            }
        };

        Ok(Arc::new(Self {
            manager,
            instance_id: info.instance_id,
            handle,
            closed: AtomicBool::new(false),
        }))
    }

    /// Return `true` after `close()` has been invoked.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Return `Err(ERR_CHROMIA_CLOSED)` if `close()` has already been called.
    pub(crate) fn ensure_open(&self) -> Result<()> {
        if self.is_closed() {
            return Err(closed_err());
        }
        Ok(())
    }

    /// Idempotently shut down and join all tab V8 threads, optionally saving
    /// persistent state back to `dataDir` when bound to a `profileId`.
    pub(crate) async fn close(&self, save_state: bool) -> Result<()> {
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.manager
            .destroy_instance(&self.instance_id, save_state)
            .await
            .map_err(host_err_to_napi)
    }
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::SeqCst) {
            let manager = self.manager.clone();
            let instance_id = self.instance_id.clone();
            napi::bindgen_prelude::spawn(async move {
                let _ = manager.destroy_instance(&instance_id, false).await;
            });
        }
    }
}

/// Shared tab-targeted navigation helper.
pub(crate) async fn exec_tab_navigate(
    session: Arc<BrowserSession>,
    tab_id: String,
    url: String,
    options: Option<NavigateOptions>,
) -> Result<PageSnapshot> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let max_iter = parse_max_iterations(opts.max_iterations)?;
    let timeout = parse_timeout_ms(opts.timeout_ms, "navigation")?;
    let wait = build_spa_wait(
        opts.wait_for_selector,
        opts.wait_for_function,
        opts.wait_for_network_idle_ms,
        opts.network_idle_max_inflight,
    );
    session
        .handle
        .tab_navigate_with_options(&tab_id, &url, max_iter, timeout, wait)
        .await
        .map_err(host_err_to_napi)
}

/// Shared tab-targeted JS evaluate helper.
pub(crate) async fn exec_tab_evaluate(
    session: Arc<BrowserSession>,
    tab_id: String,
    js: String,
    options: Option<EvaluateOptions>,
) -> Result<String> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let timeout = parse_timeout_ms(opts.timeout_ms, "evaluate")?;
    session
        .handle
        .tab_evaluate_with_options(&tab_id, &js, opts.await_promise.unwrap_or(false), timeout)
        .await
        .map_err(host_err_to_napi)
}

/// Shared tab-targeted `queryText` helper.
pub(crate) async fn exec_tab_query_text(
    session: Arc<BrowserSession>,
    tab_id: String,
    selector: String,
) -> Result<Option<String>> {
    session.ensure_open()?;
    if selector.trim().is_empty() {
        return Err(invalid_arg("selector cannot be empty"));
    }
    session
        .handle
        .tab_query_text(&tab_id, &selector)
        .await
        .map_err(host_err_to_napi)
}

/// Shared tab-targeted `queryHtml` helper (`document.querySelector(selector)?.outerHTML`).
pub(crate) async fn exec_tab_query_html(
    session: Arc<BrowserSession>,
    tab_id: String,
    selector: String,
) -> Result<Option<String>> {
    session.ensure_open()?;
    let js = build_query_html_js(&selector)?;
    let raw = session
        .handle
        .tab_evaluate_with_options(&tab_id, &js, false, None)
        .await
        .map_err(host_err_to_napi)?;
    serde_json::from_str::<Option<String>>(&raw).map_err(display_to_napi)
}

/// Shared tab-targeted `content` helper.
pub(crate) async fn exec_tab_content(
    session: Arc<BrowserSession>,
    tab_id: String,
) -> Result<String> {
    session.ensure_open()?;
    session
        .handle
        .tab_content(&tab_id)
        .await
        .map_err(host_err_to_napi)
}

/// Shared tab-targeted `click` helper.
pub(crate) async fn exec_tab_click(
    session: Arc<BrowserSession>,
    tab_id: String,
    selector: String,
    options: Option<ClickOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "click")?;
    let click_count = opts.click_count.unwrap_or(1);
    if click_count == 0 || click_count > 3 {
        return Err(invalid_arg("clickCount must be in 1..=3"));
    }
    let host_opts = ClickOptions {
        selector,
        button: parse_mouse_button(opts.button.as_deref())?,
        click_count: click_count as u8,
        humanize: opts.humanize.unwrap_or(true),
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let res = session
        .handle
        .tab_click(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Shared tab-targeted `typeText` helper.
pub(crate) async fn exec_tab_type(
    session: Arc<BrowserSession>,
    tab_id: String,
    selector: String,
    text: String,
    options: Option<TypeOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "typeText")?;
    if let Some(w) = opts.wpm
        && (!w.is_finite() || w <= 0.0)
    {
        return Err(invalid_arg("wpm must be a positive finite number"));
    }
    let host_opts = TypeOptions {
        selector,
        text,
        clear: opts.clear.unwrap_or(false),
        press_enter: opts.press_enter.unwrap_or(false),
        humanize: opts.humanize.unwrap_or(true),
        wpm: opts.wpm.map(|w| w as f32),
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let res = session
        .handle
        .tab_type_text(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Shared tab-targeted `scroll` helper.
pub(crate) async fn exec_tab_scroll(
    session: Arc<BrowserSession>,
    tab_id: String,
    options: Option<ScrollOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let host_opts = ScrollOptions {
        selector: opts.selector,
        delta_x: opts.delta_x.unwrap_or(0.0),
        delta_y: opts.delta_y.unwrap_or(0.0),
        to_top: opts.to_top.unwrap_or(false),
        to_bottom: opts.to_bottom.unwrap_or(false),
        humanize: opts.humanize.unwrap_or(true),
    };
    let res = session
        .handle
        .tab_scroll(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Shared tab-targeted `waitFor` helper.
pub(crate) async fn exec_tab_wait_for(
    session: Arc<BrowserSession>,
    tab_id: String,
    options: Option<WaitForOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "waitFor")?;
    let host_opts = WaitForOptions {
        selector: opts.selector,
        function: opts.function,
        network_idle_ms: opts.network_idle_ms.map(u64::from),
        network_idle_max_inflight: opts.network_idle_max_inflight.map(|v| v as usize),
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let res = session
        .handle
        .tab_wait_for(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Shared tab-targeted `hover` helper.
pub(crate) async fn exec_tab_hover(
    session: Arc<BrowserSession>,
    tab_id: String,
    selector: String,
    options: Option<HoverOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let sel = selector.trim();
    if sel.is_empty() {
        return Err(invalid_arg("selector cannot be empty"));
    }
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "hover")?;
    let host_opts = HoverOptions {
        selector: sel.to_string(),
        humanize: opts.humanize.unwrap_or(true),
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let res = session
        .handle
        .tab_hover(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Shared tab-targeted `press` helper.
pub(crate) async fn exec_tab_press(
    session: Arc<BrowserSession>,
    tab_id: String,
    key: String,
    options: Option<PressOpts>,
) -> Result<Value> {
    session.ensure_open()?;
    let k = validate_press_key(&key)?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "press")?;
    let host_opts = PressOptions {
        key: k,
        selector: opts.selector,
        modifiers: parse_key_modifiers(opts.modifiers)?,
        repeat: parse_press_repeat(opts.repeat)?,
        humanize: opts.humanize.unwrap_or(true),
        timeout_ms: opts.timeout_ms.map(u64::from),
    };
    let res = session
        .handle
        .tab_press(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}

/// Shared tab-targeted `selectOption` helper.
pub(crate) async fn exec_tab_select_option(
    session: Arc<BrowserSession>,
    tab_id: String,
    selector: String,
    options: SelectOptionOpts,
) -> Result<Value> {
    session.ensure_open()?;
    let host_opts = build_select_option_options(&selector, options)?;
    let res = session
        .handle
        .tab_select_option(&tab_id, host_opts)
        .await
        .map_err(host_err_to_napi)?;
    to_json_value(&res)
}
