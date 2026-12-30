//! Multi-tab `Send + Sync` command handle (`InstanceHandle`) coordinating one
//! isolated [`SharedBrowserContext`], shared [`HttpClient`], and concurrent
//! per-tab V8 OS threads ([`TabHandle`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::Utc;
use tokio::sync::mpsc;

use crate::host::manager::coordinator::InstanceCoordinator;
use crate::host::manager::tab_handle::{
    ShutdownChannel, TabHandle, TabMetaSnapshot, validate_spa_wait_options,
};
use crate::host::manager::tab_worker::tab_thread_loop;
use crate::host::manager::types::{CreateTabRequest, InstanceInfo, TabInfo, V8_THREAD_STACK_SIZE};
use crate::host::{HostError, PageSnapshot};
use crate::net::HttpClient;
use crate::net::geo_probe::GeoInfo;
#[cfg(feature = "debug")]
use crate::page_diagnostics::DiagnosticsSnapshot;
use crate::page_spa::SpaWaitOptions;
use crate::profile_store::PersistedState;
use crate::stealth::StealthProfile;
use crate::tab_context::{SharedBrowserContext, TabContextBinding, TabId, TabInbox};

pub(super) struct InstanceBaseInfo {
    pub(super) proxy: Option<String>,
    pub(super) geo: Option<GeoInfo>,
    pub(super) timezone: String,
    pub(super) language: String,
    pub(super) languages: Vec<String>,
    pub(super) user_agent: String,
    pub(super) created_at: String,
}

pub(super) struct InstanceTabState {
    pub(super) tabs: HashMap<TabId, Arc<TabHandle>>,
    pub(super) active_tab_id: Option<TabId>,
}

pub(super) struct InstanceInner {
    instance_id: String,
    profile_id: Option<String>,
    base_info: InstanceBaseInfo,
    profile: StealthProfile,
    pub(super) client: HttpClient,
    pub(super) context: Arc<SharedBrowserContext>,
    pub(super) tokio_handle: tokio::runtime::Handle,
    pub(super) shutting_down: AtomicBool,
    pub(super) shutdown_notify: tokio::sync::Notify,
    ensure_tab_lock: tokio::sync::Mutex<()>,
    pub(super) state: RwLock<InstanceTabState>,
}

/// RAII rollback guard cleaning up a newly created tab asynchronously if
/// [`InstanceHandle::create_tab`]'s initial navigation future is cancelled
/// or dropped mid-`.await`.
struct CreateTabCancelGuard {
    inner: Arc<InstanceInner>,
    tab_id: Option<TabId>,
}

impl CreateTabCancelGuard {
    fn new(inner: Arc<InstanceInner>, tab_id: TabId) -> Self {
        Self {
            inner,
            tab_id: Some(tab_id),
        }
    }

    fn disarm(&mut self) {
        self.tab_id = None;
    }
}

impl Drop for CreateTabCancelGuard {
    fn drop(&mut self) {
        let Some(tab_id) = self.tab_id.take() else {
            return;
        };
        let removed = {
            let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            let removed = state.tabs.remove(&tab_id);
            if state.active_tab_id.as_deref() == Some(tab_id.as_str()) {
                state.active_tab_id = InstanceInner::pick_next_active_tab(&state.tabs);
            }
            removed
        };
        self.inner.context.mark_tab_closed(&tab_id);
        if let Some(tab) = removed {
            tab.signal_shutdown();
            self.inner.tokio_handle.spawn(async move {
                tab.shutdown_and_join().await;
            });
        }
    }
}

impl InstanceInner {
    pub(super) fn spawn_tab_from_inbox(
        &self,
        inbox: Arc<TabInbox>,
        initial_name: Option<String>,
    ) -> Result<Arc<TabHandle>, HostError> {
        let tab_id = inbox.tab_id().to_string();
        let opener_tab_id = inbox.opener_tab_id();
        let binding = TabContextBinding::new(
            tab_id.clone(),
            opener_tab_id.clone(),
            Arc::clone(&self.context),
        );
        let meta = Arc::new(RwLock::new(TabMetaSnapshot {
            name: initial_name.filter(|s| !s.is_empty()),
            ..Default::default()
        }));
        let (tx, rx) = mpsc::unbounded_channel();
        let shutdown = ShutdownChannel::new();

        let inst_short = &self.instance_id[..self.instance_id.len().min(10)];
        let tab_short = &tab_id[..tab_id.len().min(10)];
        let thread_name = format!("ch-{inst_short}-{tab_short}");

        let profile = self.profile.clone();
        let client = self.client.clone().with_tab_id(tab_id.clone());
        let thread_inbox = Arc::clone(&inbox);
        let thread_meta = Arc::clone(&meta);
        let thread_shutdown = Arc::clone(&shutdown);

        let thread = std::thread::Builder::new()
            .name(thread_name)
            .stack_size(V8_THREAD_STACK_SIZE)
            .spawn(move || {
                tab_thread_loop(
                    profile,
                    client,
                    binding,
                    thread_inbox,
                    thread_meta,
                    thread_shutdown,
                    rx,
                );
            })
            .map_err(|e| HostError::Engine(format!("failed to spawn tab thread: {e}")))?;

        Ok(Arc::new(TabHandle {
            tab_id,
            opener_tab_id,
            created_at: Utc::now().to_rfc3339(),
            meta,
            inbox,
            tx,
            shutdown,
            thread: Mutex::new(Some(thread)),
        }))
    }

    pub(super) fn pick_next_active_tab(tabs: &HashMap<TabId, Arc<TabHandle>>) -> Option<TabId> {
        let mut entries: Vec<(&str, &TabId)> =
            tabs.iter().map(|(id, h)| (h.created_at(), id)).collect();
        entries.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
        entries.first().map(|(_, id)| (*id).clone())
    }
}

/// `Send + Sync` handle to a single isolated multi-tab browser instance.
pub struct InstanceHandle {
    pub(super) inner: Arc<InstanceInner>,
}

impl std::fmt::Debug for InstanceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceHandle")
            .field("instance_id", &self.inner.instance_id)
            .field("profile_id", &self.inner.profile_id)
            .field("tab_count", &self.tab_count())
            .finish()
    }
}

impl InstanceHandle {
    /// Construct a new multi-tab instance with an initial `"tab-1"` active tab
    /// and wire its non-blocking [`TabHostCallbacks`] coordinator.
    pub(super) fn spawn_with_initial_tab(
        instance_id: String,
        profile_id: Option<String>,
        base_info: InstanceBaseInfo,
        profile: StealthProfile,
        client: HttpClient,
        context: Arc<SharedBrowserContext>,
        tokio_handle: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, HostError> {
        let client = client.with_download_interceptor(Arc::clone(context.download_interceptor()));
        let inner = Arc::new(InstanceInner {
            instance_id,
            profile_id,
            base_info,
            profile,
            client,
            context: Arc::clone(&context),
            tokio_handle,
            shutting_down: AtomicBool::new(false),
            shutdown_notify: tokio::sync::Notify::new(),
            ensure_tab_lock: tokio::sync::Mutex::new(()),
            state: RwLock::new(InstanceTabState {
                tabs: HashMap::new(),
                active_tab_id: None,
            }),
        });

        let coordinator = InstanceCoordinator::new(Arc::downgrade(&inner));
        context.set_host_callbacks(coordinator);

        let initial_id = context.allocate_tab_id();
        let inbox = context
            .register_tab(initial_id.clone(), None, "", "")
            .map_err(HostError::TooManyTabs)?;
        let initial_tab = match inner.spawn_tab_from_inbox(inbox, None) {
            Ok(tab) => tab,
            Err(err) => {
                context.clear_host_callbacks();
                context.mark_tab_closed(&initial_id);
                return Err(err);
            }
        };
        {
            let mut state = inner.state.write().unwrap_or_else(|e| e.into_inner());
            state.tabs.insert(initial_id.clone(), initial_tab);
            state.active_tab_id = Some(initial_id);
        }

        Ok(Arc::new(Self { inner }))
    }

    /// Return this instance's unique identifier.
    pub fn id(&self) -> &str {
        &self.inner.instance_id
    }

    /// Return the bound profile ID, if any.
    pub fn profile_id(&self) -> Option<&str> {
        self.inner.profile_id.as_deref()
    }

    /// Borrow the underlying [`SharedBrowserContext`] shared by all tabs in
    /// this instance.
    pub fn context(&self) -> &Arc<SharedBrowserContext> {
        &self.inner.context
    }

    fn tab_count(&self) -> usize {
        self.inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tabs
            .len()
    }

    /// Return a current snapshot of this instance's metadata, active tab, and
    /// active tab's last navigation.
    pub fn info(&self) -> InstanceInfo {
        let (active_tab_id, active_tab, tab_count) = {
            let state = self.inner.state.read().unwrap_or_else(|e| e.into_inner());
            let active = state
                .active_tab_id
                .as_deref()
                .and_then(|id| state.tabs.get(id))
                .cloned();
            (state.active_tab_id.clone(), active, state.tabs.len())
        };
        let active_info = active_tab.map(|t| t.info(true));
        let (current_url, verdict) = match active_info {
            Some(ti) => (ti.url, ti.verdict),
            None => (None, None),
        };
        InstanceInfo {
            instance_id: self.inner.instance_id.clone(),
            profile_id: self.inner.profile_id.clone(),
            proxy: self.inner.base_info.proxy.clone(),
            geo: self.inner.base_info.geo.clone(),
            timezone: self.inner.base_info.timezone.clone(),
            language: self.inner.base_info.language.clone(),
            languages: self.inner.base_info.languages.clone(),
            user_agent: self.inner.base_info.user_agent.clone(),
            current_url,
            verdict,
            active_tab_id,
            tab_count,
            bandwidth: Some(self.inner.context.bandwidth_meter().snapshot()),
            created_at: self.inner.base_info.created_at.clone(),
        }
    }

    pub(super) fn active_tab(&self) -> Option<Arc<TabHandle>> {
        let state = self.inner.state.read().unwrap_or_else(|e| e.into_inner());
        state
            .active_tab_id
            .as_deref()
            .and_then(|id| state.tabs.get(id))
            .cloned()
    }

    pub(super) fn require_tab(&self, tab_id: &str) -> Result<Arc<TabHandle>, HostError> {
        self.inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tabs
            .get(tab_id)
            .cloned()
            .ok_or_else(|| HostError::TabNotFound(tab_id.to_string()))
    }

    async fn ensure_active_tab(&self) -> Result<Arc<TabHandle>, HostError> {
        if let Some(tab) = self.active_tab() {
            return Ok(tab);
        }
        let _ensure_guard = self.inner.ensure_tab_lock.lock().await;
        if let Some(tab) = self.active_tab() {
            return Ok(tab);
        }
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Disconnected);
        }
        let tab_id = self.inner.context.allocate_tab_id();
        let inbox = self
            .inner
            .context
            .register_tab(tab_id.clone(), None, "", "")
            .map_err(HostError::TooManyTabs)?;
        let tab = match self.inner.spawn_tab_from_inbox(inbox, None) {
            Ok(t) => t,
            Err(err) => {
                self.inner.context.mark_tab_closed(&tab_id);
                return Err(err);
            }
        };

        let winner = {
            let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            if self.inner.shutting_down.load(Ordering::SeqCst) {
                Err(HostError::Disconnected)
            } else if let Some(existing) = state
                .active_tab_id
                .as_deref()
                .and_then(|id| state.tabs.get(id))
                .cloned()
            {
                Ok(Some(existing))
            } else {
                state.tabs.insert(tab_id.clone(), Arc::clone(&tab));
                state.active_tab_id = Some(tab_id.clone());
                Ok(None)
            }
        };

        match winner {
            Ok(None) => Ok(tab),
            Ok(Some(existing)) => {
                self.inner.context.mark_tab_closed(&tab_id);
                tab.shutdown_and_join().await;
                Ok(existing)
            }
            Err(err) => {
                self.inner.context.mark_tab_closed(&tab_id);
                tab.shutdown_and_join().await;
                Err(err)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Multi-tab lifecycle & per-tab operations
    // -----------------------------------------------------------------------

    /// Open a new tab inside this instance (respecting `max_tabs`).
    pub async fn create_tab(&self, req: CreateTabRequest) -> Result<TabInfo, HostError> {
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Disconnected);
        }
        if req.timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "navigation timeout must be greater than zero".into(),
            ));
        }
        if req.max_iterations == Some(0) {
            return Err(HostError::InvalidConfig(
                "max_iterations must be at least 1".into(),
            ));
        }
        if let Some(ref opts) = req.wait {
            validate_spa_wait_options(opts)?;
        }

        let name_str = req.name.as_deref().unwrap_or("").trim().to_string();
        let initial_url = req.url.as_deref().unwrap_or("").trim().to_string();
        let tab_id = self.inner.context.allocate_tab_id();
        let inbox = self
            .inner
            .context
            .register_tab(tab_id.clone(), None, &initial_url, &name_str)
            .map_err(HostError::TooManyTabs)?;
        let tab = match self
            .inner
            .spawn_tab_from_inbox(inbox, (!name_str.is_empty()).then_some(name_str))
        {
            Ok(t) => t,
            Err(err) => {
                self.inner.context.mark_tab_closed(&tab_id);
                return Err(err);
            }
        };

        let inserted = {
            let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            if self.inner.shutting_down.load(Ordering::SeqCst) {
                false
            } else {
                state.tabs.insert(tab_id.clone(), Arc::clone(&tab));
                if req.activate || state.active_tab_id.is_none() {
                    state.active_tab_id = Some(tab_id.clone());
                }
                true
            }
        };
        if !inserted {
            self.inner.context.mark_tab_closed(&tab_id);
            tab.shutdown_and_join().await;
            return Err(HostError::Disconnected);
        }

        if !initial_url.is_empty() {
            let mut cancel_guard =
                CreateTabCancelGuard::new(Arc::clone(&self.inner), tab_id.clone());
            let nav_res = if initial_url.eq_ignore_ascii_case("about:blank") {
                tab.load_blank("about:blank").await
            } else {
                tab.navigate_with_options(
                    &initial_url,
                    req.max_iterations.unwrap_or(3),
                    req.timeout,
                    req.wait,
                )
                .await
            };
            cancel_guard.disarm();
            if let Err(err) = nav_res {
                let _ = self.close_tab(&tab_id).await;
                return Err(err);
            }
        }

        self.tab_info(&tab_id)
    }

    /// List all currently open tabs in deterministic creation order.
    pub fn list_tabs(&self) -> Vec<TabInfo> {
        let (active_id, handles): (Option<TabId>, Vec<Arc<TabHandle>>) = {
            let state = self.inner.state.read().unwrap_or_else(|e| e.into_inner());
            (
                state.active_tab_id.clone(),
                state.tabs.values().cloned().collect(),
            )
        };
        let mut infos: Vec<TabInfo> = handles
            .into_iter()
            .map(|h| h.info(active_id.as_deref() == Some(h.id())))
            .collect();
        infos.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.tab_id.cmp(&b.tab_id))
        });
        infos
    }

    /// Look up an open [`TabHandle`] by ID.
    pub fn get_tab(&self, tab_id: &str) -> Option<Arc<TabHandle>> {
        self.inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tabs
            .get(tab_id)
            .cloned()
    }

    /// Return current [`TabInfo`] for `tab_id`.
    pub fn tab_info(&self, tab_id: &str) -> Result<TabInfo, HostError> {
        let state = self.inner.state.read().unwrap_or_else(|e| e.into_inner());
        let tab = state
            .tabs
            .get(tab_id)
            .ok_or_else(|| HostError::TabNotFound(tab_id.to_string()))?;
        Ok(tab.info(state.active_tab_id.as_deref() == Some(tab_id)))
    }

    /// Switch the instance's active tab to `tab_id`.
    pub fn activate_tab(&self, tab_id: &str) -> Result<TabInfo, HostError> {
        let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
        let tab = state
            .tabs
            .get(tab_id)
            .cloned()
            .ok_or_else(|| HostError::TabNotFound(tab_id.to_string()))?;
        state.active_tab_id = Some(tab_id.to_string());
        Ok(tab.info(true))
    }

    /// Close `tab_id`, notify sibling tabs, update `active_tab_id` if needed,
    /// and join the tab's dedicated V8 OS thread cleanly.
    pub async fn close_tab(&self, tab_id: &str) -> Result<(), HostError> {
        let tab = {
            let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            let tab = state
                .tabs
                .remove(tab_id)
                .ok_or_else(|| HostError::TabNotFound(tab_id.to_string()))?;
            if state.active_tab_id.as_deref() == Some(tab_id) {
                state.active_tab_id = InstanceInner::pick_next_active_tab(&state.tabs);
            }
            tab
        };
        self.inner.context.mark_tab_closed(tab_id);
        tab.shutdown_and_join().await;
        Ok(())
    }

    /// Navigate `tab_id` to `url`.
    pub async fn tab_navigate(
        &self,
        tab_id: &str,
        url: &str,
        max_iter: u8,
    ) -> Result<PageSnapshot, HostError> {
        self.tab_navigate_with_options(tab_id, url, max_iter, None, None)
            .await
    }

    /// Navigate `tab_id` to `url` with an optional wall-clock `timeout`.
    pub async fn tab_navigate_with_timeout(
        &self,
        tab_id: &str,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
    ) -> Result<PageSnapshot, HostError> {
        self.tab_navigate_with_options(tab_id, url, max_iter, timeout, None)
            .await
    }

    /// Navigate `tab_id` to `url` with optional `timeout` and [`SpaWaitOptions`].
    pub async fn tab_navigate_with_options(
        &self,
        tab_id: &str,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
        wait: Option<SpaWaitOptions>,
    ) -> Result<PageSnapshot, HostError> {
        self.require_tab(tab_id)?
            .navigate_with_options(url, max_iter, timeout, wait)
            .await
    }

    /// Evaluate JavaScript in `tab_id`.
    pub async fn tab_evaluate(&self, tab_id: &str, js: &str) -> Result<String, HostError> {
        self.require_tab(tab_id)?.evaluate(js).await
    }

    /// Evaluate JavaScript in `tab_id` with optional Promise awaiting and
    /// optional wall-clock `timeout`.
    pub async fn tab_evaluate_with_options(
        &self,
        tab_id: &str,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        self.require_tab(tab_id)?
            .evaluate_with_options(js, await_promise, timeout)
            .await
    }

    /// Return the serialized HTML content of `tab_id`.
    pub async fn tab_content(&self, tab_id: &str) -> Result<String, HostError> {
        self.require_tab(tab_id)?.content().await
    }

    /// Query `selector` text content in `tab_id`.
    pub async fn tab_query_text(
        &self,
        tab_id: &str,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        self.require_tab(tab_id)?.query_text(selector).await
    }

    /// Capture a [`PageSnapshot`] of `tab_id`'s currently loaded page.
    pub async fn tab_snapshot(&self, tab_id: &str) -> Result<PageSnapshot, HostError> {
        self.require_tab(tab_id)?.snapshot().await
    }

    /// Capture a live debug [`DiagnosticsSnapshot`] from `tab_id`.
    #[cfg(feature = "debug")]
    pub async fn tab_diagnostics(
        &self,
        tab_id: &str,
        max_layout_boxes: usize,
    ) -> Result<DiagnosticsSnapshot, HostError> {
        self.require_tab(tab_id)?
            .diagnostics(max_layout_boxes)
            .await
    }

    // -----------------------------------------------------------------------
    // Backward-compatible active-tab API
    // -----------------------------------------------------------------------

    /// Navigate this instance's active tab to `url` with no explicit timeout.
    pub async fn navigate(&self, url: &str, max_iter: u8) -> Result<PageSnapshot, HostError> {
        self.navigate_with_timeout(url, max_iter, None).await
    }

    /// Navigate this instance's active tab to `url` with an optional timeout.
    pub async fn navigate_with_timeout(
        &self,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
    ) -> Result<PageSnapshot, HostError> {
        self.navigate_with_options(url, max_iter, timeout, None)
            .await
    }

    /// Navigate this instance's active tab to `url` with optional `timeout`
    /// and [`SpaWaitOptions`]. Automatically creates a fresh active tab if all
    /// prior tabs were closed.
    pub async fn navigate_with_options(
        &self,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
        wait: Option<SpaWaitOptions>,
    ) -> Result<PageSnapshot, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "navigation timeout must be greater than zero".into(),
            ));
        }
        if let Some(ref opts) = wait {
            validate_spa_wait_options(opts)?;
        }
        let tab = self.ensure_active_tab().await?;
        tab.navigate_with_options(url, max_iter, timeout, wait)
            .await
    }

    /// Evaluate JavaScript against the instance's active tab.
    pub async fn evaluate(&self, js: &str) -> Result<String, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.evaluate(js).await
    }

    /// Evaluate JavaScript against the instance's active tab with optional
    /// Promise awaiting and optional wall-clock `timeout`.
    pub async fn evaluate_with_options(
        &self,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than zero".into(),
            ));
        }
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.evaluate_with_options(js, await_promise, timeout).await
    }

    /// Return the serialized HTML content of the instance's active tab.
    pub async fn content(&self) -> Result<String, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.content().await
    }

    /// Query `document.querySelector(selector)?.textContent` on the active tab.
    pub async fn query_text(&self, selector: &str) -> Result<Option<String>, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.query_text(selector).await
    }

    /// Capture a [`PageSnapshot`] of the instance's active tab.
    pub async fn snapshot(&self) -> Result<PageSnapshot, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.snapshot().await
    }

    /// Export unified live cookies, all-origin `localStorage`, and all-origin
    /// `IndexedDB` across all tabs in this instance.
    pub async fn export_state(&self) -> Result<PersistedState, HostError> {
        Ok(self
            .inner
            .context
            .export_persisted_state(&self.inner.client)
            .await)
    }

    /// Import cookies, `localStorage`, and `IndexedDB` into this instance's
    /// shared context (immediately visible across all open tabs) and sync
    /// JS-visible cookies into open pages.
    pub async fn import_state(&self, state: PersistedState) -> Result<(), HostError> {
        self.inner
            .context
            .import_persisted_state(&self.inner.client, &state)
            .await
            .map_err(HostError::Engine)?;
        self.sync_js_cookies_all_tabs().await;
        Ok(())
    }

    /// Capture a live debug [`DiagnosticsSnapshot`] from the instance's active tab.
    #[cfg(feature = "debug")]
    pub async fn diagnostics(
        &self,
        max_layout_boxes: usize,
    ) -> Result<DiagnosticsSnapshot, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.diagnostics(max_layout_boxes).await
    }

    /// Signal every open tab's V8 thread to abort in-flight work, join all tab
    /// threads asynchronously, and optionally capture the final unified
    /// [`PersistedState`] after all tabs have exited cleanly.
    pub(super) async fn shutdown_and_join(
        &self,
        export_state: bool,
    ) -> Result<Option<PersistedState>, HostError> {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        self.inner.shutdown_notify.notify_waiters();
        self.inner.context.clear_host_callbacks();

        let tabs: Vec<Arc<TabHandle>> = {
            let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            state.active_tab_id = None;
            state.tabs.drain().map(|(_, tab)| tab).collect()
        };

        for tab in &tabs {
            self.inner.context.mark_tab_closed(tab.id());
            tab.signal_shutdown();
        }
        for tab in tabs {
            tab.shutdown_and_join().await;
        }
        self.clear_subresource_cache();

        if export_state {
            let state = self
                .inner
                .context
                .export_persisted_state(&self.inner.client)
                .await;
            Ok(Some(state))
        } else {
            Ok(None)
        }
    }
}

impl Drop for InstanceHandle {
    fn drop(&mut self) {
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        self.inner.shutdown_notify.notify_waiters();
        self.inner.context.clear_host_callbacks();
        let tabs: Vec<Arc<TabHandle>> = {
            let mut state = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            state.active_tab_id = None;
            state.tabs.drain().map(|(_, tab)| tab).collect()
        };
        for tab in &tabs {
            self.inner.context.mark_tab_closed(tab.id());
            tab.signal_shutdown();
        }
        drop(tabs);
    }
}
