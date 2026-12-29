//! Isolated-client navigation, multi-origin storage/IndexedDB carry, JS cookie
//! synchronization, and [`PersistedState`] export/import methods on [`Page`].
//!
//! Extracted into a dedicated submodule to keep `page.rs` from growing further
//! while keeping the public `Page::*` API surface unchanged.

use crate::event_loop::BrowserEventLoop;
use crate::net::HttpClient;
use crate::page::Page;
use crate::profile_store::{PersistedState, origin_key};
use crate::stealth::StealthProfile;
use crate::tab_context::TabContextBinding;
use std::collections::HashMap;

/// Type alias for the two-bucket (`"local"`, `"session"`) storage map carried
/// inside `DomState` across same-origin navigation iterations.
pub(crate) type StorageAreas = HashMap<String, HashMap<String, String>>;

/// Per-navigation runtime initialization configuration threading caller
/// `init_scripts` alongside the native behavioral humanizer toggle.
#[derive(Clone, Default)]
pub(crate) struct NavInitConfig {
    pub(crate) init_scripts: Vec<String>,
    pub(crate) enable_humanize: bool,
    pub(crate) tab_binding: Option<TabContextBinding>,
}

impl NavInitConfig {
    pub(crate) fn humanized() -> Self {
        Self {
            init_scripts: Vec::new(),
            enable_humanize: true,
            tab_binding: None,
        }
    }

    pub(crate) fn scripts_only(init_scripts: Vec<String>) -> Self {
        Self {
            init_scripts,
            enable_humanize: false,
            tab_binding: None,
        }
    }

    pub(crate) fn with_tab_binding(mut self, binding: TabContextBinding) -> Self {
        self.tab_binding = Some(binding);
        self
    }
}

impl Page {
    /// Install the native Rust/V8 behavioral input humanizer on this page's
    /// live document (replaces legacy `humanize.js` injection).
    pub fn install_humanize(&mut self) {
        self.event_loop.runtime_mut().install_humanize();
    }
    /// Navigate using a caller-provided isolated [`HttpClient`] instead of the
    /// process-wide shared session.
    pub async fn navigate_with_client(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        max_iterations: u8,
    ) -> Result<Self, deno_core::error::AnyError> {
        Box::pin(Self::navigate_with_client_state_and_budget(
            url,
            profile,
            client,
            None,
            max_iterations,
            None,
        ))
        .await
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
        Box::pin(Self::navigate_with_client_state_and_budget(
            url,
            profile,
            client,
            initial_state,
            max_iterations,
            None,
        ))
        .await
    }

    /// Navigate using a caller-provided isolated [`HttpClient`], an optional
    /// [`PersistedState`], and an optional wall-clock navigation budget.
    ///
    /// When `nav_budget` is `Some(budget)`:
    /// - overrides the default / `CHROMIA_NAV_BUDGET_MS` budget;
    /// - bounds the initial HTTP fetch, subresource fetches, and follow-up
    ///   navigation fetches to the remaining wall time;
    /// - clamps the build-phase and per-iteration `V8DeadlineWatcher` deadlines
    ///   (as well as drain, module, and challenge-poll timeouts) to the
    ///   remaining wall time without legacy multi-second floors or adaptive
    ///   extensions, so CPU-bound JS cannot outlive the caller's deadline;
    /// - rejects `Some(Duration::ZERO)` immediately.
    ///
    /// When `nav_budget` is `None`, behavior is identical to
    /// [`Page::navigate_with_client_and_state`].
    pub async fn navigate_with_client_state_and_budget(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        initial_state: Option<&PersistedState>,
        max_iterations: u8,
        nav_budget: Option<std::time::Duration>,
    ) -> Result<Self, deno_core::error::AnyError> {
        Box::pin(Self::navigate_with_client_state_budget_and_wait(
            url,
            profile,
            client,
            initial_state,
            max_iterations,
            nav_budget,
            None,
        ))
        .await
    }

    /// Navigate using an isolated [`HttpClient`], optional [`PersistedState`],
    /// optional wall-clock navigation budget, and optional post-navigation
    /// [`crate::page_spa::SpaWaitOptions`].
    ///
    /// When `wait_opts` is `Some(opts)` and `!opts.is_empty()`, [`Page::wait_for_spa`]
    /// runs after the initial navigation completes using the remaining
    /// `nav_budget` (or [`crate::page_spa::DEFAULT_SPA_WAIT_BUDGET`] when
    /// `nav_budget` is `None`).
    pub async fn navigate_with_client_state_budget_and_wait(
        url: &str,
        profile: StealthProfile,
        client: HttpClient,
        initial_state: Option<&PersistedState>,
        max_iterations: u8,
        nav_budget: Option<std::time::Duration>,
        wait_opts: Option<&crate::page_spa::SpaWaitOptions>,
    ) -> Result<Self, deno_core::error::AnyError> {
        let started_at = std::time::Instant::now();
        // Heap-allocate the large internal navigation state machine so callers
        // on 2 MiB threads (including `#[tokio::test]` and `tokio::select!`
        // workers) stay well within V8's `IsOnCentralStack()` margin.
        let mut page = Box::pin(Self::navigate_with_client_internal(
            url,
            profile,
            client,
            initial_state.cloned(),
            max_iterations,
            NavInitConfig::humanized(),
            Self::default_solvers(),
            nav_budget,
        ))
        .await?;

        if let Some(opts) = wait_opts.filter(|o| !o.is_empty()) {
            let wait_budget = match nav_budget {
                Some(total) => {
                    let rem = total.saturating_sub(started_at.elapsed());
                    if opts.has_explicit_predicate() {
                        rem
                    } else {
                        // Leave brief headroom before the outer timeout so an
                        // idle-only best-effort settle returns the rendered
                        // page instead of racing into an outer 504 timeout.
                        rem.saturating_sub(std::time::Duration::from_millis(150))
                    }
                }
                None => crate::page_spa::DEFAULT_SPA_WAIT_BUDGET,
            };
            Box::pin(page.wait_for_spa(opts, wait_budget)).await?;
        }

        Ok(page)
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
    if let Some(state) = initial_state
        && !state.cookies.is_empty()
    {
        client.cookies().lock().await.import_cookies(&state.cookies);
    }
}

/// Synchronize JS-visible (`!http_only`) cookies from `client`'s cookie jar
/// directly into pure-Rust `InternalPageState.js_cookies` so `document.cookie`
/// immediately reflects response `Set-Cookie` headers and persisted/imported
/// cookies with zero JS-visible globals.
pub(crate) async fn sync_js_cookies_from_client(
    event_loop: &mut BrowserEventLoop,
    client: &HttpClient,
    url: &str,
) {
    let mut cookie_map: HashMap<String, String> = HashMap::new();
    if let Ok(parsed) = url::Url::parse(url) {
        let cookies_arc = client.cookies();
        let jar = cookies_arc.lock().await;
        if let Some(raw) = jar.js_cookies_for(&parsed) {
            for pair in raw.split(';') {
                if let Some((k, v)) = pair.split_once('=') {
                    let k = k.trim();
                    if !k.is_empty() {
                        cookie_map.insert(k.to_string(), v.trim().to_string());
                    }
                }
            }
        }
    }
    event_loop.runtime_mut().replace_js_cookies(cookie_map);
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

/// Wall-clock navigation budget controller shared across the initial HTTP
/// fetch, page build phase, and navigation retry loop.
///
/// When created from an explicit caller-supplied budget (`is_explicit == true`),
/// every sub-timeout and V8 deadline watcher is strictly clamped to the
/// remaining wall time, and adaptive extensions / multi-second floors are
/// suppressed. When `is_explicit == false`, existing adaptive navigation
/// behavior is preserved verbatim.
#[derive(Debug, Clone)]
pub(crate) struct NavBudget {
    started_at: std::time::Instant,
    budget: std::time::Duration,
    is_explicit: bool,
}

impl NavBudget {
    /// Construct a budget controller.
    ///
    /// If `explicit` is `Some(limit)`, the budget clock starts at `started_at`
    /// (recorded before the initial HTTP request) and strictly caps total wall
    /// time at `limit`. Otherwise, it preserves the legacy adaptive budget
    /// starting at `Instant::now()`.
    pub(crate) fn new(
        started_at: std::time::Instant,
        explicit: Option<std::time::Duration>,
        default_budget: std::time::Duration,
    ) -> Self {
        match explicit {
            Some(limit) => Self {
                started_at,
                budget: limit,
                is_explicit: true,
            },
            None => Self {
                started_at: std::time::Instant::now(),
                budget: default_budget,
                is_explicit: false,
            },
        }
    }

    /// Returns `true` when constructed from an explicit caller budget.
    pub(crate) fn is_explicit(&self) -> bool {
        self.is_explicit
    }

    /// Returns `Some(self)` when explicit, `None` when adaptive.
    pub(crate) fn explicit_ref(&self) -> Option<&Self> {
        self.is_explicit.then_some(self)
    }

    /// Wall time elapsed since the budget clock started.
    pub(crate) fn elapsed(&self) -> std::time::Duration {
        self.started_at.elapsed()
    }

    /// Total configured budget duration.
    pub(crate) fn total(&self) -> std::time::Duration {
        self.budget
    }

    /// Remaining wall time before the budget expires.
    pub(crate) fn remaining(&self) -> std::time::Duration {
        self.budget.saturating_sub(self.started_at.elapsed())
    }

    /// Returns `true` once the wall-clock budget has been exhausted.
    pub(crate) fn is_exhausted(&self) -> bool {
        self.started_at.elapsed() >= self.budget
    }

    /// Return a descriptive timeout error when an explicit caller budget has
    /// been exhausted; returns `Ok(())` in adaptive mode or while time remains.
    pub(crate) fn check_explicit_timeout(
        &self,
        stage: &str,
    ) -> Result<(), deno_core::error::AnyError> {
        if self.is_explicit && self.is_exhausted() {
            Err(deno_core::error::AnyError::msg(format!(
                "navigation timed out after {}ms ({stage})",
                self.budget.as_millis()
            )))
        } else {
            Ok(())
        }
    }

    /// Extend an adaptive budget by `extra`. No-op (returns `false`) when an
    /// explicit caller budget is active.
    pub(crate) fn extend(&mut self, extra: std::time::Duration) -> bool {
        if self.is_explicit {
            return false;
        }
        self.budget += extra;
        true
    }

    /// Clamp a default stage timeout to the remaining budget when explicit;
    /// returns `default_cap` unchanged in adaptive mode.
    pub(crate) fn clamp_timeout(&self, default_cap: std::time::Duration) -> std::time::Duration {
        if self.is_explicit {
            self.remaining().min(default_cap)
        } else {
            default_cap
        }
    }

    /// Deadline for the per-iteration `V8DeadlineWatcher`.
    ///
    /// Adaptive mode keeps the legacy 5 s safety floor; explicit mode strictly
    /// uses remaining wall time.
    pub(crate) fn iteration_watcher_deadline(&self) -> std::time::Duration {
        if self.is_explicit {
            self.remaining()
        } else {
            self.remaining().max(std::time::Duration::from_secs(5))
        }
    }

    /// Timeout for the per-iteration `run_until_idle` drain.
    ///
    /// Adaptive mode keeps the legacy 8 s floor. Explicit mode caps a single
    /// iteration's drain at 8 s and reserves 500 ms of headroom (when remaining
    /// exceeds 500 ms) so recurring short timers on an already-hydrated page
    /// cannot burn 100% of the caller's budget and starve post-drain fast-exit;
    /// sub-500 ms remainders pass through verbatim so tight explicit timeouts
    /// still fire promptly.
    pub(crate) fn iteration_drain_timeout(&self) -> std::time::Duration {
        if self.is_explicit {
            let rem = self.remaining();
            let headroom = std::time::Duration::from_millis(500);
            if rem > headroom {
                rem.saturating_sub(headroom)
                    .min(std::time::Duration::from_secs(8))
            } else {
                rem
            }
        } else {
            self.remaining().max(std::time::Duration::from_secs(8))
        }
    }

    /// Whether enough budget remains for a post-settle cookie-delta retry.
    pub(crate) fn can_retry_cookie_delta(&self, min_retry_budget: std::time::Duration) -> bool {
        if self.is_explicit {
            !self.is_exhausted()
        } else {
            self.remaining() >= min_retry_budget
        }
    }

    /// Await an HTTP/network future, strictly bounded by remaining time when
    /// an explicit caller budget is active.
    pub(crate) async fn run_http<F, T, E>(
        &self,
        stage: &str,
        fut: F,
    ) -> Result<T, deno_core::error::AnyError>
    where
        F: std::future::Future<Output = Result<T, E>>,
        E: std::fmt::Display,
    {
        if !self.is_explicit {
            return fut
                .await
                .map_err(|e| deno_core::error::AnyError::msg(e.to_string()));
        }
        let rem = self.remaining();
        if rem.is_zero() {
            return Err(deno_core::error::AnyError::msg(format!(
                "navigation budget exhausted ({}ms) before {stage}",
                self.budget.as_millis()
            )));
        }
        tokio::time::timeout(rem, fut)
            .await
            .map_err(|_| {
                deno_core::error::AnyError::msg(format!(
                    "navigation timed out after {}ms during {stage}",
                    self.budget.as_millis()
                ))
            })?
            .map_err(|e| deno_core::error::AnyError::msg(e.to_string()))
    }
}

/// Await an initial HTTP/network future under an optional explicit budget
/// measured from `started_at`.
pub(crate) async fn run_with_optional_budget<F, T, E>(
    started_at: std::time::Instant,
    budget: Option<std::time::Duration>,
    stage: &str,
    fut: F,
) -> Result<T, deno_core::error::AnyError>
where
    F: std::future::Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    let Some(limit) = budget else {
        return fut
            .await
            .map_err(|e| deno_core::error::AnyError::msg(e.to_string()));
    };
    let rem = limit.saturating_sub(started_at.elapsed());
    if rem.is_zero() {
        return Err(deno_core::error::AnyError::msg(format!(
            "navigation budget exhausted ({}ms) before {stage}",
            limit.as_millis()
        )));
    }
    tokio::time::timeout(rem, fut)
        .await
        .map_err(|_| {
            deno_core::error::AnyError::msg(format!(
                "navigation timed out after {}ms during {stage}",
                limit.as_millis()
            ))
        })?
        .map_err(|e| deno_core::error::AnyError::msg(e.to_string()))
}

/// Clamp `default_cap` to `explicit_budget`'s remaining wall time when set.
pub(crate) fn clamp_optional_budget(
    explicit_budget: Option<&NavBudget>,
    default_cap: std::time::Duration,
) -> std::time::Duration {
    explicit_budget
        .map(|b| b.clamp_timeout(default_cap))
        .unwrap_or(default_cap)
}

/// Await parallel CSS + script subresource fetches, strictly bounded by
/// `explicit_budget` when present.
pub(crate) async fn join_subresources_with_budget<FC, FS, RC, RS>(
    explicit_budget: Option<&NavBudget>,
    css_futures: Vec<FC>,
    script_futures: Vec<FS>,
) -> Result<(Vec<RC>, Vec<RS>), deno_core::error::AnyError>
where
    FC: std::future::Future<Output = RC>,
    FS: std::future::Future<Output = RS>,
{
    let joined = futures_util::future::join(
        futures_util::future::join_all(css_futures),
        futures_util::future::join_all(script_futures),
    );
    let Some(budget) = explicit_budget else {
        return Ok(joined.await);
    };
    let rem = budget.remaining();
    if rem.is_zero() {
        return Err(deno_core::error::AnyError::msg(format!(
            "navigation budget exhausted ({}ms) before subresource fetch",
            budget.total().as_millis()
        )));
    }
    tokio::time::timeout(rem, joined).await.map_err(|_| {
        deno_core::error::AnyError::msg(format!(
            "navigation timed out after {}ms during subresource fetch",
            budget.total().as_millis()
        ))
    })
}

/// RAII guard that fires `terminate_execution` on a V8 isolate after a
/// deadline expires, unless dropped first.
///
/// Used by `Page` navigation builds and drain iterations to bound how long
/// CPU-bound JS can run without yielding to Tokio. Polls cancellation at
/// ≤20 ms granularity so both drop cleanup and tight explicit navigation
/// budgets respond promptly.
pub(crate) struct V8DeadlineWatcher {
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fired: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl V8DeadlineWatcher {
    pub(crate) fn new(
        isolate: deno_core::v8::IsolateHandle,
        deadline: std::time::Duration,
    ) -> Self {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_clone = cancel.clone();
        let fired_clone = fired.clone();
        let handle = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while start.elapsed() < deadline {
                if cancel_clone.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
                let step = deadline
                    .saturating_sub(start.elapsed())
                    .min(std::time::Duration::from_millis(20));
                std::thread::sleep(step);
            }
            if !cancel_clone.load(std::sync::atomic::Ordering::Acquire) {
                fired_clone.store(true, std::sync::atomic::Ordering::Release);
                eprintln!(
                    "[V8DeadlineWatcher] deadline {}ms expired — firing terminate_execution",
                    deadline.as_millis()
                );
                let ok = isolate.terminate_execution();
                eprintln!("[V8DeadlineWatcher] terminate_execution returned {}", ok);
            }
        });
        Self {
            cancel,
            fired,
            handle: Some(handle),
        }
    }

    /// Returns `true` iff this watcher has already fired `terminate_execution()`
    /// (for non-blocking mid-loop checks while the watcher is still running).
    pub(crate) fn was_fired(&self) -> bool {
        self.fired.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Stop and join the watcher thread BEFORE checking whether it fired
    /// `terminate_execution()`, eliminating any check-before-drop race window.
    pub(crate) fn stop_and_was_fired(mut self) -> bool {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.fired.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Drop for V8DeadlineWatcher {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NavBudget;
    use std::time::{Duration, Instant};

    #[test]
    fn explicit_iteration_drain_timeout_caps_at_8s_with_headroom() {
        let default = Duration::from_secs(30);
        // Large explicit budget: capped at 8s so a single drain never starves fast-exit.
        let large = NavBudget::new(Instant::now(), Some(Duration::from_secs(25)), default);
        assert_eq!(large.iteration_drain_timeout(), Duration::from_secs(8));

        // Medium explicit budget (> 500ms, <= 8.5s): reserves >= 500ms headroom.
        let medium = NavBudget::new(Instant::now(), Some(Duration::from_secs(3)), default);
        let med_drain = medium.iteration_drain_timeout();
        assert!(
            med_drain <= Duration::from_millis(2500) && med_drain >= Duration::from_millis(2000),
            "expected ~2.5s drain with 500ms headroom, got {med_drain:?}"
        );

        // Tight sub-500ms explicit budget: passes remainder through verbatim.
        let tight = NavBudget::new(Instant::now(), Some(Duration::from_millis(300)), default);
        let tight_drain = tight.iteration_drain_timeout();
        assert!(
            tight_drain <= Duration::from_millis(300) && tight_drain >= Duration::from_millis(150),
            "expected verbatim sub-500ms remainder, got {tight_drain:?}"
        );

        // Adaptive mode keeps the legacy >= 8s floor.
        let adaptive = NavBudget::new(Instant::now(), None, Duration::from_secs(2));
        assert_eq!(adaptive.iteration_drain_timeout(), Duration::from_secs(8));
    }
}
