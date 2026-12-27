//! Isolated-client navigation, multi-origin storage/IndexedDB carry, JS cookie
//! synchronization, and [`PersistedState`] export/import methods on [`Page`].
//!
//! Extracted into a dedicated submodule to keep `page.rs` from growing further
//! while keeping the public `Page::*` API surface unchanged.

use crate::event_loop::BrowserEventLoop;
use crate::net::HttpClient;
use crate::page::Page;
use crate::profile_store::{origin_key, PersistedState};
use crate::stealth::StealthProfile;
use std::collections::HashMap;

/// Type alias for the two-bucket (`"local"`, `"session"`) storage map carried
/// inside `DomState` across same-origin navigation iterations.
pub(crate) type StorageAreas = HashMap<String, HashMap<String, String>>;

impl Page {
    /// Navigate using a caller-provided isolated [`HttpClient`] instead of the
    /// process-wide shared session.
    pub async fn navigate_with_client(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        max_iterations: u8,
    ) -> Result<Self, deno_core::error::AnyError> {
        Self::navigate_with_client_and_state(url, profile, client, None, max_iterations).await
    }

    /// Navigate using a caller-provided isolated [`HttpClient`] and an optional
    /// [`PersistedState`].
    ///
    /// Restores persisted cookies into `client` before the initial HTTP fetch
    /// (so outgoing requests immediately carry them), and hydrates origin-matched
    /// `localStorage` and `IndexedDB` into the V8 runtime before any page scripts
    /// execute. Other origins in `initial_state` are preserved on the returned
    /// `Page` so [`Page::export_persisted_state`] merges rather than drops them.
    pub async fn navigate_with_client_and_state(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        initial_state: Option<&PersistedState>,
        max_iterations: u8,
    ) -> Result<Self, deno_core::error::AnyError> {
        let humanize = include_str!("js/humanize.js").to_string();
        Self::navigate_with_client_internal(
            url,
            profile,
            client,
            initial_state.cloned(),
            max_iterations,
            vec![humanize],
            Self::default_solvers(),
        )
        .await
    }

    /// Export live cookies (from `client`), `localStorage`, and `IndexedDB`
    /// merged with any other-origin entries preserved from initial/imported state.
    pub async fn export_persisted_state(&mut self, client: &HttpClient) -> PersistedState {
        let cookies = {
            let cookies_arc = client.cookies();
            let jar = cookies_arc.lock().await;
            jar.export_cookies()
        };

        let mut local_storage = self.persisted_origins.local_storage.clone();
        let mut indexed_db = self.persisted_origins.indexed_db.clone();

        if let Some(origin) = origin_key(&self.url) {
            let live_ls = self.event_loop.runtime_mut().get_local_storage();
            if live_ls.is_empty() {
                local_storage.remove(&origin);
            } else {
                local_storage.insert(origin.clone(), live_ls);
            }

            match self.event_loop.runtime_mut().export_indexed_db() {
                Ok(snapshot) => {
                    if has_indexed_db_databases(&snapshot) {
                        indexed_db.insert(origin, snapshot);
                    } else {
                        indexed_db.remove(&origin);
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "failed to export IndexedDB snapshot");
                }
            }
        }

        PersistedState {
            cookies,
            local_storage,
            indexed_db,
        }
    }

    /// Import a [`PersistedState`] into `client` and this live `Page`
    /// (updating cookies + `document.cookie`, `localStorage`, and `IndexedDB`
    /// for the current origin while preserving other origins).
    pub async fn import_persisted_state(
        &mut self,
        client: &HttpClient,
        state: &PersistedState,
    ) -> Result<(), deno_core::error::AnyError> {
        restore_initial_cookies(client, Some(state)).await;
        crate::js_runtime::extensions::fetch_ext::set_fetch_client(client.clone());
        sync_js_cookies_from_client(&mut self.event_loop, client, &self.url).await;

        self.persisted_origins = state.clone();

        if let Some(origin) = origin_key(&self.url) {
            let ls = state
                .local_storage
                .get(&origin)
                .cloned()
                .unwrap_or_default();
            self.event_loop.runtime_mut().set_local_storage(ls);

            let idb = state
                .indexed_db
                .get(&origin)
                .cloned()
                .unwrap_or_else(|| serde_json::json!({ "version": 1, "databases": [] }));
            self.event_loop.runtime_mut().import_indexed_db(&idb)?;
        }

        Ok(())
    }
}

/// Restore persisted cookies into `client`'s cookie jar before the initial HTTP
/// request so the origin sees them immediately.
pub(crate) async fn restore_initial_cookies(
    client: &HttpClient,
    initial_state: Option<&PersistedState>,
) {
    if let Some(state) = initial_state {
        if !state.cookies.is_empty() {
            client.cookies().lock().await.import_cookies(&state.cookies);
        }
    }
}

/// Synchronize JS-visible (`!http_only`) cookies from `client`'s cookie jar
/// into `globalThis.__jsCookies` so `document.cookie` immediately reflects
/// response `Set-Cookie` headers and persisted/imported cookies.
///
/// Uses a null-prototype object (`Object.create(null)`) so an untrusted
/// `Set-Cookie: __proto__=...` cannot interact with `Object.prototype`.
pub(crate) async fn sync_js_cookies_from_client(
    event_loop: &mut BrowserEventLoop,
    client: &HttpClient,
    url: &str,
) {
    let cookie_pairs: Vec<(String, String)> = if let Ok(parsed) = url::Url::parse(url) {
        let cookies_arc = client.cookies();
        let jar = cookies_arc.lock().await;
        jar.js_cookies_for(&parsed)
            .map(|s| {
                s.split(';')
                    .filter_map(|pair| {
                        let (k, v) = pair.split_once('=')?;
                        let k = k.trim();
                        if k.is_empty() {
                            None
                        } else {
                            Some((k.to_string(), v.trim().to_string()))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let json = serde_json::to_string(&cookie_pairs).unwrap_or_else(|_| "[]".to_string());
    let escaped = json
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let js = format!(
        "(function(){{ const m = Object.create(null); for (const [k, v] of {escaped}) m[k] = v; globalThis.__jsCookies = m; }})();"
    );
    let _ = event_loop.execute_script(&js);
}

/// Returns `true` when an IndexedDB snapshot JSON contains at least one database.
pub(crate) fn has_indexed_db_databases(snapshot: &serde_json::Value) -> bool {
    snapshot
        .get("databases")
        .and_then(|d| d.as_array())
        .is_some_and(|a| !a.is_empty())
}

/// Per-navigation multi-origin state tracker for `Page::navigate_loop_internal`.
///
/// Carries `localStorage`, `sessionStorage`, and `IndexedDB` across same-origin
/// reloads while isolating and preserving distinct origins across cross-origin
/// navigations.
pub(crate) struct NavOriginCarry {
    origin_state: PersistedState,
    current_storage: Option<StorageAreas>,
    current_indexed_db: Option<serde_json::Value>,
    prev_origin: Option<String>,
}

impl NavOriginCarry {
    /// Create a new navigation carry tracker seeded with optional initial state.
    pub(crate) fn new(initial_state: Option<PersistedState>) -> Self {
        Self {
            origin_state: initial_state.unwrap_or_default(),
            current_storage: None,
            current_indexed_db: None,
            prev_origin: None,
        }
    }

    /// Resolve the `(origin, storage, indexed_db)` snapshot to hydrate into the
    /// V8 isolate for an upcoming navigation iteration targeting `current_url`.
    pub(crate) fn prepare_iteration(
        &mut self,
        current_url: &str,
    ) -> (
        Option<String>,
        Option<StorageAreas>,
        Option<serde_json::Value>,
    ) {
        let iter_origin = origin_key(current_url);
        let carried_storage = self.current_storage.take();
        let storage_for_iter = if self.prev_origin == iter_origin && carried_storage.is_some() {
            carried_storage
        } else {
            iter_origin
                .as_ref()
                .and_then(|orig| self.origin_state.local_storage.get(orig))
                .map(|ls| {
                    let mut map = HashMap::new();
                    map.insert("local".to_string(), ls.clone());
                    map.insert("session".to_string(), HashMap::new());
                    map
                })
        };
        let carried_idb = self.current_indexed_db.take();
        let idb_for_iter = if self.prev_origin == iter_origin && carried_idb.is_some() {
            carried_idb
        } else {
            iter_origin
                .as_ref()
                .and_then(|orig| self.origin_state.indexed_db.get(orig))
                .cloned()
        };
        (iter_origin, storage_for_iter, idb_for_iter)
    }

    /// Clone the multi-origin persisted snapshot to attach to a newly built `Page`.
    pub(crate) fn snapshot_origins(&self) -> PersistedState {
        self.origin_state.clone()
    }

    /// Capture live `localStorage`, `sessionStorage`, and `IndexedDB` from `page`
    /// before dropping its isolate between navigation iterations.
    pub(crate) fn capture_page_state(&mut self, page: &mut Page, iter_origin: Option<String>) {
        let st = page.event_loop().get_storage();
        let idb = page.event_loop().runtime_mut().export_indexed_db().ok();
        if let Some(ref orig) = iter_origin {
            if let Some(ls) = st.get("local") {
                if ls.is_empty() {
                    self.origin_state.local_storage.remove(orig);
                } else {
                    self.origin_state
                        .local_storage
                        .insert(orig.clone(), ls.clone());
                }
            }
            if let Some(ref snap) = idb {
                if has_indexed_db_databases(snap) {
                    self.origin_state
                        .indexed_db
                        .insert(orig.clone(), snap.clone());
                } else {
                    self.origin_state.indexed_db.remove(orig);
                }
            }
        }
        self.current_storage = Some(st);
        self.current_indexed_db = idb;
        self.prev_origin = iter_origin;
    }
}
