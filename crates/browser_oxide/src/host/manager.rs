//! Multi-instance browser scheduler with strict per-instance V8, proxy, and
//! state isolation.
//!
//! Each running instance managed by [`InstanceManager`] owns:
//! - Its own dedicated OS thread (64 MB stack matching `.cargo/config.toml`)
//!   running a single-threaded Tokio runtime + [`tokio::task::LocalSet`].
//! - Its own isolated [`crate::net::HttpClient`] (private cookie jar, private
//!   connection pools, and explicit per-instance [`crate::net::proxy::ProxyConfig`]).
//! - Its own [`StealthProfile`], optionally calibrated against its proxy exit IP
//!   via [`crate::net::geo_probe`] before any navigation runs.
//! - Optional binding to a [`ProfileStorageBackend`] profile ID so cookies,
//!   `localStorage`, and `IndexedDB` load automatically on launch and persist
//!   back on save or destroy.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;

use chrono::Utc;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use crate::host::{HostError, PageSnapshot};
use crate::net::geo_probe::{self, GeoInfo, GeoProbeConfig};
use crate::net::proxy::ProxyConfig;
use crate::net::HttpClient;
use crate::profile_store::{
    FsProfileStore, PersistedState, ProfileStorageBackend, ProfileStoreError,
};
use crate::stealth::generator::{FingerprintGenerator, GeneratorConstraints};
use crate::stealth::StealthProfile;

/// Stack size (64 MiB) for every dedicated V8 instance thread, matching
/// `.cargo/config.toml` (`RUST_MIN_STACK`) and Chrome's renderer budget so
/// V8's stack guard triggers cleanly before C-stack exhaustion.
pub const V8_THREAD_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Request payload for launching a new isolated browser instance via
/// [`InstanceManager::create_instance`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateInstanceRequest {
    /// Optional caller-chosen instance ID (`[A-Za-z0-9_-]{1,128}`). When
    /// omitted, a unique random ID is generated.
    #[serde(default)]
    pub instance_id: Option<String>,
    /// Bind to an existing profile in the manager's [`ProfileStorageBackend`].
    #[serde(default)]
    pub profile_id: Option<String>,
    /// Inline [`StealthProfile`] used when `profile_id` is `None`.
    #[serde(default)]
    pub profile: Option<StealthProfile>,
    /// Bayesian fingerprint generator constraints used when both `profile_id`
    /// and `profile` are `None`.
    #[serde(default)]
    pub generate: Option<GeneratorConstraints>,
    /// Explicit per-instance outbound proxy (`http://`, `https://`,
    /// `socks5://`, `socks5h://`). Overrides `ProfileConfig.proxy` and
    /// `StealthProfile.proxy`.
    #[serde(default)]
    pub proxy: Option<String>,
    /// Override exit-IP geolocation auto-calibration on launch. When `None`,
    /// inherits `ProfileConfig.auto_calibrate_geo` (or `false` for ephemeral
    /// instances).
    #[serde(default)]
    pub auto_calibrate_geo: Option<bool>,
    /// Per-instance [`GeoProbeConfig`] overriding the manager's default.
    #[serde(default)]
    pub geo_probe: Option<GeoProbeConfig>,
    /// Optional initial [`PersistedState`] for ephemeral instances (or to
    /// override the stored state on launch).
    #[serde(default)]
    pub initial_state: Option<PersistedState>,
}

/// Read-only status snapshot of a running browser instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceInfo {
    pub instance_id: String,
    pub profile_id: Option<String>,
    /// Credential-redacted outbound proxy URL (e.g. `socks5://***@host:1080`),
    /// or `None` when connecting directly.
    pub proxy: Option<String>,
    /// Observed exit-IP geolocation if auto-calibration ran at launch.
    pub geo: Option<GeoInfo>,
    /// Effective IANA timezone applied to this instance.
    pub timezone: String,
    /// Effective primary browser language (`navigator.language`).
    pub language: String,
    /// Effective ordered language list (`navigator.languages` / `Accept-Language`).
    pub languages: Vec<String>,
    /// Effective User-Agent string.
    pub user_agent: String,
    /// URL of the most recently navigated page, if any.
    pub current_url: Option<String>,
    /// Verdict of the most recently navigated page, if any.
    pub verdict: Option<String>,
    /// RFC 3339 UTC timestamp when this instance was launched.
    pub created_at: String,
}

enum InstanceCmd {
    Navigate {
        url: String,
        max_iter: u8,
        reply: oneshot::Sender<Result<PageSnapshot, HostError>>,
    },
    Evaluate {
        js: String,
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    Content {
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    QueryText {
        selector: String,
        reply: oneshot::Sender<Result<Option<String>, HostError>>,
    },
    ExportState {
        reply: oneshot::Sender<Result<PersistedState, HostError>>,
    },
    ImportState {
        state: PersistedState,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    Shutdown,
}

/// `Send + Sync` handle to a single isolated browser instance backed by a
/// dedicated V8 OS thread.
pub struct InstanceHandle {
    instance_id: String,
    profile_id: Option<String>,
    info: Arc<RwLock<InstanceInfo>>,
    tx: mpsc::UnboundedSender<InstanceCmd>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for InstanceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceHandle")
            .field("instance_id", &self.instance_id)
            .field("profile_id", &self.profile_id)
            .finish()
    }
}

impl InstanceHandle {
    /// Return this instance's unique identifier.
    pub fn id(&self) -> &str {
        &self.instance_id
    }

    /// Return the bound profile ID, if any.
    pub fn profile_id(&self) -> Option<&str> {
        self.profile_id.as_deref()
    }

    /// Return a current snapshot of this instance's metadata and last navigation.
    pub fn info(&self) -> InstanceInfo {
        self.info.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Navigate this instance's isolated browser to `url`.
    pub async fn navigate(&self, url: &str, max_iter: u8) -> Result<PageSnapshot, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Navigate {
                url: url.to_string(),
                max_iter,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JavaScript against the instance's active page.
    pub async fn evaluate(&self, js: &str) -> Result<String, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Evaluate {
                js: js.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Return the serialized HTML content of the instance's active page.
    pub async fn content(&self) -> Result<String, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Content { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Query `document.querySelector(selector)?.textContent` on the active page.
    pub async fn query_text(&self, selector: &str) -> Result<Option<String>, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::QueryText {
                selector: selector.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Export the instance's live cookies, `localStorage`, and `IndexedDB`.
    pub async fn export_state(&self) -> Result<PersistedState, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::ExportState { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Import cookies, `localStorage`, and `IndexedDB` into this instance.
    pub async fn import_state(&self, state: PersistedState) -> Result<(), HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::ImportState { state, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Signal the instance's V8 thread to shut down and join it asynchronously
    /// without blocking a Tokio worker thread.
    async fn shutdown_and_join(&self) {
        let _ = self.tx.send(InstanceCmd::Shutdown);
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }
    }
}

impl Drop for InstanceHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(InstanceCmd::Shutdown);
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

struct ManagerState {
    instances: HashMap<String, Arc<InstanceHandle>>,
    /// Instance IDs currently being provisioned (e.g. awaiting geo probe) so
    /// concurrent `create_instance` calls cannot breach `max_instances` or
    /// collide on the same ID.
    pending: HashSet<String>,
}

struct ManagerInner {
    max_instances: usize,
    profile_store: Option<Arc<dyn ProfileStorageBackend>>,
    default_geo_probe: Option<GeoProbeConfig>,
    state: RwLock<ManagerState>,
}

/// RAII reservation removing an instance ID from `pending` if provisioning
/// fails or the future is dropped/cancelled mid-await.
struct PendingSlotGuard {
    inner: Arc<ManagerInner>,
    instance_id: Option<String>,
}

impl PendingSlotGuard {
    fn commit(mut self, handle: Arc<InstanceHandle>) -> InstanceInfo {
        let id = self.instance_id.take().expect("slot already committed");
        let info = handle.info();
        let mut guard = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
        guard.pending.remove(&id);
        guard.instances.insert(id, handle);
        info
    }
}

impl Drop for PendingSlotGuard {
    fn drop(&mut self) {
        if let Some(id) = self.instance_id.take() {
            let mut guard = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            guard.pending.remove(&id);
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

        // Atomically check capacity + uniqueness and reserve a pending slot.
        let slot = {
            let mut guard = self.inner.state.write().unwrap_or_else(|e| e.into_inner());
            if guard.instances.contains_key(&instance_id) || guard.pending.contains(&instance_id) {
                return Err(HostError::InstanceAlreadyExists(instance_id));
            }
            if guard.instances.len() + guard.pending.len() >= self.inner.max_instances {
                return Err(HostError::MaxInstancesReached(self.inner.max_instances));
            }
            guard.pending.insert(instance_id.clone());
            PendingSlotGuard {
                inner: self.inner.clone(),
                instance_id: Some(instance_id.clone()),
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

        // Build isolated HttpClient for probing (and reuse directly if no calibration).
        let probe_client = HttpClient::with_proxy_config(&profile, proxy_cfg.clone())
            .map_err(|e| HostError::Proxy(format!("failed to build isolated HttpClient: {e}")))?;

        // Step 3: Optional exit-IP geolocation probe & locale/timezone calibration.
        let should_calibrate = req.auto_calibrate_geo.unwrap_or(default_auto_cal);
        let has_probe_trigger = proxy_cfg.is_some()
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
            let calibrated_client = HttpClient::with_proxy_config(&profile, proxy_cfg)
                .map_err(|e| HostError::Proxy(format!("failed to rebuild HttpClient: {e}")))?;
            (Some(geo), calibrated_client)
        } else {
            (None, probe_client)
        };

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

        // Seed the isolated client's cookie jar immediately so pre-navigation
        // export_state() and first-navigation requests carry restored cookies.
        if !initial_state.cookies.is_empty() {
            let cookies_arc = instance_client.cookies();
            let mut jar = cookies_arc.lock().await;
            jar.import_cookies(&initial_state.cookies);
        }

        // Step 5: Build InstanceInfo and spawn dedicated 64 MB V8 OS thread.
        let initial_info = InstanceInfo {
            instance_id: instance_id.clone(),
            profile_id: bound_profile_id.clone(),
            proxy: redacted_proxy,
            geo: geo_info,
            timezone: profile.timezone.clone(),
            language: profile.language.clone(),
            languages: profile.languages.clone(),
            user_agent: profile.user_agent.clone(),
            current_url: None,
            verdict: None,
            created_at: Utc::now().to_rfc3339(),
        };
        let info_lock = Arc::new(RwLock::new(initial_info));
        let (tx, rx) = mpsc::unbounded_channel();

        let thread_name = format!("bo-inst-{}", &instance_id[..instance_id.len().min(16)]);
        let thread_info = info_lock.clone();
        let thread = std::thread::Builder::new()
            .name(thread_name)
            .stack_size(V8_THREAD_STACK_SIZE)
            .spawn(move || {
                instance_thread_loop(profile, instance_client, initial_state, thread_info, rx);
            })
            .map_err(|e| HostError::Engine(format!("failed to spawn instance thread: {e}")))?;

        let handle = Arc::new(InstanceHandle {
            instance_id,
            profile_id: bound_profile_id,
            info: info_lock,
            tx,
            thread: Mutex::new(Some(thread)),
        });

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

    fn require_instance(&self, instance_id: &str) -> Result<Arc<InstanceHandle>, HostError> {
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
        self.require_instance(instance_id)?
            .navigate(url, max_iter)
            .await
    }

    /// Evaluate JavaScript in `instance_id`.
    pub async fn evaluate(&self, instance_id: &str, js: &str) -> Result<String, HostError> {
        self.require_instance(instance_id)?.evaluate(js).await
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

    /// Destroy a running instance, optionally persisting its state back to its
    /// bound profile store first, and join its dedicated V8 OS thread.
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

        let mut persist_err: Option<HostError> = None;
        if persist_state {
            if let (Some(profile_id), Some(store)) = (
                handle.profile_id().map(str::to_owned),
                self.inner.profile_store.clone(),
            ) {
                match handle.export_state().await {
                    Ok(state) => {
                        let save_res = tokio::task::spawn_blocking(move || {
                            store.save_state(&profile_id, &state)
                        })
                        .await;
                        match save_res {
                            Ok(Ok(())) => {}
                            Ok(Err(e)) => persist_err = Some(map_store_err(e)),
                            Err(e) => {
                                persist_err = Some(HostError::ProfileStore(format!(
                                    "store task join error: {e}"
                                )));
                            }
                        }
                    }
                    Err(e) => persist_err = Some(e),
                }
            }
        }

        // Always terminate and join the V8 thread even if persistence failed.
        handle.shutdown_and_join().await;

        if let Some(err) = persist_err {
            return Err(err);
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

/// Main event loop for a single isolated browser instance OS thread.
fn instance_thread_loop(
    profile: StealthProfile,
    client: HttpClient,
    mut cached_state: PersistedState,
    info: Arc<RwLock<InstanceInfo>>,
    mut rx: mpsc::UnboundedReceiver<InstanceCmd>,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build instance Tokio runtime");
    let local = tokio::task::LocalSet::new();

    // Heap-box the outer loop future AND inner Page::navigate future so debug-
    // build async state machines never push SP past V8's ~984 KB central-stack
    // guard before JsRuntime::new() initializes the isolate.
    local.block_on(
        &rt,
        Box::pin(async move {
            let mut current: Option<crate::Page> = None;

            while let Some(cmd) = rx.recv().await {
                match cmd {
                    InstanceCmd::Shutdown => {
                        // Explicitly drop the Page inside the V8 thread before exit.
                        drop(current.take());
                        break;
                    }
                    InstanceCmd::Navigate {
                        url,
                        max_iter,
                        reply,
                    } => {
                        // Capture the complete multi-origin state (including any
                        // localStorage.clear() or IndexedDB deletions) before
                        // dropping the previous V8 isolate.
                        if let Some(mut prev) = current.take() {
                            cached_state = Box::pin(prev.export_persisted_state(&client)).await;
                            drop(prev);
                        }

                        let res = match Box::pin(crate::Page::navigate_with_client_and_state(
                            &url,
                            profile.clone(),
                            client.clone(),
                            Some(&cached_state),
                            max_iter,
                        ))
                        .await
                        {
                            Ok(mut page) => {
                                let verdict = page.challenge_verdict();
                                let snap = PageSnapshot {
                                    url: page.url().to_string(),
                                    title: page.title(),
                                    html: page.content(),
                                    text: page.text_content(),
                                    verdict: verdict.as_str().to_string(),
                                    is_challenge: verdict.is_challenge(),
                                };
                                {
                                    let mut meta = info.write().unwrap_or_else(|e| e.into_inner());
                                    meta.current_url = Some(snap.url.clone());
                                    meta.verdict = Some(snap.verdict.clone());
                                }
                                current = Some(page);
                                Ok(snap)
                            }
                            Err(e) => Err(HostError::Engine(e.to_string())),
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::Evaluate { js, reply } => {
                        let res = match current.as_mut() {
                            Some(page) => page
                                .evaluate(&js)
                                .map_err(|e| HostError::Engine(e.to_string())),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::Content { reply } => {
                        let res = match current.as_mut() {
                            Some(page) => Ok(page.content()),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::QueryText { selector, reply } => {
                        let res = match current.as_mut() {
                            Some(page) => Ok(page.text_of(&selector)),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    InstanceCmd::ExportState { reply } => {
                        if let Some(page) = current.as_mut() {
                            cached_state = Box::pin(page.export_persisted_state(&client)).await;
                        } else {
                            let cookies_arc = client.cookies();
                            let jar = cookies_arc.lock().await;
                            cached_state.cookies = jar.export_cookies();
                        }
                        let _ = reply.send(Ok(cached_state.clone()));
                    }
                    InstanceCmd::ImportState { state, reply } => {
                        let res = if let Some(page) = current.as_mut() {
                            let mut merged = Box::pin(page.export_persisted_state(&client)).await;
                            merged.cookies.extend(state.cookies);
                            for (origin, kv) in state.local_storage {
                                if kv.is_empty() {
                                    merged.local_storage.remove(&origin);
                                } else {
                                    merged.local_storage.insert(origin, kv);
                                }
                            }
                            for (origin, snap) in state.indexed_db {
                                merged.indexed_db.insert(origin, snap);
                            }
                            match Box::pin(page.import_persisted_state(&client, &merged)).await {
                                Ok(()) => {
                                    cached_state =
                                        Box::pin(page.export_persisted_state(&client)).await;
                                    Ok(())
                                }
                                Err(e) => Err(HostError::Engine(e.to_string())),
                            }
                        } else {
                            {
                                let cookies_arc = client.cookies();
                                let mut jar = cookies_arc.lock().await;
                                jar.import_cookies(&state.cookies);
                                cached_state.cookies = jar.export_cookies();
                            }
                            for (origin, kv) in state.local_storage {
                                if kv.is_empty() {
                                    cached_state.local_storage.remove(&origin);
                                } else {
                                    cached_state.local_storage.insert(origin, kv);
                                }
                            }
                            for (origin, snap) in state.indexed_db {
                                cached_state.indexed_db.insert(origin, snap);
                            }
                            Ok(())
                        };
                        let _ = reply.send(res);
                    }
                }
            }
        }),
    );
}

fn validate_instance_id(id: &str) -> Result<(), HostError> {
    if id.is_empty() || id.len() > 128 {
        return Err(HostError::InvalidConfig(
            "instance_id must be 1..=128 characters".into(),
        ));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(HostError::InvalidConfig(format!(
            "instance_id {id:?} may only contain ASCII letters, digits, '-', and '_'"
        )));
    }
    Ok(())
}

fn generate_instance_id() -> String {
    let mut rng = rand::rng();
    let hi: u64 = rng.random();
    format!("inst-{hi:016x}")
}

fn map_store_err(err: ProfileStoreError) -> HostError {
    match err {
        ProfileStoreError::NotFound(id) => HostError::ProfileNotFound(id),
        ProfileStoreError::InvalidProfileId(msg) | ProfileStoreError::InvalidConfig(msg) => {
            HostError::InvalidConfig(msg)
        }
        ProfileStoreError::InvalidFingerprint(errs) => HostError::InvalidConfig(errs.join("; ")),
        other => HostError::ProfileStore(other.to_string()),
    }
}
