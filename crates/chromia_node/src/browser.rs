//! N-API `NativeBrowser` class backed by an isolated
//! `chromia::host::InstanceHandle` with multi-tab context, Σ-Λ humanize
//! interactions, Wave A network capture/policy/`APIRequestContext`, C1
//! `SubresourceCache`, cookies, and persistent profile state.

use std::sync::Arc;

use chromia::host::{
    ClickOptions, CreateTabRequest, HostError, HoverOptions, PressOptions, ScrollOptions,
    TypeOptions, WaitForOptions,
};
use chromia::profile_store::PersistedState;
use napi::{Result, Status};
use napi_derive::napi;
use serde_json::Value;

use crate::convert::{
    ApiRequestOpts, BrowserLaunchOptions, CapturedQueryOptions, ClickOpts, CookieInput,
    DeleteCookiesFilter, DownloadQueryOpts, EvaluateOptions, HoverOpts, NavigateOptions,
    NewTabOptions, PressOpts, ScrollOpts, SelectOptionOpts, SetInputFilesOpts, TypeOpts,
    WaitForDownloadOpts, WaitForOpts, WaitForResponseOpts, WaitForWsFrameOpts,
    WsCapturedQueryOptions, build_query_html_js, build_select_option_options, build_spa_wait,
    parse_key_modifiers, parse_max_iterations, parse_mouse_button, parse_network_rules,
    parse_press_repeat, parse_resource_types, parse_timeout_ms, resolve_launch_profile,
    to_json_value, validate_press_key,
};
use crate::errors::{
    CODE_TAB_NOT_FOUND, coded_err, display_to_napi, host_err_to_napi, invalid_arg,
};
use crate::files;
use crate::frame::{NativeFrame, exec_list_frames, parse_frame_target};
use crate::network;
use crate::page::NativePage;
use crate::runtime::{BrowserSession, LaunchConfig};
use crate::tab::NativeTab;

/// An isolated stealth headless browser instance with multi-tab context,
/// native Σ-Λ interactions, network capture/blocking/mocking, V8-free HTTP
/// requests, and per-instance immutable subresource caching.
#[napi]
pub struct NativeBrowser {
    pub(crate) session: Arc<BrowserSession>,
}

#[napi]
impl NativeBrowser {
    /// Launch a new isolated stealth browser instance asynchronously.
    #[napi(factory)]
    pub async fn launch(options: Option<BrowserLaunchOptions>) -> Result<Self> {
        let opts = options.unwrap_or_default();
        let profile =
            resolve_launch_profile(opts.profile.as_deref(), opts.profile_path.as_deref()).await?;
        let block_resource_types = match opts.block_resource_types {
            Some(items) => parse_resource_types(items)?,
            None => Vec::new(),
        };
        let network_rules = match opts.network_rules {
            Some(val) => Some(parse_network_rules(val)?),
            None => None,
        };
        let max_tabs = opts.max_tabs.unwrap_or(32) as usize;
        let session = BrowserSession::launch(LaunchConfig {
            profile,
            proxy: opts.proxy,
            align_geo: opts.align_geo.unwrap_or(false),
            profile_id: opts.profile_id,
            data_dir: opts.data_dir,
            max_tabs,
            block_resource_types,
            network_rules,
            disable_subresource_cache: opts.disable_subresource_cache.unwrap_or(false),
        })
        .await?;
        Ok(Self { session })
    }

    /// Return this instance's unique identifier.
    #[napi(getter)]
    pub fn instance_id(&self) -> String {
        self.session.instance_id.clone()
    }

    /// Return `true` if `close()` has already been called.
    #[napi]
    pub fn is_closed(&self) -> bool {
        self.session.is_closed()
    }

    /// Return runtime metadata for this browser instance.
    #[napi]
    pub fn info(&self) -> Result<Value> {
        self.session.ensure_open()?;
        let info = self.session.handle.info();
        to_json_value(&info)
    }

    /// Navigate the active tab to `url` and return a `NativePage` bound to it.
    #[napi]
    pub async fn navigate(
        &self,
        url: String,
        options: Option<NavigateOptions>,
    ) -> Result<NativePage> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let max_iter = parse_max_iterations(opts.max_iterations)?;
        let timeout = parse_timeout_ms(opts.timeout_ms, "navigation")?;
        let wait = build_spa_wait(
            opts.wait_for_selector,
            opts.wait_for_function,
            opts.wait_for_network_idle_ms,
            opts.network_idle_max_inflight,
        );

        let handle = Arc::clone(&self.session.handle);
        if let Some(tid) = handle.info().active_tab_id {
            match handle
                .tab_navigate_with_options(&tid, &url, max_iter, timeout, wait.clone())
                .await
            {
                Ok(snap) => {
                    return Ok(NativePage {
                        session: Arc::clone(&self.session),
                        tab_id: tid,
                        snap,
                    });
                }
                Err(HostError::TabNotFound(_)) => {}
                Err(err) => return Err(host_err_to_napi(err)),
            }
        }
        let snap = handle
            .navigate_with_options(&url, max_iter, timeout, wait)
            .await
            .map_err(host_err_to_napi)?;
        let tab_id = handle
            .info()
            .active_tab_id
            .unwrap_or_else(|| "tab-1".to_string());
        Ok(NativePage {
            session: Arc::clone(&self.session),
            tab_id,
            snap,
        })
    }

    /// Alias of [`Self::navigate`].
    #[napi]
    pub async fn goto(&self, url: String, options: Option<NavigateOptions>) -> Result<NativePage> {
        self.navigate(url, options).await
    }

    /// Return a `NativePage` snapshot bound to the currently active tab.
    #[napi]
    pub async fn page(&self) -> Result<NativePage> {
        self.session.ensure_open()?;
        let tab_id = self
            .session
            .handle
            .info()
            .active_tab_id
            .ok_or_else(|| host_err_to_napi(HostError::NoPage))?;
        let snap = self
            .session
            .handle
            .tab_snapshot(&tab_id)
            .await
            .map_err(host_err_to_napi)?;
        Ok(NativePage {
            session: Arc::clone(&self.session),
            tab_id,
            snap,
        })
    }

    /// Return the live serialized HTML content of the active tab.
    #[napi]
    pub async fn content(&self) -> Result<String> {
        self.session.ensure_open()?;
        self.session
            .handle
            .content()
            .await
            .map_err(host_err_to_napi)
    }

    /// Evaluate JavaScript in the active tab.
    #[napi]
    pub async fn evaluate(&self, js: String, options: Option<EvaluateOptions>) -> Result<String> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let timeout = parse_timeout_ms(opts.timeout_ms, "evaluate")?;
        self.session
            .handle
            .evaluate_with_options(&js, opts.await_promise.unwrap_or(false), timeout)
            .await
            .map_err(host_err_to_napi)
    }

    /// Return `document.querySelector(selector)?.textContent` on the active tab.
    #[napi]
    pub async fn query_text(&self, selector: String) -> Result<Option<String>> {
        self.session.ensure_open()?;
        if selector.trim().is_empty() {
            return Err(invalid_arg("selector cannot be empty"));
        }
        self.session
            .handle
            .query_text(&selector)
            .await
            .map_err(host_err_to_napi)
    }

    /// Return `document.querySelector(selector)?.outerHTML` on the active tab.
    #[napi]
    pub async fn query_html(&self, selector: String) -> Result<Option<String>> {
        self.session.ensure_open()?;
        let js = build_query_html_js(&selector)?;
        let raw = self
            .session
            .handle
            .evaluate_with_options(&js, false, None)
            .await
            .map_err(host_err_to_napi)?;
        serde_json::from_str::<Option<String>>(&raw).map_err(display_to_napi)
    }

    /// Click an element matching `selector` on the active tab.
    #[napi]
    pub async fn click(&self, selector: String, options: Option<ClickOpts>) -> Result<Value> {
        self.session.ensure_open()?;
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
        let res = self
            .session
            .handle
            .click(host_opts)
            .await
            .map_err(host_err_to_napi)?;
        to_json_value(&res)
    }

    /// Type text into an element matching `selector` on the active tab.
    #[napi]
    pub async fn type_text(
        &self,
        selector: String,
        text: String,
        options: Option<TypeOpts>,
    ) -> Result<Value> {
        self.session.ensure_open()?;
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
        let res = self
            .session
            .handle
            .type_text(host_opts)
            .await
            .map_err(host_err_to_napi)?;
        to_json_value(&res)
    }

    /// Scroll the window or a target element on the active tab.
    #[napi]
    pub async fn scroll(&self, options: Option<ScrollOpts>) -> Result<Value> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let host_opts = ScrollOptions {
            selector: opts.selector,
            delta_x: opts.delta_x.unwrap_or(0.0),
            delta_y: opts.delta_y.unwrap_or(0.0),
            to_top: opts.to_top.unwrap_or(false),
            to_bottom: opts.to_bottom.unwrap_or(false),
            humanize: opts.humanize.unwrap_or(true),
        };
        let res = self
            .session
            .handle
            .scroll(host_opts)
            .await
            .map_err(host_err_to_napi)?;
        to_json_value(&res)
    }

    /// Wait for a selector, JS predicate, and/or network idle window on the active tab.
    #[napi]
    pub async fn wait_for(&self, options: Option<WaitForOpts>) -> Result<Value> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let _ = parse_timeout_ms(opts.timeout_ms, "waitFor")?;
        let host_opts = WaitForOptions {
            selector: opts.selector,
            function: opts.function,
            network_idle_ms: opts.network_idle_ms.map(u64::from),
            network_idle_max_inflight: opts.network_idle_max_inflight.map(|v| v as usize),
            timeout_ms: opts.timeout_ms.map(u64::from),
        };
        let res = self
            .session
            .handle
            .wait_for(host_opts)
            .await
            .map_err(host_err_to_napi)?;
        to_json_value(&res)
    }

    /// Hover an element matching `selector` on the active tab.
    #[napi]
    pub async fn hover(&self, selector: String, options: Option<HoverOpts>) -> Result<Value> {
        self.session.ensure_open()?;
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
        let res = self
            .session
            .handle
            .hover(host_opts)
            .await
            .map_err(host_err_to_napi)?;
        to_json_value(&res)
    }

    /// Dispatch a trusted keyboard key or shortcut chord on the active tab.
    #[napi]
    pub async fn press(&self, key: String, options: Option<PressOpts>) -> Result<Value> {
        self.session.ensure_open()?;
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
        let res = self
            .session
            .handle
            .press(host_opts)
            .await
            .map_err(host_err_to_napi)?;
        to_json_value(&res)
    }

    /// Select one or more enabled `<option>` elements inside a `<select>` on the active tab.
    #[napi]
    pub async fn select_option(
        &self,
        selector: String,
        options: SelectOptionOpts,
    ) -> Result<Value> {
        self.session.ensure_open()?;
        let host_opts = build_select_option_options(&selector, options)?;
        let res = self
            .session
            .handle
            .select_option(host_opts)
            .await
            .map_err(host_err_to_napi)?;
        to_json_value(&res)
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `selector` on the active tab.
    #[napi]
    pub async fn set_input_files(
        &self,
        selector: String,
        files: Value,
        options: Option<SetInputFilesOpts>,
    ) -> Result<Value> {
        files::exec_active_set_input_files(Arc::clone(&self.session), selector, files, options)
            .await
    }

    /// Enumerate all active same-origin, nested, `srcdoc`, and cross-origin
    /// `<iframe>` elements on the active tab.
    #[napi]
    pub async fn frames(&self) -> Result<Value> {
        exec_list_frames(Arc::clone(&self.session), None).await
    }

    /// Construct a `NativeFrame` locator targeting a specific `<iframe>` on the active tab.
    #[napi]
    pub fn frame(&self, target: Value) -> Result<NativeFrame> {
        self.session.ensure_open()?;
        let parsed = parse_frame_target(target)?;
        Ok(NativeFrame {
            session: Arc::clone(&self.session),
            tab_id: None,
            target: parsed,
        })
    }

    // -----------------------------------------------------------------------
    // Multi-tab lifecycle
    // -----------------------------------------------------------------------

    /// Open a new tab sharing cookies, storage, and subresource cache with this browser.
    #[napi]
    pub async fn new_tab(&self, options: Option<NewTabOptions>) -> Result<NativeTab> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let max_iter = parse_max_iterations(opts.max_iterations)?;
        let timeout = parse_timeout_ms(opts.timeout_ms, "navigation")?;
        let wait = build_spa_wait(
            opts.wait_for_selector,
            opts.wait_for_function,
            opts.wait_for_network_idle_ms,
            opts.network_idle_max_inflight,
        );
        let req = CreateTabRequest {
            url: opts.url,
            name: opts.name,
            activate: opts.activate.unwrap_or(true),
            max_iterations: Some(max_iter),
            timeout,
            wait,
        };
        let info = self
            .session
            .handle
            .create_tab(req)
            .await
            .map_err(host_err_to_napi)?;
        Ok(NativeTab {
            session: Arc::clone(&self.session),
            tab_id: info.tab_id,
        })
    }

    /// List all currently open tabs in creation order.
    #[napi]
    pub fn tabs(&self) -> Result<Value> {
        self.session.ensure_open()?;
        let tabs = self.session.handle.list_tabs();
        to_json_value(&tabs)
    }

    /// Look up an open `NativeTab` handle by `tabId`.
    #[napi]
    pub fn tab(&self, tab_id: String) -> Result<NativeTab> {
        self.session.ensure_open()?;
        let _ = self
            .session
            .handle
            .tab_info(&tab_id)
            .map_err(host_err_to_napi)?;
        Ok(NativeTab {
            session: Arc::clone(&self.session),
            tab_id,
        })
    }

    /// Return a `NativeTab` handle for the currently active tab.
    #[napi]
    pub fn active_tab(&self) -> Result<NativeTab> {
        self.session.ensure_open()?;
        let tab_id = self.session.handle.info().active_tab_id.ok_or_else(|| {
            coded_err(
                Status::GenericFailure,
                CODE_TAB_NOT_FOUND,
                "no active tab open",
            )
        })?;
        Ok(NativeTab {
            session: Arc::clone(&self.session),
            tab_id,
        })
    }

    /// Switch the active tab to `tabId` and return its `TabInfo`.
    #[napi]
    pub fn switch_tab(&self, tab_id: String) -> Result<Value> {
        self.session.ensure_open()?;
        let info = self
            .session
            .handle
            .activate_tab(&tab_id)
            .map_err(host_err_to_napi)?;
        to_json_value(&info)
    }

    /// Close `tabId` and join its V8 worker thread.
    #[napi]
    pub async fn close_tab(&self, tab_id: String) -> Result<()> {
        self.session.ensure_open()?;
        self.session
            .handle
            .close_tab(&tab_id)
            .await
            .map_err(host_err_to_napi)
    }

    // -----------------------------------------------------------------------
    // Cookies & state persistence
    // -----------------------------------------------------------------------

    /// Return non-expired cookies from the shared jar (optionally filtered by `url`).
    #[napi]
    pub async fn cookies(&self, url: Option<String>) -> Result<Value> {
        network::list_cookies(Arc::clone(&self.session), url).await
    }

    /// Set a cookie in the shared jar and mirror non-HttpOnly cookies into open tabs.
    #[napi]
    pub async fn set_cookie(&self, cookie: CookieInput) -> Result<()> {
        network::set_cookie(Arc::clone(&self.session), cookie).await
    }

    /// Delete matching cookies (or all cookies when `filter` is omitted) and return count deleted.
    #[napi]
    pub async fn delete_cookies(&self, filter: Option<DeleteCookiesFilter>) -> Result<u32> {
        network::delete_cookies(Arc::clone(&self.session), filter).await
    }

    /// Export unified live cookies, `localStorage`, and `IndexedDB` as a JSON string.
    #[napi]
    pub async fn export_state(&self) -> Result<String> {
        self.session.ensure_open()?;
        let state = self
            .session
            .handle
            .export_state()
            .await
            .map_err(host_err_to_napi)?;
        serde_json::to_string(&state).map_err(display_to_napi)
    }

    /// Import cookies, `localStorage`, and `IndexedDB` from a JSON string.
    #[napi]
    pub async fn import_state(&self, state_json: String) -> Result<()> {
        self.session.ensure_open()?;
        let state: PersistedState = serde_json::from_str(&state_json)
            .map_err(|e| invalid_arg(format!("invalid stateJson: {e}")))?;
        self.session
            .handle
            .import_state(state)
            .await
            .map_err(host_err_to_napi)
    }

    /// Persist live state to the bound profile store (`profileId` + `dataDir`).
    #[napi]
    pub async fn save_state(&self) -> Result<()> {
        self.session.ensure_open()?;
        self.session
            .manager
            .save_state(&self.session.instance_id)
            .await
            .map_err(host_err_to_napi)?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Wave A network interception, direct APIRequestContext & C1 cache
    // -----------------------------------------------------------------------

    /// Atomically validate and replace this browser's network capture and policy rules.
    #[napi]
    pub fn set_network_rules(&self, rules: Value) -> Result<()> {
        network::set_network_rules(&self.session, rules)
    }

    /// Clear all network capture and policy rules back to empty defaults.
    #[napi]
    pub fn clear_network_rules(&self) -> Result<()> {
        network::clear_network_rules(&self.session)
    }

    /// Snapshot the currently installed network capture and policy rules.
    #[napi]
    pub fn network_rules(&self) -> Result<Value> {
        network::network_rules(&self.session)
    }

    /// Query (and optionally drain) captured HTTP responses from the bounded ring.
    #[napi]
    pub fn captured_responses(&self, options: Option<CapturedQueryOptions>) -> Result<Value> {
        network::captured_responses(&self.session, options)
    }

    /// Clear all retained captured HTTP exchanges from the capture ring.
    #[napi]
    pub fn clear_captured_responses(&self) -> Result<()> {
        network::clear_captured_responses(&self.session)
    }

    /// Await the next captured HTTP response matching `options`.
    #[napi]
    pub async fn wait_for_response(&self, options: Option<WaitForResponseOpts>) -> Result<Value> {
        network::wait_for_response(Arc::clone(&self.session), options).await
    }

    /// Query (and optionally drain) captured WebSocket frames from the bounded ring.
    #[napi]
    pub fn captured_ws_frames(&self, options: Option<WsCapturedQueryOptions>) -> Result<Value> {
        network::captured_ws_frames(&self.session, options)
    }

    /// Clear all retained captured WebSocket frames from the capture ring.
    #[napi]
    pub fn clear_captured_ws_frames(&self) -> Result<()> {
        network::clear_captured_ws_frames(&self.session)
    }

    /// Await the next captured WebSocket frame matching `options`.
    #[napi]
    pub async fn wait_for_ws_frame(&self, options: Option<WaitForWsFrameOpts>) -> Result<Value> {
        network::wait_for_ws_frame(Arc::clone(&self.session), options).await
    }

    /// Query (and optionally drain) captured downloads from the bounded FIFO ring.
    #[napi]
    pub fn downloads(&self, options: Option<DownloadQueryOpts>) -> Result<Value> {
        files::exec_downloads(&self.session, options)
    }

    /// Clear all retained downloads and return the number of cleared entries.
    #[napi]
    pub fn clear_downloads(&self) -> Result<u32> {
        files::exec_clear_downloads(&self.session)
    }

    /// Await the next captured download matching `options`.
    #[napi]
    pub async fn wait_for_download(&self, options: Option<WaitForDownloadOpts>) -> Result<Value> {
        files::exec_wait_for_download(Arc::clone(&self.session), options).await
    }

    /// Execute a direct V8-free HTTP(S) request reusing this browser's TLS/H2
    /// fingerprint, proxy, shared CookieJar, meter, and interceptor.
    #[napi]
    pub async fn request(&self, url: String, options: Option<ApiRequestOpts>) -> Result<Value> {
        network::api_request(Arc::clone(&self.session), url, options).await
    }

    /// Snapshot cumulative network bandwidth and request counters.
    #[napi]
    pub fn bandwidth_stats(&self) -> Result<Value> {
        network::bandwidth_stats(&self.session)
    }

    /// Reset cumulative network bandwidth and request counters to zero.
    #[napi]
    pub fn reset_bandwidth_stats(&self) -> Result<()> {
        network::reset_bandwidth_stats(&self.session)
    }

    /// Snapshot per-instance static subresource cache metrics, or `null` if disabled.
    #[napi]
    pub fn cache_stats(&self) -> Result<Option<Value>> {
        network::cache_stats(&self.session)
    }

    /// Purge all cached static subresources for this browser instance.
    #[napi]
    pub fn clear_cache(&self) -> Result<()> {
        network::clear_cache(&self.session)
    }

    // -----------------------------------------------------------------------
    // Lifecycle
    // -----------------------------------------------------------------------

    /// Shut down and join all tab worker threads (idempotent).
    #[napi]
    pub async fn close(&self, save_state: Option<bool>) -> Result<()> {
        self.session.close(save_state.unwrap_or(false)).await
    }
}
