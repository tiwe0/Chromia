//! Multi-tab [`SharedBrowserContext`] coordinator for live cross-tab
//! `localStorage` + `StorageEvent`, shared `IndexedDB`, `BroadcastChannel`,
//! `window.open()` / `window.opener` / `WindowProxy.postMessage()`, and unified
//! multi-tab persistence.
//!
//! Strict Deadlock-Free Lock-Ordering Contract (`L1 → L2 → L3 → L4`):
//! - `L1`: `SharedBrowserContext::tabs` (`RwLock`) — clone `Arc<TabInbox>` list
//!   and drop `L1` BEFORE pushing events, notifying waiters, or calling host hooks.
//! - `L2`: `SharedLocalStorageStore::origins` (`RwLock`) — mutate + drop `L2`
//!   BEFORE broadcasting `CrossTabEvent::Storage` (which briefly takes `L1` only).
//! - `L3`: `SharedIdbStore::origins` (`RwLock`) — ONLY fetch/insert
//!   `Arc<Mutex<IdbState>>`, drop `L3` (and `OpState` borrow), THEN acquire `L4`.
//! - `L4`: per-origin `Mutex<IdbState>`.
//! - No lock is EVER held across `.await`, V8/JS execution, or [`TabHostCallbacks`].

mod inbox;
mod page_ext;
mod storage;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::js_runtime::webidl::indexeddb::IdbState;
use crate::net::{
    BandwidthMeter, DownloadInterceptor, HttpClient, NetworkInterceptor, SubresourceCache,
};
use crate::profile_store::PersistedState;

pub use inbox::{
    CrossTabEvent, DEFAULT_MAX_TABS, MAX_CROSS_TAB_PAYLOAD_BYTES, MAX_TAB_INBOX_EVENTS,
    MAX_TABS_CEILING, TabHostCallbacks, TabId, TabInbox, WindowOpenRequest, normalize_origin,
};
pub use page_ext::NavigateTabOutcome;
pub(crate) use page_ext::{PageRuntimeBuild, TabNavOptions};
pub use storage::{SharedIdbStore, SharedLocalStorageStore, StorageSetOutcome};

/// Per-tab runtime binding stored in `BrowserRuntimeOptions.tab_binding` and
/// deno_core's `OpState` so native WebIDL subsystems (`storage`, `indexeddb`,
/// `broadcast_channel`, `window_env`) route cross-tab operations cleanly.
#[derive(Clone, Debug)]
pub struct TabContextBinding {
    pub tab_id: TabId,
    pub opener_tab_id: Option<TabId>,
    pub context: Arc<SharedBrowserContext>,
}

impl TabContextBinding {
    pub fn new(
        tab_id: impl Into<TabId>,
        opener_tab_id: Option<TabId>,
        context: Arc<SharedBrowserContext>,
    ) -> Self {
        Self {
            tab_id: tab_id.into(),
            opener_tab_id,
            context,
        }
    }
}

/// Shared multi-tab browser context owned by an isolated browser instance (or
/// shared directly between [`crate::Page`]s in embedded/test usage).
pub struct SharedBrowserContext {
    tabs: RwLock<HashMap<TabId, Arc<TabInbox>>>,
    local_storage: SharedLocalStorageStore,
    indexed_db: SharedIdbStore,
    host_callbacks: RwLock<Option<Arc<dyn TabHostCallbacks>>>,
    network_interceptor: Arc<NetworkInterceptor>,
    bandwidth_meter: Arc<BandwidthMeter>,
    subresource_cache: Option<Arc<SubresourceCache>>,
    download_interceptor: Arc<DownloadInterceptor>,
    max_tabs: usize,
    next_tab_seq: AtomicU64,
}

impl std::fmt::Debug for SharedBrowserContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedBrowserContext")
            .field("open_tabs", &self.open_tab_count())
            .field("max_tabs", &self.max_tabs)
            .finish()
    }
}

impl SharedBrowserContext {
    /// Create a new [`SharedBrowserContext`] with [`DEFAULT_MAX_TABS`] (`32`).
    pub fn new() -> Arc<Self> {
        Self::with_max_tabs(DEFAULT_MAX_TABS)
    }

    /// Create a new [`SharedBrowserContext`] with an explicit `max_tabs` cap
    /// (clamped to `1..=MAX_TABS_CEILING`).
    pub fn with_max_tabs(max_tabs: usize) -> Arc<Self> {
        Self::with_max_tabs_and_network(
            max_tabs,
            Arc::new(NetworkInterceptor::new()),
            Arc::new(BandwidthMeter::new()),
        )
    }

    /// Create a new [`SharedBrowserContext`] bound to a shared
    /// [`NetworkInterceptor`] and [`BandwidthMeter`].
    pub fn with_max_tabs_and_network(
        max_tabs: usize,
        network_interceptor: Arc<NetworkInterceptor>,
        bandwidth_meter: Arc<BandwidthMeter>,
    ) -> Arc<Self> {
        Self::with_max_tabs_network_and_cache(max_tabs, network_interceptor, bandwidth_meter, None)
    }

    /// Create a new [`SharedBrowserContext`] bound to a shared
    /// [`NetworkInterceptor`], [`BandwidthMeter`], and optional per-instance
    /// [`SubresourceCache`].
    pub fn with_max_tabs_network_and_cache(
        max_tabs: usize,
        network_interceptor: Arc<NetworkInterceptor>,
        bandwidth_meter: Arc<BandwidthMeter>,
        subresource_cache: Option<Arc<SubresourceCache>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            tabs: RwLock::new(HashMap::new()),
            local_storage: SharedLocalStorageStore::new(),
            indexed_db: SharedIdbStore::new(),
            host_callbacks: RwLock::new(None),
            network_interceptor,
            bandwidth_meter,
            subresource_cache,
            download_interceptor: Arc::new(DownloadInterceptor::new()),
            max_tabs: max_tabs.clamp(1, MAX_TABS_CEILING),
            next_tab_seq: AtomicU64::new(1),
        })
    }

    /// Borrow the [`NetworkInterceptor`] shared across all tabs in this context.
    pub fn network_interceptor(&self) -> &Arc<NetworkInterceptor> {
        &self.network_interceptor
    }

    /// Borrow the [`BandwidthMeter`] shared across all tabs in this context.
    pub fn bandwidth_meter(&self) -> &Arc<BandwidthMeter> {
        &self.bandwidth_meter
    }

    /// Borrow the optional per-instance [`SubresourceCache`] shared across all
    /// tabs in this context, or `None` when caching was disabled.
    pub fn subresource_cache(&self) -> Option<&Arc<SubresourceCache>> {
        self.subresource_cache.as_ref()
    }

    /// Borrow the per-instance [`DownloadInterceptor`] shared across all tabs
    /// in this context.
    pub fn download_interceptor(&self) -> &Arc<DownloadInterceptor> {
        &self.download_interceptor
    }

    /// Configured maximum number of concurrent open tabs in this context.
    pub fn max_tabs(&self) -> usize {
        self.max_tabs
    }

    /// Register host lifecycle callbacks (`window.open`, `window.close`, `focus`).
    pub fn set_host_callbacks(&self, callbacks: Arc<dyn TabHostCallbacks>) {
        *self
            .host_callbacks
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(callbacks);
    }

    /// Clear registered host callbacks (e.g. during instance teardown to break
    /// any `Arc` reference cycle between coordinator and context).
    pub fn clear_host_callbacks(&self) {
        *self
            .host_callbacks
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn host_callbacks(&self) -> Option<Arc<dyn TabHostCallbacks>> {
        self.host_callbacks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn allocate_tab_id_unlocked(&self, tabs: &HashMap<TabId, Arc<TabInbox>>) -> TabId {
        loop {
            let seq = self.next_tab_seq.fetch_add(1, Ordering::Relaxed);
            let candidate = format!("tab-{seq}");
            if !tabs.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    /// Allocate the next unique sequential tab ID (`"tab-1"`, `"tab-2"`, ...)
    /// guaranteed not to collide with any currently registered tab ID.
    pub fn allocate_tab_id(&self) -> TabId {
        let guard = self.tabs.read().unwrap_or_else(|e| e.into_inner());
        self.allocate_tab_id_unlocked(&guard)
    }

    /// Return the current number of open registered tabs.
    pub fn open_tab_count(&self) -> usize {
        self.tabs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|inbox| !inbox.is_closed())
            .count()
    }

    /// Register a new tab in this context, returning its [`TabInbox`].
    ///
    /// Returns `Err(max_tabs)` if `max_tabs` would be exceeded (unless `tab_id`
    /// is already registered and open, in which case its existing inbox is returned).
    pub fn register_tab(
        &self,
        tab_id: TabId,
        opener_tab_id: Option<TabId>,
        url: &str,
        name: &str,
    ) -> Result<Arc<TabInbox>, usize> {
        let mut guard = self.tabs.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&tab_id)
            && !existing.is_closed()
        {
            return Ok(Arc::clone(existing));
        }
        let open_count = guard.values().filter(|i| !i.is_closed()).count();
        if open_count >= self.max_tabs {
            return Err(self.max_tabs);
        }
        if let Some(num) = tab_id
            .strip_prefix("tab-")
            .and_then(|s| s.parse::<u64>().ok())
        {
            self.next_tab_seq
                .fetch_max(num.saturating_add(1), Ordering::Relaxed);
        }
        let inbox = TabInbox::new(tab_id.clone(), opener_tab_id, url, name);
        guard.insert(tab_id, Arc::clone(&inbox));
        Ok(inbox)
    }

    /// Look up a registered tab's [`TabInbox`].
    pub fn get_inbox(&self, tab_id: &str) -> Option<Arc<TabInbox>> {
        self.tabs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(tab_id)
            .cloned()
    }

    /// Return `true` iff `tab_id` has been closed or is no longer registered.
    pub fn is_tab_closed(&self, tab_id: &str) -> bool {
        self.tabs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(tab_id)
            .is_none_or(|inbox| inbox.is_closed())
    }

    /// Update a tab's active document URL and derived origin.
    pub fn update_tab_location(&self, tab_id: &str, url: &str) {
        if let Some(inbox) = self.get_inbox(tab_id) {
            inbox.update_location(url);
        }
    }

    /// Update a tab's window target name (`window.name`).
    pub fn set_tab_name(&self, tab_id: &str, name: &str) {
        if let Some(inbox) = self.get_inbox(tab_id) {
            inbox.set_name(name);
        }
    }

    /// Find an open tab whose `window.name` equals `name` (for named `window.open`).
    pub fn find_open_tab_by_name(&self, name: &str) -> Option<TabId> {
        if name.is_empty() {
            return None;
        }
        let guard = self.tabs.read().unwrap_or_else(|e| e.into_inner());
        for (id, inbox) in guard.iter() {
            if !inbox.is_closed() && inbox.name() == name {
                return Some(id.clone());
            }
        }
        None
    }

    /// Fast lock-free check for whether `tab_id` has queued cross-tab events.
    pub fn has_pending_events(&self, tab_id: &str) -> bool {
        self.get_inbox(tab_id)
            .is_some_and(|inbox| inbox.has_pending())
    }

    /// Drain all queued [`CrossTabEvent`]s for `tab_id`.
    pub fn drain_tab_events(&self, tab_id: &str) -> Vec<CrossTabEvent> {
        self.get_inbox(tab_id)
            .map(|inbox| inbox.drain())
            .unwrap_or_default()
    }

    /// Mark `tab_id` closed, remove it from the open registry, and notify
    /// remaining open tabs with [`CrossTabEvent::TabClosed`].
    pub fn mark_tab_closed(&self, tab_id: &str) {
        let (removed, remaining): (Option<Arc<TabInbox>>, Vec<Arc<TabInbox>>) = {
            let mut guard = self.tabs.write().unwrap_or_else(|e| e.into_inner());
            let removed = guard.remove(tab_id);
            let remaining = guard.values().filter(|i| !i.is_closed()).cloned().collect();
            (removed, remaining)
        };
        let was_open = removed.is_some_and(|inbox| inbox.mark_closed());
        if was_open {
            for peer in remaining {
                peer.push(CrossTabEvent::TabClosed {
                    tab_id: tab_id.to_string(),
                });
            }
        }
    }

    /// Non-blocking `window.open(url, target, features)` entry point.
    ///
    /// Pre-allocates and pre-registers the target tab's [`TabInbox`] under `L1`
    /// (enforcing `max_tabs`), drops `L1`, and invokes
    /// [`TabHostCallbacks::on_window_open`] so callers can immediately call
    /// `popup.postMessage(...)` before the popup document finishes loading.
    /// Returns `None` if `max_tabs` is reached.
    pub fn request_open_tab(
        &self,
        opener_tab_id: &str,
        opener_origin: &str,
        url: &str,
        target_name: &str,
        noopener: bool,
        noreferrer: bool,
    ) -> Option<TabId> {
        let effective_noopener = noopener || noreferrer;
        // WHATWG HTML §7.3.6: `noopener`/`noreferrer` must create an isolated
        // auxiliary browsing context with no opener and an empty target name,
        // never reusing/hijacking an existing named tab.
        let reuse_candidate = !effective_noopener
            && !target_name.is_empty()
            && !matches!(target_name, "_blank" | "_self" | "_parent" | "_top");

        let (target_tab_id, reused_existing, effective_name) = {
            let mut guard = self.tabs.write().unwrap_or_else(|e| e.into_inner());
            if reuse_candidate {
                if let Some((existing_id, _)) = guard
                    .iter()
                    .find(|(_, i)| !i.is_closed() && i.name() == target_name)
                {
                    // Do NOT mutate `existing_inbox`'s URL/origin here: the
                    // reused tab updates its TabInbox once navigation runs.
                    (existing_id.clone(), true, target_name.to_string())
                } else {
                    let open_count = guard.values().filter(|i| !i.is_closed()).count();
                    if open_count >= self.max_tabs {
                        return None;
                    }
                    let id = self.allocate_tab_id_unlocked(&guard);
                    let inbox = TabInbox::new(
                        id.clone(),
                        Some(opener_tab_id.to_string()),
                        url,
                        target_name,
                    );
                    guard.insert(id.clone(), inbox);
                    (id, false, target_name.to_string())
                }
            } else {
                let open_count = guard.values().filter(|i| !i.is_closed()).count();
                if open_count >= self.max_tabs {
                    return None;
                }
                let id = self.allocate_tab_id_unlocked(&guard);
                let opener = if effective_noopener {
                    None
                } else {
                    Some(opener_tab_id.to_string())
                };
                let stored_name = if effective_noopener
                    || matches!(target_name, "_blank" | "_self" | "_parent" | "_top")
                {
                    ""
                } else {
                    target_name
                };
                let inbox = TabInbox::new(id.clone(), opener, url, stored_name);
                guard.insert(id.clone(), inbox);
                (id, false, stored_name.to_string())
            }
        };

        if let Some(cb) = self.host_callbacks() {
            cb.on_window_open(WindowOpenRequest {
                opener_tab_id: opener_tab_id.to_string(),
                opener_origin: opener_origin.to_string(),
                target_tab_id: target_tab_id.clone(),
                url: url.to_string(),
                target_name: effective_name,
                noopener: effective_noopener,
                noreferrer,
                reused_existing,
            });
        }
        Some(target_tab_id)
    }

    /// Close `tab_id` from JS (`window.close()` / `popup.close()`) and notify
    /// the host coordinator non-blockingly.
    pub fn request_close_tab(&self, tab_id: &str) {
        self.mark_tab_closed(tab_id);
        if let Some(cb) = self.host_callbacks() {
            cb.on_tab_close(tab_id);
        }
    }

    /// Focus / activate `tab_id` from JS (`popup.focus()`) non-blockingly.
    pub fn request_focus_tab(&self, tab_id: &str) {
        if self.is_tab_closed(tab_id) {
            return;
        }
        if let Some(cb) = self.host_callbacks() {
            cb.on_tab_focus(tab_id);
        }
    }

    // -----------------------------------------------------------------------
    // Cross-tab event fanout (`L1` acquired briefly, ALWAYS dropped before push)
    // -----------------------------------------------------------------------

    /// Broadcast a WHATWG `StorageEvent` to every OTHER open same-origin tab.
    pub fn broadcast_storage_event(
        &self,
        source_tab_id: &str,
        origin: &str,
        url: &str,
        key: Option<String>,
        old_value: Option<String>,
        new_value: Option<String>,
    ) {
        if origin.is_empty() || origin == "null" {
            return;
        }
        let targets: Vec<Arc<TabInbox>> = {
            let guard = self.tabs.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(id, inbox)| {
                    id.as_str() != source_tab_id && !inbox.is_closed() && inbox.origin() == origin
                })
                .map(|(_, inbox)| Arc::clone(inbox))
                .collect()
        };
        for target in targets {
            target.push(CrossTabEvent::Storage {
                origin: origin.to_string(),
                url: url.to_string(),
                key: key.clone(),
                old_value: old_value.clone(),
                new_value: new_value.clone(),
            });
        }
    }

    /// Broadcast a `BroadcastChannel` message to every OTHER open same-origin tab.
    pub fn broadcast_channel_message(
        &self,
        source_tab_id: &str,
        origin: &str,
        channel_name: &str,
        payload: Vec<u8>,
    ) {
        if origin.is_empty() || origin == "null" || payload.len() > MAX_CROSS_TAB_PAYLOAD_BYTES {
            return;
        }
        let targets: Vec<Arc<TabInbox>> = {
            let guard = self.tabs.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(id, inbox)| {
                    id.as_str() != source_tab_id && !inbox.is_closed() && inbox.origin() == origin
                })
                .map(|(_, inbox)| Arc::clone(inbox))
                .collect()
        };
        for target in targets {
            target.push(CrossTabEvent::BroadcastMessage {
                origin: origin.to_string(),
                channel_name: channel_name.to_string(),
                payload: payload.clone(),
            });
        }
    }

    /// Deliver a cross-tab `WindowProxy.postMessage()` payload to `target_tab_id`.
    /// Returns `true` iff `target_tab_id` was open and the event was enqueued.
    pub fn post_window_message(
        &self,
        source_tab_id: &str,
        source_origin: &str,
        target_tab_id: &str,
        target_origin: &str,
        payload: Vec<u8>,
    ) -> bool {
        if payload.len() > MAX_CROSS_TAB_PAYLOAD_BYTES {
            return false;
        }
        let Some(target) = self.get_inbox(target_tab_id) else {
            return false;
        };
        target.push(CrossTabEvent::WindowMessage {
            source_tab_id: source_tab_id.to_string(),
            source_origin: source_origin.to_string(),
            target_origin: target_origin.to_string(),
            payload,
        })
    }

    // -----------------------------------------------------------------------
    // Shared Storage & IndexedDB accessors + unified multi-tab persistence
    // -----------------------------------------------------------------------

    /// Borrow the origin-keyed shared `localStorage` store (`L2`).
    pub fn local_storage(&self) -> &SharedLocalStorageStore {
        &self.local_storage
    }

    /// Borrow the origin-keyed shared `IndexedDB` store (`L3 → L4`).
    pub fn indexed_db(&self) -> &SharedIdbStore {
        &self.indexed_db
    }

    /// Fetch or create the shared per-origin `Arc<Mutex<IdbState>>` (`L4`).
    pub fn indexed_db_for_origin(&self, origin: &str) -> Arc<Mutex<IdbState>> {
        self.indexed_db.for_origin(origin)
    }

    /// Export unified multi-tab [`PersistedState`] combining live cookies from
    /// `client` with all-origin shared `localStorage` (`L2`) and all-origin
    /// shared `IndexedDB` (`L3 → L4`).
    pub async fn export_persisted_state(&self, client: &HttpClient) -> PersistedState {
        let cookies = {
            let cookies_arc = client.cookies();
            let jar = cookies_arc.lock().await;
            jar.export_cookies()
        };
        let local_storage = self.local_storage.export_all();
        let indexed_db = self.indexed_db.export_all();
        PersistedState {
            cookies,
            local_storage,
            indexed_db,
        }
    }

    /// Import [`PersistedState`] into `client` cookies, shared `localStorage`
    /// (`L2`), and shared `IndexedDB` (`L3 → L4`), immediately visible across
    /// all live tabs in this context.
    pub async fn import_persisted_state(
        &self,
        client: &HttpClient,
        state: &PersistedState,
    ) -> Result<(), String> {
        {
            let cookies_arc = client.cookies();
            let mut jar = cookies_arc.lock().await;
            jar.import_cookies(&state.cookies);
        }
        self.local_storage.import_merge(&state.local_storage);
        self.indexed_db.import_merge(&state.indexed_db)?;
        Ok(())
    }
}
