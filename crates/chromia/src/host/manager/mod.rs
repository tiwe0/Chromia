//! Multi-instance browser scheduler with strict per-instance V8, proxy, and
//! state isolation.
//!
//! Each running instance managed by [`InstanceManager`] owns:
//! - Its own dedicated OS thread (64 MB stack matching `.cargo/config.toml`)
//!   running a single-threaded Tokio runtime + [`tokio::task::LocalSet`].
//! - Its own isolated [`crate::net::HttpClient`] (private cookie jar, private
//!   connection pools, and explicit per-instance [`crate::net::proxy::ProxyConfig`]).
//! - Its own [`crate::stealth::StealthProfile`], optionally calibrated against
//!   its proxy exit IP via [`crate::net::geo_probe`] before any navigation runs.
//! - Optional binding to a [`ProfileStorageBackend`] profile ID so cookies,
//!   `localStorage`, and `IndexedDB` load automatically on launch and persist
//!   back on save or destroy.

mod coordinator;
mod files_ctx;
mod handle;
mod handle_interact;
mod request_ctx;
mod tab_handle;
mod tab_worker;
mod tab_worker_interact;
mod types;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::Utc;

use crate::host::{HostError, PageSnapshot};
use crate::net::HttpClient;
use crate::net::geo_probe::{self, GeoProbeConfig};
use crate::net::proxy::{ProxyConfig, ResolvedProxy};
#[cfg(feature = "debug")]
use crate::page_diagnostics::DiagnosticsSnapshot;
use crate::page_spa::SpaWaitOptions;
use crate::profile_store::{FsProfileStore, PersistedState, ProfileStorageBackend};
use crate::stealth::generator::FingerprintGenerator;
use crate::tab_context::{DEFAULT_MAX_TABS, SharedBrowserContext};

pub use handle::InstanceHandle;
pub use tab_handle::TabHandle;
pub use types::{
    CreateInstanceRequest, CreateTabRequest, InstanceInfo, TabInfo, V8_THREAD_STACK_SIZE,
};
use types::{generate_instance_id, map_store_err, validate_instance_id};

struct ManagerState {
    instances: HashMap<String, Arc<InstanceHandle>>,
    /// Instance IDs currently being provisioned (e.g. awaiting geo probe) so
    /// concurrent `create_instance` calls cannot breach `max_instances` or
    /// collide on the same ID.
    pending: HashSet<String>,
    /// Profile IDs currently being provisioned (before their `InstanceHandle`
    /// is committed into `instances`) so concurrent `create_instance` calls or
    /// profile deletions cannot race an in-flight launch.
    pending_profiles: HashSet<String>,
}

struct ManagerInner {
    max_instances: usize,
    profile_store: Option<Arc<dyn ProfileStorageBackend>>,
    default_geo_probe: Option<GeoProbeConfig>,
    state: RwLock<ManagerState>,
}

/// RAII reservation removing an instance ID (and optional pending profile ID)
/// if provisioning fails or the future is dropped/cancelled mid-await.
struct PendingSlotGuard {
    inner: Arc<ManagerInner>,
    instance_id: Option<String>,
    profile_id: Option<String>,
}

impl PendingSlotGuard {
    fn commit(mut self, handle: Arc<InstanceHandle>) -> InstanceInfo {
        let id = self.instance_id.take().expect("slot already committed");
        let pid = self.profile_id.take();
        let info = handle.info();
        let mut guard = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
        guard.pending.remove(&id);
        if let Some(pid) = pid {
            guard.pending_profiles.remove(&pid);
        }
        guard.instances.insert(id, handle);
        info
    }
}

impl Drop for PendingSlotGuard {
    fn drop(&mut self) {
        if let Some(id) = self.instance_id.take() {
            let mut guard = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            guard.pending.remove(&id);
            if let Some(pid) = self.profile_id.take() {
                guard.pending_profiles.remove(&pid);
            }
        }
    }
}

/// Concurrent multi-instance browser scheduler.
///
/// Cheap to clone (`Arc`-backed) and `Send + Sync`, suitable for sharing across
/// async HTTP/WebSocket handlers or batch workers.
#[derive(Clone)]
pub struct InstanceManager {
    inner: Arc<ManagerInner>,
}

impl std::fmt::Debug for InstanceManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceManager")
            .field("max_instances", &self.inner.max_instances)
            .field("has_profile_store", &self.inner.profile_store.is_some())
            .finish()
    }
}

impl InstanceManager {
    /// Create a manager without a persistent profile store (ephemeral instances
    /// only). `max_instances` is clamped to at least 1.
    pub fn new(max_instances: usize) -> Self {
        Self::build(max_instances, None, None)
    }

    /// Create a manager backed by a shared [`ProfileStorageBackend`].
    pub fn with_profile_store(max_instances: usize, store: Arc<dyn ProfileStorageBackend>) -> Self {
        Self::build(max_instances, Some(store), None)
    }

    /// Convenience constructor wrapping an [`FsProfileStore`].
    pub fn with_fs_store(max_instances: usize, store: FsProfileStore) -> Self {
        Self::with_profile_store(max_instances, Arc::new(store))
    }

    /// Configure a default [`GeoProbeConfig`] used whenever an instance enables
    /// `auto_calibrate_geo` without passing a per-request `geo_probe`.
    pub fn with_default_geo_probe(self, config: GeoProbeConfig) -> Self {
        Self::build(
            self.inner.max_instances,
            self.inner.profile_store.clone(),
            Some(config),
        )
    }

    fn build(
        max_instances: usize,
        profile_store: Option<Arc<dyn ProfileStorageBackend>>,
        default_geo_probe: Option<GeoProbeConfig>,
    ) -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                max_instances: max_instances.max(1),
                profile_store,
                default_geo_probe,
                state: RwLock::new(ManagerState {
                    instances: HashMap::new(),
                    pending: HashSet::new(),
                    pending_profiles: HashSet::new(),
                }),
            }),
        }
    }

    /// Configured maximum number of concurrent instances.
    pub fn max_instances(&self) -> usize {
        self.inner.max_instances
    }

    /// Borrow the bound [`ProfileStorageBackend`], if any.
    pub fn profile_store(&self) -> Option<&Arc<dyn ProfileStorageBackend>> {
        self.inner.profile_store.as_ref()
    }

    /// Current number of active running instances.
    pub async fn active_count(&self) -> usize {
        self.inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .len()
    }

    /// Return `true` if `profile_id` is currently bound to any active or
    /// launching (in-flight) browser instance.
    pub async fn is_profile_in_use(&self, profile_id: &str) -> bool {
        let guard = self.inner.state.read().unwrap_or_else(|e| e.into_inner());
        guard.pending_profiles.contains(profile_id)
            || guard
                .instances
                .values()
                .any(|h| h.profile_id() == Some(profile_id))
    }

    /// Launch a new isolated browser instance.
    ///
    /// Launch flow:
    /// 1. Reserve a concurrency slot and validate/generate `instance_id`.
    /// 2. Load `ProfileConfig` from `ProfileStore` (if `profile_id` given),
    ///    use inline `StealthProfile`, or generate a consistent Bayesian
    ///    fingerprint via [`FingerprintGenerator`].
    /// 3. Resolve effective proxy (`req.proxy` > profile proxy > direct) and
    ///    build an isolated [`HttpClient`].
    /// 4. If `auto_calibrate_geo` is enabled and a proxy or probe config is
    ///    set, probe the exit IP strictly through that isolated [`HttpClient`],
    ///    calibrate `timezone`/`language`/`languages`, and rebuild the
    ///    instance's isolated [`HttpClient`] with the calibrated profile.
    /// 5. Load [`PersistedState`] from `ProfileStore` (if bound) and seed the
    ///    client's private cookie jar.
    /// 6. Spawn a dedicated 64 MB V8 OS thread and register the instance.
    pub async fn create_instance(
        &self,
        req: CreateInstanceRequest,
    ) -> Result<InstanceInfo, HostError> {
        let instance_id = match req.instance_id.as_deref() {
            Some(id) => {
                validate_instance_id(id)?;
                id.to_string()
            }
            None => generate_instance_id(),
        };
        if req.max_tabs == Some(0) {
            return Err(HostError::InvalidConfig(
                "max_tabs must be at least 1".into(),
            ));
        }
        let net_state = request_ctx::build_initial_network_state(
            req.network_rules,
            req.block_resource_types,
            req.disable_subresource_cache,
        )?;

        // Atomically check capacity, instance_id uniqueness, and profile_id
        // exclusivity, then reserve both pending slots under the same write lock.
        let slot = {
            let mut guard = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            if guard.instances.contains_key(&instance_id) || guard.pending.contains(&instance_id) {
                return Err(HostError::InstanceAlreadyExists(instance_id));
            }
            if let Some(ref pid) = req.profile_id
                && (guard.pending_profiles.contains(pid)
                    || guard
                        .instances
                        .values()
                        .any(|h| h.profile_id() == Some(pid.as_str())))
            {
                return Err(HostError::ProfileInUse(pid.clone()));
            }
            if guard.instances.len() + guard.pending.len() >= self.inner.max_instances {
                return Err(HostError::MaxInstancesReached(self.inner.max_instances));
            }
            guard.pending.insert(instance_id.clone());
            let reserved_pid = req.profile_id.clone();
            if let Some(ref pid) = reserved_pid {
                guard.pending_profiles.insert(pid.clone());
            }
            PendingSlotGuard {
                inner: self.inner.clone(),
                instance_id: Some(instance_id.clone()),
                profile_id: reserved_pid,
            }
        };

        // Step 1: Resolve profile + default proxy + default auto_calibrate_geo.
        let (mut profile, profile_proxy, default_auto_cal, bound_profile_id) =
            if let Some(pid) = req.profile_id.clone() {
                let store = self.inner.profile_store.clone().ok_or_else(|| {
                    HostError::InvalidConfig(
                        "profile_id requested, but InstanceManager has no ProfileStore".into(),
                    )
                })?;
                let pid_for_load = pid.clone();
                let cfg = tokio::task::spawn_blocking(move || store.get(&pid_for_load))
                    .await
                    .map_err(|e| HostError::ProfileStore(format!("store task join error: {e}")))?
                    .map_err(map_store_err)?;
                let p_proxy = cfg.effective_proxy().map(str::to_owned);
                let auto_cal = cfg.auto_calibrate_geo;
                (cfg.fingerprint, p_proxy, auto_cal, Some(pid))
            } else if let Some(inline_profile) = req.profile {
                if let Err(errs) = inline_profile.validate() {
                    return Err(HostError::InvalidConfig(format!(
                        "invalid StealthProfile: {}",
                        errs.join("; ")
                    )));
                }
                let p_proxy = inline_profile.proxy.clone();
                (inline_profile, p_proxy, false, None)
            } else {
                let constraints = req.generate.unwrap_or_default();
                let generated = FingerprintGenerator::default_bayesian()
                    .generate(&constraints)
                    .map_err(|e| {
                        HostError::InvalidConfig(format!("fingerprint generation failed: {e}"))
                    })?;
                let p_proxy = generated.profile.proxy.clone();
                (generated.profile, p_proxy, false, None)
            };

        // Step 2: Resolve isolated proxy config (instance override > profile proxy > None).
        let proxy_cfg =
            ProxyConfig::resolve_isolated(req.proxy.as_deref(), profile_proxy.as_deref())
                .map_err(|e| HostError::Proxy(e.to_string()))?;
        let redacted_proxy = proxy_cfg.as_ref().map(ProxyConfig::redacted_url);

        // Keep profile.proxy consistent with effective proxy for any internal readers.
        profile.proxy = req
            .proxy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or(profile_proxy);

        let resolved_proxy =
            proxy_cfg.map(|cfg| ResolvedProxy::with_bypass(cfg, req.proxy_bypass.clone()));

        // Build isolated HttpClient for probing (and reuse directly if no calibration).
        let probe_client = HttpClient::with_resolved_proxy(&profile, resolved_proxy.clone())
            .map_err(|e| HostError::Proxy(format!("failed to build isolated HttpClient: {e}")))?;

        // Step 3: Optional exit-IP geolocation probe & locale/timezone calibration.
        let should_calibrate = req.auto_calibrate_geo.unwrap_or(default_auto_cal);
        let has_probe_trigger = resolved_proxy.is_some()
            || req.geo_probe.is_some()
            || self.inner.default_geo_probe.is_some();

        let (geo_info, instance_client) = if should_calibrate && has_probe_trigger {
            let probe_cfg = req
                .geo_probe
                .or_else(|| self.inner.default_geo_probe.clone())
                .unwrap_or_default();
            let geo = geo_probe::probe_geo(&probe_client, &probe_cfg)
                .await
                .map_err(|e| HostError::GeoProbe(e.to_string()))?;
            geo_probe::calibrate_profile_from_geo(&mut profile, &geo);
            // Rebuild a spotless isolated HttpClient with the calibrated profile
            // so Accept-Language reflects the calibrated locale and probe
            // cookies never pollute the instance jar.
            let calibrated_client = HttpClient::with_resolved_proxy(&profile, resolved_proxy)
                .map_err(|e| HostError::Proxy(format!("failed to rebuild HttpClient: {e}")))?;
            (Some(geo), calibrated_client)
        } else {
            (None, probe_client)
        };

        // Attach meter, interceptor & optional subresource cache strictly AFTER
        // optional geo probe so internal exit-IP probe traffic is neither
        // blocked by user policy nor mixed into captures, counters, or cache.
        let instance_client = net_state.attach_to_client(instance_client);

        // Step 4: Load persisted state (explicit request > ProfileStore > empty).
        let initial_state = if let Some(explicit) = req.initial_state {
            explicit
        } else if let (Some(pid), Some(store)) =
            (bound_profile_id.clone(), self.inner.profile_store.clone())
        {
            tokio::task::spawn_blocking(move || store.load_state(&pid))
                .await
                .map_err(|e| HostError::ProfileStore(format!("store task join error: {e}")))?
                .map_err(map_store_err)?
        } else {
            PersistedState::default()
        };

        // Seed the shared BrowserContext (cookies + all-origin localStorage +
        // all-origin IndexedDB) immediately so pre-navigation export_state()
        // and all tabs see restored state right away.
        let context = SharedBrowserContext::with_max_tabs_network_and_cache(
            req.max_tabs.unwrap_or(DEFAULT_MAX_TABS),
            net_state.interceptor,
            net_state.meter,
            net_state.subresource_cache,
        );
        context
            .import_persisted_state(&instance_client, &initial_state)
            .await
            .map_err(HostError::Engine)?;

        // Step 5: Build multi-tab InstanceHandle with initial "tab-1" V8 thread.
        let base_info = handle::InstanceBaseInfo {
            proxy: redacted_proxy,
            geo: geo_info,
            timezone: profile.timezone.clone(),
            language: profile.language.clone(),
            languages: profile.languages.clone(),
            user_agent: profile.user_agent.clone(),
            created_at: Utc::now().to_rfc3339(),
        };
        let handle = InstanceHandle::spawn_with_initial_tab(
            instance_id,
            bound_profile_id,
            base_info,
            profile,
            instance_client,
            context,
            tokio::runtime::Handle::current(),
        )?;

        Ok(slot.commit(handle))
    }

    /// Look up a running instance handle by ID.
    pub async fn get_instance(&self, instance_id: &str) -> Option<Arc<InstanceHandle>> {
        self.inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .get(instance_id)
            .cloned()
    }

    pub(super) fn require_instance(
        &self,
        instance_id: &str,
    ) -> Result<Arc<InstanceHandle>, HostError> {
        self.inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .get(instance_id)
            .cloned()
            .ok_or_else(|| HostError::InstanceNotFound(instance_id.to_string()))
    }

    /// Return current [`InstanceInfo`] for a running instance.
    pub async fn instance_info(&self, instance_id: &str) -> Result<InstanceInfo, HostError> {
        Ok(self.require_instance(instance_id)?.info())
    }

    /// List [`InstanceInfo`] for all active instances (sorted by `created_at`
    /// then `instance_id` for deterministic output).
    pub async fn list_instances(&self) -> Vec<InstanceInfo> {
        let handles: Vec<Arc<InstanceHandle>> = self
            .inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .values()
            .cloned()
            .collect();
        let mut infos: Vec<InstanceInfo> = handles.into_iter().map(|h| h.info()).collect();
        infos.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.instance_id.cmp(&b.instance_id))
        });
        infos
    }

    /// Navigate `instance_id` to `url`.
    pub async fn navigate(
        &self,
        instance_id: &str,
        url: &str,
        max_iter: u8,
    ) -> Result<PageSnapshot, HostError> {
        self.navigate_with_timeout(instance_id, url, max_iter, None)
            .await
    }

    /// Navigate `instance_id` to `url` with an optional wall-clock `timeout`.
    ///
    /// If `timeout` elapses (or the caller drops this future), the in-flight
    /// navigation is aborted on the worker thread so subsequent commands on
    /// `instance_id` are never head-of-line blocked.
    pub async fn navigate_with_timeout(
        &self,
        instance_id: &str,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
    ) -> Result<PageSnapshot, HostError> {
        self.navigate_with_options(instance_id, url, max_iter, timeout, None)
            .await
    }

    /// Navigate `instance_id` to `url` with an optional wall-clock `timeout`
    /// and optional post-navigation [`SpaWaitOptions`].
    ///
    /// Timeout (`HostError::Timeout`), caller future drop, and
    /// [`Self::destroy_instance`] cleanly cancel both the navigation and any
    /// active SPA wait phase with zero head-of-line blocking.
    pub async fn navigate_with_options(
        &self,
        instance_id: &str,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
        wait: Option<SpaWaitOptions>,
    ) -> Result<PageSnapshot, HostError> {
        self.require_instance(instance_id)?
            .navigate_with_options(url, max_iter, timeout, wait)
            .await
    }

    /// Evaluate JavaScript in `instance_id`.
    pub async fn evaluate(&self, instance_id: &str, js: &str) -> Result<String, HostError> {
        self.require_instance(instance_id)?.evaluate(js).await
    }

    /// Evaluate JavaScript in `instance_id`'s active tab with optional Promise
    /// awaiting and optional wall-clock `timeout`.
    pub async fn evaluate_with_options(
        &self,
        instance_id: &str,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        self.require_instance(instance_id)?
            .evaluate_with_options(js, await_promise, timeout)
            .await
    }

    /// Get serialized HTML content of `instance_id`'s current page.
    pub async fn content(&self, instance_id: &str) -> Result<String, HostError> {
        self.require_instance(instance_id)?.content().await
    }

    /// Query `selector` text content on `instance_id`'s current page.
    pub async fn query_text(
        &self,
        instance_id: &str,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        self.require_instance(instance_id)?
            .query_text(selector)
            .await
    }

    /// Capture a [`PageSnapshot`] of `instance_id`'s active tab.
    pub async fn snapshot(&self, instance_id: &str) -> Result<PageSnapshot, HostError> {
        self.require_instance(instance_id)?.snapshot().await
    }

    // -----------------------------------------------------------------------
    // Multi-tab delegation methods
    // -----------------------------------------------------------------------

    /// Open a new tab inside `instance_id`.
    pub async fn create_tab(
        &self,
        instance_id: &str,
        req: CreateTabRequest,
    ) -> Result<TabInfo, HostError> {
        self.require_instance(instance_id)?.create_tab(req).await
    }

    /// List all open tabs inside `instance_id`.
    pub async fn list_tabs(&self, instance_id: &str) -> Result<Vec<TabInfo>, HostError> {
        Ok(self.require_instance(instance_id)?.list_tabs())
    }

    /// Return current [`TabInfo`] for `tab_id` inside `instance_id`.
    pub async fn tab_info(&self, instance_id: &str, tab_id: &str) -> Result<TabInfo, HostError> {
        self.require_instance(instance_id)?.tab_info(tab_id)
    }

    /// Switch `instance_id`'s active tab to `tab_id`.
    pub async fn activate_tab(
        &self,
        instance_id: &str,
        tab_id: &str,
    ) -> Result<TabInfo, HostError> {
        self.require_instance(instance_id)?.activate_tab(tab_id)
    }

    /// Close `tab_id` inside `instance_id`.
    pub async fn close_tab(&self, instance_id: &str, tab_id: &str) -> Result<(), HostError> {
        self.require_instance(instance_id)?.close_tab(tab_id).await
    }

    /// Navigate `tab_id` inside `instance_id` to `url`.
    pub async fn tab_navigate(
        &self,
        instance_id: &str,
        tab_id: &str,
        url: &str,
        max_iter: u8,
    ) -> Result<PageSnapshot, HostError> {
        self.require_instance(instance_id)?
            .tab_navigate(tab_id, url, max_iter)
            .await
    }

    /// Navigate `tab_id` inside `instance_id` with optional `timeout` and [`SpaWaitOptions`].
    pub async fn tab_navigate_with_options(
        &self,
        instance_id: &str,
        tab_id: &str,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
        wait: Option<SpaWaitOptions>,
    ) -> Result<PageSnapshot, HostError> {
        self.require_instance(instance_id)?
            .tab_navigate_with_options(tab_id, url, max_iter, timeout, wait)
            .await
    }

    /// Evaluate JavaScript in `tab_id` inside `instance_id`.
    pub async fn tab_evaluate(
        &self,
        instance_id: &str,
        tab_id: &str,
        js: &str,
    ) -> Result<String, HostError> {
        self.require_instance(instance_id)?
            .tab_evaluate(tab_id, js)
            .await
    }

    /// Evaluate JavaScript in `tab_id` inside `instance_id` with optional
    /// Promise awaiting and optional wall-clock `timeout`.
    pub async fn tab_evaluate_with_options(
        &self,
        instance_id: &str,
        tab_id: &str,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        self.require_instance(instance_id)?
            .tab_evaluate_with_options(tab_id, js, await_promise, timeout)
            .await
    }

    /// Get serialized HTML content of `tab_id` inside `instance_id`.
    pub async fn tab_content(&self, instance_id: &str, tab_id: &str) -> Result<String, HostError> {
        self.require_instance(instance_id)?
            .tab_content(tab_id)
            .await
    }

    /// Query `selector` text content on `tab_id` inside `instance_id`.
    pub async fn tab_query_text(
        &self,
        instance_id: &str,
        tab_id: &str,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        self.require_instance(instance_id)?
            .tab_query_text(tab_id, selector)
            .await
    }

    /// Capture a [`PageSnapshot`] of `tab_id` inside `instance_id`.
    pub async fn tab_snapshot(
        &self,
        instance_id: &str,
        tab_id: &str,
    ) -> Result<PageSnapshot, HostError> {
        self.require_instance(instance_id)?
            .tab_snapshot(tab_id)
            .await
    }

    /// Capture a live debug [`DiagnosticsSnapshot`] from `tab_id` inside `instance_id`.
    #[cfg(feature = "debug")]
    pub async fn tab_diagnostics(
        &self,
        instance_id: &str,
        tab_id: &str,
        max_layout_boxes: usize,
    ) -> Result<DiagnosticsSnapshot, HostError> {
        self.require_instance(instance_id)?
            .tab_diagnostics(tab_id, max_layout_boxes)
            .await
    }

    /// Export live cookies, `localStorage`, and `IndexedDB` from `instance_id`.
    pub async fn export_state(&self, instance_id: &str) -> Result<PersistedState, HostError> {
        self.require_instance(instance_id)?.export_state().await
    }

    /// Export live state from `instance_id` and persist it back to the bound
    /// [`ProfileStorageBackend`].
    pub async fn save_state(&self, instance_id: &str) -> Result<PersistedState, HostError> {
        let handle = self.require_instance(instance_id)?;
        let profile_id = handle
            .profile_id()
            .ok_or(HostError::NoProfileBound)?
            .to_string();
        let store = self
            .inner
            .profile_store
            .clone()
            .ok_or(HostError::NoProfileBound)?;
        let state = handle.export_state().await?;
        let state_to_save = state.clone();
        tokio::task::spawn_blocking(move || store.save_state(&profile_id, &state_to_save))
            .await
            .map_err(|e| HostError::ProfileStore(format!("store task join error: {e}")))?
            .map_err(map_store_err)?;
        Ok(state)
    }

    /// Import cookies, `localStorage`, and `IndexedDB` into `instance_id`.
    pub async fn import_state(
        &self,
        instance_id: &str,
        state: PersistedState,
    ) -> Result<(), HostError> {
        self.require_instance(instance_id)?
            .import_state(state)
            .await
    }

    /// Capture a live debug [`DiagnosticsSnapshot`] from `instance_id`'s
    /// active page. Returns [`HostError::NoPage`] if the instance has not yet
    /// navigated to a page.
    #[cfg(feature = "debug")]
    pub async fn diagnostics(
        &self,
        instance_id: &str,
        max_layout_boxes: usize,
    ) -> Result<DiagnosticsSnapshot, HostError> {
        self.require_instance(instance_id)?
            .diagnostics(max_layout_boxes)
            .await
    }

    /// Destroy a running instance, aborting any in-flight navigation promptly,
    /// optionally persisting its state back to its bound profile store, and
    /// joining its dedicated V8 OS thread.
    pub async fn destroy_instance(
        &self,
        instance_id: &str,
        persist_state: bool,
    ) -> Result<(), HostError> {
        let handle = {
            let mut guard = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            guard
                .instances
                .remove(instance_id)
                .ok_or_else(|| HostError::InstanceNotFound(instance_id.to_string()))?
        };

        let bound_target = if persist_state {
            match (
                handle.profile_id().map(str::to_owned),
                self.inner.profile_store.clone(),
            ) {
                (Some(profile_id), Some(store)) => Some((profile_id, store)),
                _ => None,
            }
        } else {
            None
        };

        // Signal immediate cancellation + shutdown (capturing final state on
        // worker exit when bound and `persist_state` is true) and join the V8
        // thread without blocking behind any stalled navigation.
        let exported = handle.shutdown_and_join(bound_target.is_some()).await;

        if let Some((profile_id, store)) = bound_target {
            let state = exported?.ok_or(HostError::Disconnected)?;
            tokio::task::spawn_blocking(move || store.save_state(&profile_id, &state))
                .await
                .map_err(|e| HostError::ProfileStore(format!("store task join error: {e}")))?
                .map_err(map_store_err)?;
        }

        Ok(())
    }

    /// Destroy all currently active instances (e.g. during graceful server
    /// shutdown), returning the number of instances destroyed.
    pub async fn destroy_all(&self, persist_state: bool) -> usize {
        let ids: Vec<String> = self
            .inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .instances
            .keys()
            .cloned()
            .collect();
        let mut destroyed = 0usize;
        for id in ids {
            match self.destroy_instance(&id, persist_state).await {
                Ok(()) => destroyed += 1,
                Err(HostError::InstanceNotFound(_)) => {}
                Err(e) => {
                    tracing::warn!(instance_id = %id, error = %e, "error during destroy_all");
                    destroyed += 1;
                }
            }
        }
        destroyed
    }
}
