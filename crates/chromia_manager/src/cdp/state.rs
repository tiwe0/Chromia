//! Per-WebSocket CDP connection state, flat-session registry, event fan-in,
//! and RAII teardown destroying owned ephemeral browser instances on disconnect.

use crate::AppState;
use crate::cdp::protocol::{CdpEventMsg, encode_target_id};
use chromia::cdp::CdpEventOut;
use chromia::host::TabHandle;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;

/// Maximum captured document response bodies retained per CDP session for
/// `Network.getResponseBody` lookups.
const MAX_SESSION_CAPTURED_BODIES: usize = 32;

/// Maximum size in bytes stored for a single cached document body (2 MiB).
const MAX_SESSION_BODY_BYTES: usize = 2 * 1024 * 1024;

/// How a CDP WebSocket connection is scoped.
#[derive(Debug, Clone)]
pub enum CdpConnMode {
    /// Browser-level multiplexed WebSocket (`/devtools/browser[/{id}]`).
    Browser,
    /// Browserbase-style per-instance WebSocket (`/cdp/instances/{id}`),
    /// exposing that existing instance as the default browser context without
    /// destroying it on disconnect.
    Instance { instance_id: String },
    /// Direct page-level WebSocket (`/devtools/page/{target_id}`), routing
    /// unprefixed commands directly to that tab.
    Page { instance_id: String, tab_id: String },
}

/// Cached document body for `Network.getResponseBody`.
#[derive(Debug, Clone)]
pub struct CachedResponseBody {
    pub request_id: String,
    pub body: String,
    pub base64_encoded: bool,
}

/// FIFO outbound item sent to the WebSocket writer loop.
///
/// Using an explicit [`Self::CloseAfterFlush`] sentinel guarantees that
/// `Browser.close`'s JSON-RPC reply is always written to the socket BEFORE
/// the WebSocket `Close` frame.
#[derive(Debug)]
pub enum OutboundMsg {
    Text(String),
    CloseAfterFlush,
}

/// Async tab event pushed by Layer 1 (`TabHandle`) tagged with the owning
/// session key so `ws_loop` can emit CDP events with the right `sessionId`.
#[derive(Debug)]
pub struct RoutedTabEvent {
    pub session_key: String,
    pub event: CdpEventOut,
}

/// Per-session ordered lifecycle/setup job dispatched strictly FIFO so
/// pipelined `Page.enable` -> `Runtime.enable` -> `addScriptToEvaluateOnNewDocument`
/// -> `createIsolatedWorld` -> `Page.navigate` commands never reorder.
pub struct LifecycleJob {
    pub id: u64,
    pub wire_session_id: Option<String>,
    pub method: String,
    pub params: Value,
}

/// Mutable per-session domain enablement, frame metadata, and caches.
#[derive(Debug)]
pub struct SessionFlags {
    pub page_enabled: bool,
    pub runtime_enabled: bool,
    pub dom_enabled: bool,
    pub network_enabled: bool,
    pub lifecycle_events_enabled: bool,
    pub auto_attach: bool,
    pub current_url: String,
    pub current_title: String,
    pub current_loader_id: String,
    pub pending_nav_loader_id: Option<String>,
    pub loader_seq: u64,
    pub announced_contexts: HashSet<i64>,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub extra_headers: HashMap<String, String>,
    pub user_agent_override: Option<String>,
    pub cache_disabled: bool,
    pub captured_bodies: VecDeque<CachedResponseBody>,
}

impl SessionFlags {
    fn new(url: String, title: String) -> Self {
        Self {
            page_enabled: false,
            runtime_enabled: false,
            dom_enabled: false,
            network_enabled: false,
            lifecycle_events_enabled: false,
            auto_attach: false,
            current_url: if url.is_empty() {
                "about:blank".to_string()
            } else {
                url
            },
            current_title: title,
            current_loader_id: "loader-0".to_string(),
            pending_nav_loader_id: None,
            loader_seq: 0,
            announced_contexts: HashSet::new(),
            viewport_width: 1280,
            viewport_height: 720,
            extra_headers: HashMap::new(),
            user_agent_override: None,
            cache_disabled: false,
            captured_bodies: VecDeque::new(),
        }
    }

    pub fn next_loader_id(&mut self) -> String {
        self.loader_seq += 1;
        format!("loader-{}", self.loader_seq)
    }

    pub fn record_body(&mut self, request_id: String, body: String, base64_encoded: bool) {
        if body.len() > MAX_SESSION_BODY_BYTES {
            return;
        }
        if self.captured_bodies.len() >= MAX_SESSION_CAPTURED_BODIES {
            self.captured_bodies.pop_front();
        }
        self.captured_bodies.push_back(CachedResponseBody {
            request_id,
            body,
            base64_encoded,
        });
    }

    pub fn find_body(&self, request_id: &str) -> Option<(String, bool)> {
        self.captured_bodies
            .iter()
            .rev()
            .find(|b| b.request_id == request_id)
            .map(|b| (b.body.clone(), b.base64_encoded))
    }
}

/// Live state for one attached CDP page session.
pub struct SessionState {
    /// Internal unique key (always non-empty).
    pub session_key: String,
    /// Flat `sessionId` placed on wire replies/events (`None` in `/devtools/page/{id}` mode).
    pub wire_session_id: Option<String>,
    pub target_id: String,
    pub instance_id: String,
    pub tab_id: String,
    pub browser_context_id: String,
    pub tab: Arc<TabHandle>,
    pub flags: RwLock<SessionFlags>,
    pub lifecycle_tx: mpsc::UnboundedSender<LifecycleJob>,
    lifecycle_worker: StdMutex<Option<JoinHandle<()>>>,
    event_forwarder: StdMutex<Option<JoinHandle<()>>>,
}

impl SessionState {
    /// Builds Chrome's `Target.TargetInfo` payload for this session's page target.
    pub fn target_info_json(&self, attached: bool) -> Value {
        let (url, title) = {
            let g = self.flags.read().unwrap_or_else(|e| e.into_inner());
            (g.current_url.clone(), g.current_title.clone())
        };
        json!({
            "targetId": self.target_id,
            "type": "page",
            "title": title,
            "url": url,
            "attached": attached,
            "canAccessOpener": false,
            "browserContextId": self.browser_context_id,
        })
    }

    pub fn current_loader_id(&self) -> String {
        self.flags
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .current_loader_id
            .clone()
    }

    pub fn current_url(&self) -> String {
        self.flags
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .current_url
            .clone()
    }

    pub fn next_loader_id(&self) -> String {
        self.flags
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .next_loader_id()
    }

    pub async fn stop_workers(&self, clear_tab_sink: bool) {
        if let Some(h) = self
            .event_forwarder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
        if let Some(h) = self
            .lifecycle_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
        if clear_tab_sink {
            let _ = self.tab.set_cdp_event_sink(None);
        }
    }
}

/// Metadata tracked for a CDP `BrowserContext` mapped to a Chromia instance.
#[derive(Debug, Clone)]
pub struct ContextEntry {
    pub instance_id: String,
    /// The initial `"tab-1"` created by `InstanceManager::create_instance`
    /// held unclaimed until the first `Target.createTarget` in this context so
    /// newly created browser contexts start empty (matching Chrome).
    pub unclaimed_initial_tab: Option<String>,
    pub is_default: bool,
}

struct ConnInner {
    auto_attach: bool,
    wait_for_debugger_on_start: bool,
    discover_targets: bool,
    default_instance_id: Option<String>,
    contexts: HashMap<String, ContextEntry>,
    owned_instances: HashSet<String>,
    sessions: HashMap<String, Arc<SessionState>>,
    direct_session: Option<Arc<SessionState>>,
    target_sessions: HashMap<String, HashSet<String>>,
    session_seq: u64,
}

/// Shared state for one active CDP WebSocket connection.
pub struct CdpConnState {
    pub app: AppState,
    pub mode: CdpConnMode,
    pub out_tx: mpsc::UnboundedSender<OutboundMsg>,
    tab_event_tx: mpsc::UnboundedSender<RoutedTabEvent>,
    inner: RwLock<ConnInner>,
    /// Prevents racing double-creation of the lazy default browser context.
    pub default_context_lock: Mutex<()>,
}

impl CdpConnState {
    pub fn new(
        app: AppState,
        mode: CdpConnMode,
        out_tx: mpsc::UnboundedSender<OutboundMsg>,
        tab_event_tx: mpsc::UnboundedSender<RoutedTabEvent>,
    ) -> Arc<Self> {
        let default_instance_id = match &mode {
            CdpConnMode::Instance { instance_id } => Some(instance_id.clone()),
            CdpConnMode::Page { instance_id, .. } => Some(instance_id.clone()),
            CdpConnMode::Browser => None,
        };
        Arc::new(Self {
            app,
            mode,
            out_tx,
            tab_event_tx,
            inner: RwLock::new(ConnInner {
                auto_attach: false,
                wait_for_debugger_on_start: false,
                discover_targets: false,
                default_instance_id,
                contexts: HashMap::new(),
                owned_instances: HashSet::new(),
                sessions: HashMap::new(),
                direct_session: None,
                target_sessions: HashMap::new(),
                session_seq: 0,
            }),
            default_context_lock: Mutex::new(()),
        })
    }

    pub fn send_raw(&self, payload: String) {
        let _ = self.out_tx.send(OutboundMsg::Text(payload));
    }

    pub fn send_event(&self, event: CdpEventMsg) {
        let _ = self.out_tx.send(OutboundMsg::Text(event.to_json_string()));
    }

    /// Enqueues a graceful WebSocket close strictly after all prior queued
    /// replies and events (used by `Browser.close`).
    pub fn send_close_after_flush(&self) {
        let _ = self.out_tx.send(OutboundMsg::CloseAfterFlush);
    }

    pub fn auto_attach_settings(&self) -> (bool, bool) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        (g.auto_attach, g.wait_for_debugger_on_start)
    }

    pub fn set_auto_attach_settings(&self, auto_attach: bool, wait_for_debugger_on_start: bool) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        g.auto_attach = auto_attach;
        g.wait_for_debugger_on_start = wait_for_debugger_on_start;
    }

    pub fn discover_targets(&self) -> bool {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .discover_targets
    }

    pub fn set_discover_targets(&self, discover: bool) {
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .discover_targets = discover;
    }

    pub fn default_instance_id(&self) -> Option<String> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .default_instance_id
            .clone()
    }

    pub fn set_default_instance(
        &self,
        instance_id: String,
        unclaimed_initial_tab: Option<String>,
        owned: bool,
    ) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        g.default_instance_id = Some(instance_id.clone());
        g.contexts.insert(
            instance_id.clone(),
            ContextEntry {
                instance_id: instance_id.clone(),
                unclaimed_initial_tab,
                is_default: true,
            },
        );
        if owned {
            g.owned_instances.insert(instance_id.clone());
            self.app.mark_cdp_private_instance(&instance_id);
        }
    }

    pub fn register_context(&self, instance_id: String, unclaimed_initial_tab: Option<String>) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        g.contexts.insert(
            instance_id.clone(),
            ContextEntry {
                instance_id: instance_id.clone(),
                unclaimed_initial_tab,
                is_default: false,
            },
        );
        g.owned_instances.insert(instance_id.clone());
        self.app.mark_cdp_private_instance(&instance_id);
    }

    pub fn non_default_context_ids(&self) -> Vec<String> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let mut ids: Vec<String> = g
            .contexts
            .values()
            .filter(|c| !c.is_default)
            .map(|c| c.instance_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn claim_initial_tab(&self, instance_id: &str) -> Option<String> {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        g.contexts
            .get_mut(instance_id)
            .and_then(|c| c.unclaimed_initial_tab.take())
    }

    pub fn is_unclaimed_tab(&self, instance_id: &str, tab_id: &str) -> bool {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.contexts
            .get(instance_id)
            .and_then(|c| c.unclaimed_initial_tab.as_deref())
            == Some(tab_id)
    }

    pub fn take_context(&self, browser_context_id: &str) -> Option<ContextEntry> {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let entry = g.contexts.remove(browser_context_id);
        if entry.is_some() {
            g.owned_instances.remove(browser_context_id);
            if g.default_instance_id.as_deref() == Some(browser_context_id) {
                g.default_instance_id = None;
            }
            self.app.unmark_cdp_private_instance(browser_context_id);
        }
        entry
    }

    pub fn is_owned_context(&self, instance_id: &str) -> bool {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.contexts.contains_key(instance_id) || g.owned_instances.contains(instance_id)
    }

    /// Returns `true` if `instance_id` is accessible to this CDP connection
    /// (prevents cross-tenant access to another WS connection's private
    /// `Target.createBrowserContext` instances).
    pub fn is_instance_accessible(&self, instance_id: &str) -> bool {
        match &self.mode {
            CdpConnMode::Instance { instance_id: bound } => {
                instance_id == bound || self.is_owned_context(instance_id)
            }
            CdpConnMode::Page {
                instance_id: bound, ..
            } => instance_id == bound,
            CdpConnMode::Browser => {
                self.is_owned_context(instance_id) || !self.app.is_cdp_private_instance(instance_id)
            }
        }
    }

    pub fn get_session(&self, session_id: Option<&str>) -> Option<Arc<SessionState>> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        match session_id {
            Some(sid) => g.sessions.get(sid).cloned(),
            None => g.direct_session.clone(),
        }
    }

    pub fn get_session_by_key(&self, key: &str) -> Option<Arc<SessionState>> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = g.sessions.get(key) {
            return Some(Arc::clone(s));
        }
        g.direct_session
            .as_ref()
            .filter(|s| s.session_key == key)
            .cloned()
    }

    pub fn has_session_for_target(&self, target_id: &str) -> bool {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.target_sessions
            .get(target_id)
            .is_some_and(|set| !set.is_empty())
    }

    pub fn session_keys_for_target(&self, target_id: &str) -> Vec<String> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.target_sessions
            .get(target_id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn session_keys_for_instance(&self, instance_id: &str) -> Vec<String> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.sessions
            .values()
            .filter(|s| s.instance_id == instance_id)
            .map(|s| s.session_key.clone())
            .collect()
    }

    /// Atomically attaches a new CDP session for `target_id` only if no session
    /// is currently attached to that target on this connection (prevents races
    /// between concurrent `Target.setAutoAttach` and `Target.createTarget`
    /// without ever overwriting an existing tab event sink).
    pub fn attach_session_if_absent(
        self: &Arc<Self>,
        instance_id: String,
        tab_id: String,
        browser_context_id: String,
        tab: Arc<TabHandle>,
    ) -> (Arc<SessionState>, bool) {
        self.attach_session_inner(instance_id, tab_id, browser_context_id, tab, false, true)
    }

    /// Creates and registers a new CDP session attached to `tab`, wiring its
    /// `CdpEventOut` forwarder and ordered lifecycle job worker.
    pub fn attach_session(
        self: &Arc<Self>,
        instance_id: String,
        tab_id: String,
        browser_context_id: String,
        tab: Arc<TabHandle>,
        is_direct_page_ws: bool,
    ) -> Arc<SessionState> {
        self.attach_session_inner(
            instance_id,
            tab_id,
            browser_context_id,
            tab,
            is_direct_page_ws,
            false,
        )
        .0
    }

    fn attach_session_inner(
        self: &Arc<Self>,
        instance_id: String,
        tab_id: String,
        browser_context_id: String,
        tab: Arc<TabHandle>,
        is_direct_page_ws: bool,
        only_if_absent: bool,
    ) -> (Arc<SessionState>, bool) {
        let target_id = encode_target_id(&instance_id, &tab_id);
        let tab_info = tab.info(false);
        let url = tab_info.url.unwrap_or_else(|| "about:blank".to_string());
        let title = tab_info.title.unwrap_or_default();

        let (lifecycle_tx, mut lifecycle_rx) = mpsc::unbounded_channel::<LifecycleJob>();
        let (tab_ev_tx, mut tab_ev_rx) = mpsc::unbounded_channel::<CdpEventOut>();

        let session = {
            let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
            if only_if_absent
                && let Some(existing_key) = g
                    .target_sessions
                    .get(&target_id)
                    .and_then(|set| set.iter().next())
                && let Some(existing) = g.sessions.get(existing_key)
            {
                return (Arc::clone(existing), false);
            }
            g.session_seq += 1;
            let session_key = format!("session-{}", g.session_seq);
            let wire_session_id = (!is_direct_page_ws).then(|| session_key.clone());

            let sess = Arc::new(SessionState {
                session_key: session_key.clone(),
                wire_session_id,
                target_id: target_id.clone(),
                instance_id,
                tab_id,
                browser_context_id,
                tab: Arc::clone(&tab),
                flags: RwLock::new(SessionFlags::new(url, title)),
                lifecycle_tx,
                lifecycle_worker: StdMutex::new(None),
                event_forwarder: StdMutex::new(None),
            });

            g.sessions.insert(session_key.clone(), Arc::clone(&sess));
            if is_direct_page_ws {
                g.direct_session = Some(Arc::clone(&sess));
            }
            g.target_sessions
                .entry(target_id)
                .or_default()
                .insert(session_key);
            sess
        };

        let _ = tab.set_cdp_event_sink(Some(tab_ev_tx));

        let forward_key = session.session_key.clone();
        let router_tx = self.tab_event_tx.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(ev) = tab_ev_rx.recv().await {
                if router_tx
                    .send(RoutedTabEvent {
                        session_key: forward_key.clone(),
                        event: ev,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        *session
            .event_forwarder
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(forwarder);

        let conn_for_worker = Arc::clone(self);
        let sess_for_worker = Arc::clone(&session);
        let worker = tokio::spawn(async move {
            while let Some(job) = lifecycle_rx.recv().await {
                let reply = crate::cdp::page_domains::run_lifecycle_job(
                    &conn_for_worker,
                    &sess_for_worker,
                    job,
                )
                .await;
                conn_for_worker.send_raw(reply.to_json_string());
            }
        });
        *session
            .lifecycle_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(worker);

        (session, true)
    }

    /// Detaches one session by key, aborting its background tasks and clearing
    /// the underlying tab's CDP event sink if no sibling session remains.
    pub async fn detach_session(&self, session_key: &str) -> Option<Arc<SessionState>> {
        let (removed, clear_sink) = {
            let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let removed = g.sessions.remove(session_key);
            if let Some(ref s) = removed {
                if g.direct_session
                    .as_ref()
                    .is_some_and(|ds| ds.session_key == session_key)
                {
                    g.direct_session = None;
                }
                let remaining = match g.target_sessions.get_mut(&s.target_id) {
                    Some(set) => {
                        set.remove(session_key);
                        let empty = set.is_empty();
                        if empty {
                            g.target_sessions.remove(&s.target_id);
                        }
                        !empty
                    }
                    None => false,
                };
                (removed, !remaining)
            } else {
                (None, false)
            }
        };

        if let Some(ref sess) = removed {
            sess.stop_workers(clear_sink).await;
        }
        removed
    }

    /// Cleans up all sessions and destroys every ephemeral browser instance
    /// owned by this WebSocket connection (never destroys externally managed
    /// instances such as `/cdp/instances/{id}`).
    pub async fn cleanup_on_disconnect(&self) {
        let (sessions, owned_instances): (Vec<Arc<SessionState>>, Vec<String>) = {
            let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
            g.direct_session = None;
            g.target_sessions.clear();
            let sessions = g.sessions.drain().map(|(_, s)| s).collect();
            let owned: Vec<String> = g.owned_instances.drain().collect();
            g.contexts.clear();
            (sessions, owned)
        };

        for sess in sessions {
            sess.stop_workers(true).await;
        }

        for inst_id in owned_instances {
            self.app.unmark_cdp_private_instance(&inst_id);
            let _ = self.app.instances.destroy_instance(&inst_id, false).await;
        }
    }
}
