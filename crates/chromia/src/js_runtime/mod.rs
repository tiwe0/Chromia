//! V8 JavaScript runtime with DOM bindings for chromia.
//!
//! MIT/Apache-2.0 licensed. Part of the chromia project.

pub mod extensions;
pub mod internal_state;
pub mod module_loader;
pub mod native_fns;
pub mod runtime;
pub mod snapshot;
pub mod state;
pub mod utils;
pub mod webidl;

use crate::{dom::Dom, stealth::StealthProfile};
use deno_core::{JsRuntime, v8};
use extensions::nav_ext::NavSignal;
use runtime::{BrowserRuntimeOptions, create_runtime_with_signals};
use state::{ConsoleMessage, DomState};

/// A V8 JavaScript runtime with browser DOM bindings.
pub struct BrowserJsRuntime {
    cpu_profiler: Option<crate::perf_profile_cpu::V8CpuProfilerHandle>,
    inner: JsRuntime,
    /// Per-runtime navigation-pending signal. JS sets it via
    /// `op_set_pending_nav` whenever `__pendingNavigation` is assigned. The
    /// event loop polls it to short-circuit `run_until_idle` for fast nav
    /// handoff (some sites expect a navigation to begin within a few seconds).
    nav_signal: NavSignal,
    /// Monotonic creation sequence tracked on the current OS thread's V8
    /// isolate stack so containers like [`crate::PagePool`] preserve LIFO drop.
    isolate_seq: u64,
}

impl Drop for BrowserJsRuntime {
    fn drop(&mut self) {
        if let Some(prof) = self.cpu_profiler.take() {
            let _enter = IsolateEnterGuard::enter(self.inner.v8_isolate());
            drop(prof);
        }
        webidl::dispose_isolate_weak_slots(self.inner.v8_isolate());
        runtime::unregister_thread_isolate(self.isolate_seq);
    }
}

/// RAII guard that enters a V8 isolate on creation and exits it on drop,
/// restoring whatever isolate was thread-current before. Required because
/// chromia keeps several `OwnedIsolate`s alive at once (page + per-iframe
/// runtimes) and, under v8-149/deno_core-0.403, the isolate is only
/// auto-entered at construction — so the "current" isolate is just the
/// last-constructed one unless we explicitly re-enter the one we're about to
/// drive. `Isolate::enter`/`exit` nest correctly (V8 saves/restores the
/// previous isolate), so this is safe to use on every entry point even when
/// the isolate already happens to be current.
struct IsolateEnterGuard {
    isolate: *mut v8::Isolate,
}

impl IsolateEnterGuard {
    fn enter(isolate: &mut v8::OwnedIsolate) -> Self {
        let isolate: *mut v8::Isolate = &mut **isolate;
        // SAFETY: `isolate` is a live, valid V8 isolate (owned by `self.inner`,
        // which outlives this guard — the guard is dropped at the end of the
        // calling method, well before the runtime). `enter`/`exit` are balanced
        // by the guard's `Drop`, and V8 restores the previously-entered isolate
        // on exit, so the thread-current isolate is left unchanged on return.
        // We hold a raw pointer (not a borrow) so the caller can still take a
        // fresh `&mut` to build its scope.
        unsafe { (*isolate).enter() };
        Self { isolate }
    }
}

impl Drop for IsolateEnterGuard {
    fn drop(&mut self) {
        // SAFETY: paired with the `enter()` in `IsolateEnterGuard::enter`;
        // `self.isolate` is still alive (the owning runtime outlives the guard).
        unsafe { (*self.isolate).exit() };
    }
}

impl BrowserJsRuntime {
    /// Create a new runtime with the given DOM (no stealth profile).
    pub fn new(dom: Dom) -> Self {
        Self::with_options(dom, BrowserRuntimeOptions::default())
    }

    /// Create with a stealth profile.
    pub fn with_profile(dom: Dom, profile: StealthProfile) -> Self {
        Self::with_options(
            dom,
            BrowserRuntimeOptions {
                stealth_profile: Some(profile),
                ..Default::default()
            },
        )
    }

    /// Create with full options.
    ///
    /// Uses the cached V8 startup snapshot by default unless disabled via
    /// `CHROMIA_NO_SNAPSHOT=1` or `CHROMIA_USE_SNAPSHOT=0` (see
    /// [`snapshot::should_use_snapshot`]).
    pub fn with_options(dom: Dom, mut options: BrowserRuntimeOptions) -> Self {
        if options.startup_snapshot.is_none() && snapshot::should_use_snapshot() {
            options.startup_snapshot = Some(snapshot::get_snapshot());
        }
        let (mut inner, nav_signal) = create_runtime_with_signals(dom, options);
        Self {
            cpu_profiler: crate::perf_profile_cpu::V8CpuProfilerHandle::start(&mut inner),
            inner,
            nav_signal,
            isolate_seq: runtime::register_thread_isolate(),
        }
    }

    pub(crate) fn flush_cpu_profile(&mut self, stage: &str, keep_running: bool) {
        if let Some(mut prof) = self.cpu_profiler.take() {
            let _enter = IsolateEnterGuard::enter(self.inner.v8_isolate());
            prof.flush_and_dump(stage, keep_running);
            self.cpu_profiler = keep_running.then_some(prof);
        }
    }

    /// Monotonic creation sequence ID of this runtime's `v8::OwnedIsolate`.
    pub(crate) fn isolate_seq(&self) -> u64 {
        self.isolate_seq
    }

    /// Returns true iff JS has set a pending navigation since the last
    /// reset. Cheap (atomic load); safe to poll from the event loop.
    pub fn nav_pending(&self) -> bool {
        self.nav_signal.pending()
    }

    /// Reset the pending-navigation flag. Called by the event loop after
    /// it has acted on the signal (e.g., before starting a fresh iteration).
    pub fn reset_nav_pending(&self) {
        self.nav_signal.reset();
    }

    /// Get a thread-safe handle to the V8 isolate. Used to call
    /// `terminate_execution()` from a watcher thread when a wall-clock
    /// deadline expires — preempts CPU-bound JS spin loops that
    /// `tokio::time::timeout` cannot interrupt because they never yield
    /// to the tokio scheduler. The returned handle is `Send + Sync`.
    pub fn isolate_handle(&mut self) -> deno_core::v8::IsolateHandle {
        self.inner.v8_isolate().thread_safe_handle()
    }

    /// Cancel a previously-issued `terminate_execution()`. Required if
    /// you want the runtime to be usable for further script execution
    /// after a deadline fired. Without this, the next `execute_script`
    /// returns "Uncaught Error: execution terminated".
    pub fn cancel_terminate_execution(&mut self) {
        self.inner.v8_isolate().cancel_terminate_execution();
    }

    /// V8's `used_heap_size` for this isolate, in bytes.
    ///
    /// Intended for monitoring warm reuse: pair with [`Self::collect_garbage`]
    /// and sample after each navigation. On a healthy pool the value is flat
    /// across navigations; a monotonic climb means something is retaining the
    /// previous page (see `Page::reset_for_reuse`).
    ///
    /// Note this is V8 heap only — it excludes external/`ArrayBuffer` backing
    /// stores and everything Rust-side, so it is not process RSS.
    pub fn v8_heap_used_bytes(&mut self) -> usize {
        self.inner
            .v8_isolate()
            .get_heap_statistics()
            .used_heap_size()
    }

    /// Ask V8 to perform a full garbage collection.
    ///
    /// Only meaningful for measurement: call it before
    /// [`Self::v8_heap_used_bytes`] so the reading reflects *live* (reachable)
    /// objects rather than not-yet-collected garbage. Without it, heap-growth
    /// numbers are dominated by GC scheduling noise. Not a correctness tool —
    /// never call it on a hot path.
    pub fn collect_garbage(&mut self) {
        let _guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        self.inner.v8_isolate().low_memory_notification();
    }

    /// Execute a JavaScript script and return the string representation of the result.
    ///
    /// Uses V8 directly in a single HandleScope — avoids the overhead of
    /// deno_core's `execute_script` (which allocates a Global handle) and
    /// a second `handle_scope()` call for stringification.
    pub fn execute_script(
        &mut self,
        code: &str,
        name: Option<&str>,
    ) -> Result<String, deno_core::error::AnyError> {
        let __ctx = self.inner.main_context();
        // v8-149 + deno_core 0.403: a V8 isolate is entered (made the
        // thread-current isolate) when its `OwnedIsolate` is constructed and
        // only exited when dropped — the per-call scope macros no longer
        // enter/exit the isolate. chromia runs MULTIPLE live isolates on
        // one thread (the page plus a separate isolate per child iframe; see
        // `crates/browser/src/iframe.rs`). Whichever isolate was constructed
        // most recently is the thread-current one, so calling `execute_script`
        // on a *different* runtime would make `scope_with_context!`'s
        // `ContextScope::new` panic ("… do not belong to the same Isolate").
        // Re-enter this runtime's own isolate for the duration of the call so
        // the scope/context we build always match the thread-current isolate.
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        deno_core::v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        let source = deno_core::v8::String::new(scope, code)
            .ok_or_else(|| deno_core::error::AnyError::msg("failed to create V8 string"))?;

        let mut script_origin = None;
        if let Some(n) = name {
            let n_v8 = deno_core::v8::String::new(scope, n).unwrap();
            let resource_name = n_v8.into();
            script_origin = Some(deno_core::v8::ScriptOrigin::new(
                scope,
                resource_name,
                0,
                0,
                false,
                0,
                None,
                false,
                false,
                false,
                None,
            ));
        }

        deno_core::v8::tc_scope!(let tc_scope, scope);
        let script = deno_core::v8::Script::compile(tc_scope, source, script_origin.as_ref())
            .ok_or_else(|| {
                let exception = match tc_scope.exception() {
                    Some(exc) => exc,
                    None => return deno_core::error::AnyError::msg("script compilation failed"),
                };
                let msg = exception
                    .to_string(tc_scope)
                    .map(|s| s.to_rust_string_lossy(tc_scope))
                    .unwrap_or_default();
                deno_core::error::AnyError::msg(msg)
            })?;
        match script.run(tc_scope) {
            Some(value) => Ok(value
                .to_string(tc_scope)
                .map(|s| s.to_rust_string_lossy(tc_scope))
                .unwrap_or_default()),
            None => {
                let exception = match tc_scope.exception() {
                    Some(exc) => exc,
                    None => return Err(deno_core::error::AnyError::msg("script execution failed")),
                };
                let msg = exception
                    .to_string(tc_scope)
                    .map(|s| s.to_rust_string_lossy(tc_scope))
                    .unwrap_or_default();
                Err(deno_core::error::AnyError::msg(msg))
            }
        }
    }

    /// Run the V8 event loop until all pending work is done.
    pub async fn run_event_loop(&mut self) -> Result<(), deno_core::error::AnyError> {
        // v8-149: re-enter this runtime's own isolate so driving the event
        // loop (which runs JS, microtasks, and ops that build scopes) targets
        // the correct thread-current isolate even when a child-iframe runtime
        // was constructed more recently and made *its* isolate current. See
        // the long note in `execute_script`. Without this, sites that spawn
        // iframes/workers crash with the scope.rs "not the same Isolate" panic.
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        self.inner
            .run_event_loop(deno_core::PollEventLoopOptions::default())
            .await
            .map_err(|e| deno_core::error::AnyError::msg(e.to_string()))
    }

    /// P2 — load + evaluate an EXTERNAL ES module (`<script type="module" src>`).
    /// The configured `BrowserModuleLoader` fetches the import graph on demand;
    /// we drive the event loop so those async fetches + top-level async work
    /// resolve. Returns Err for the caller to log — a throwing/failing module
    /// must NOT blank the page (matches classic-script handling).
    pub async fn load_eval_module_url(
        &mut self,
        url: &str,
    ) -> Result<(), deno_core::error::AnyError> {
        let spec = deno_core::ModuleSpecifier::parse(url)
            .map_err(|e| deno_core::error::AnyError::msg(format!("module url {url}: {e}")))?;
        // v8-149: see `run_event_loop` — module loading drives V8 and must
        // target this runtime's isolate, not a more-recently-entered child's.
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        let mod_id = self.inner.load_side_es_module(&spec).await?;
        self.eval_module(mod_id).await
    }

    /// P2 — load + evaluate an INLINE ES module. `specifier` must be a unique
    /// URL whose path is the document URL (e.g. `https://site/p#oxide-mod-3`) so
    /// relative `import`s resolve against the document while staying distinct
    /// from other inline modules on the page.
    pub async fn load_eval_module_code(
        &mut self,
        specifier: &str,
        code: String,
    ) -> Result<(), deno_core::error::AnyError> {
        let spec = deno_core::ModuleSpecifier::parse(specifier).map_err(|e| {
            deno_core::error::AnyError::msg(format!("inline module spec {specifier}: {e}"))
        })?;
        // v8-149: see `run_event_loop` — module loading drives V8 and must
        // target this runtime's isolate, not a more-recently-entered child's.
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        let mod_id = self
            .inner
            .load_side_es_module_from_code(&spec, code)
            .await?;
        self.eval_module(mod_id).await
    }

    async fn eval_module(
        &mut self,
        mod_id: deno_core::ModuleId,
    ) -> Result<(), deno_core::error::AnyError> {
        // v8-149: see `run_event_loop` — mod_evaluate + the loop drive run on
        // this runtime's isolate; re-enter it in case a child is current.
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        let eval = self.inner.mod_evaluate(mod_id);
        // Drive the loop so the loader's async fetches + any top-level await
        // resolve, THEN await the module's evaluation result.
        self.inner
            .run_event_loop(deno_core::PollEventLoopOptions::default())
            .await
            .map_err(|e| deno_core::error::AnyError::msg(e.to_string()))?;
        eval.await
            .map_err(|e| deno_core::error::AnyError::msg(e.to_string()))
    }

    /// Clear per-document native WebIDL state (event listeners, `History`
    /// stack/`scrollRestoration`, Observer registries, and `Performance` user
    /// marks/measures/observers) for warm page reuse.
    pub fn reset_webidl_for_reuse(&mut self) {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        webidl::reset_for_reuse(scope);
    }

    /// Install the native Rust/V8 behavioral input humanizer on the current
    /// document (retiring `src/js/humanize.js`).
    pub fn install_humanize(&mut self) {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        crate::stealth::humanize::install(scope);
    }

    /// Purge residual internal globals (`Deno`, retired hooks) after page
    /// scripts execute without re-running `[SecureContext]` constructor
    /// re-installation (which would clobber page-authored polyfills/wrappers).
    pub fn run_stealth_cleanup(&mut self) {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        webidl::stealth_cleanup::purge_internal_globals(scope);
    }

    /// Snapshot engine-owned globals and `on*` handlers as the warm-reuse
    /// reset baseline purely in Rust/`v8::Private`.
    pub fn mark_globals_baseline(&mut self) {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        webidl::stealth_cleanup::mark_globals_baseline(scope);
    }

    /// Delete all page-added globals and restore baseline `on*` handlers purely
    /// in Rust/`v8::Private`.
    pub fn reset_page_globals(&mut self) -> u32 {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        webidl::stealth_cleanup::reset_page_globals(scope)
    }

    /// Set or clear `document.currentScript` natively in Rust without any JS
    /// bridge on `globalThis`.
    pub fn set_current_script_node(&mut self, node_id: Option<u32>) {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        let val: v8::Local<v8::Value> =
            match node_id.and_then(|id| webidl::dom::wrapper::wrap_node(scope, id)) {
                Some(obj) => obj.into(),
                None => v8::null(scope).into(),
            };
        webidl::dom::spa_loader::set_current_script(scope, val);
    }

    /// Synchronously transition `document.readyState` through `'interactive'`
    /// (`readystatechange` + `DOMContentLoaded`) and `'complete'`
    /// (`readystatechange` + `load`) purely in Rust.
    pub fn fire_document_lifecycle_events(&mut self) {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        fire_document_lifecycle_in_scope(scope);
    }

    /// Schedule the document lifecycle transitions (`interactive` ->
    /// `DOMContentLoaded` -> `complete` -> `load`) on a ref'd 0ms macrotask
    /// purely in Rust/V8 (zero `_chromia` JS global).
    pub fn schedule_document_lifecycle_events(&mut self) {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        if let Some(cb) = v8::Function::builder(doc_lifecycle_macrotask_cb)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            let _ = webidl::timers::schedule_macrotask(scope, cb);
        }
    }

    /// Sample one Gaussian RAF cadence delay (ms) natively in Rust.
    pub fn sample_raf_jitter_ms(&mut self) -> f64 {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        webidl::timers::sample_raf_jitter_ms(scope)
    }

    /// Drain queued Rust CSP violations, dispatch `securitypolicyviolation`
    /// events into the isolate, and return the captured entries purely in Rust.
    pub fn drain_and_dispatch_csp_violations(&mut self) -> Vec<internal_state::CspViolationEntry> {
        {
            let __ctx = self.inner.main_context();
            let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
            v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
            webidl::fetch_fn::drain_csp_violations_native(scope);
        }
        self.drain_csp_violations()
    }

    /// Sample one behavioral RNG draw `[0.0, 1.0)` natively in Rust.
    pub fn sample_behavior_random(&mut self) -> f64 {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        webidl::stealth_cleanup::sample_behavior_random(scope)
    }

    /// Lock-free check indicating whether this runtime's bound multi-tab
    /// [`crate::tab_context::TabInbox`] has queued cross-tab events.
    pub fn has_pending_cross_tab_events(&mut self) -> bool {
        let state = self.inner.op_state();
        let borrowed = state.borrow();
        let Some(binding) = borrowed.try_borrow::<crate::tab_context::TabContextBinding>() else {
            return false;
        };
        binding.context.has_pending_events(&binding.tab_id)
    }

    /// Drain and natively dispatch all queued cross-tab events (`StorageEvent`,
    /// `BroadcastChannel`, `WindowProxy.postMessage`) into this isolate.
    pub fn drain_cross_tab_events(&mut self) -> usize {
        if !self.has_pending_cross_tab_events() {
            return 0;
        }
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        webidl::drain_cross_tab_events(scope)
    }

    /// Get console output captured so far.
    pub fn console_output(&mut self) -> Vec<ConsoleMessage> {
        let state = self.inner.op_state();
        let state = state.borrow();
        state.borrow::<DomState>().console_output.clone()
    }

    /// Replace the DOM in this runtime with a new one.
    /// Used for CDP Page.navigate to avoid recreating the V8 isolate.
    pub fn replace_dom(&mut self, dom: Dom, stylesheets: Vec<String>) {
        // Clear DomWrapperCache before swapping DomState so stale NodeId -> Weak
        // mappings from the previous document can never alias new arena NodeIds.
        {
            let __ctx = self.inner.main_context();
            let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
            v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
            webidl::dom::reset_for_reuse(scope);
        }
        let raw_import_maps = crate::script_runner::find_import_maps(&dom);
        let state = self.inner.op_state();
        let mut state = state.borrow_mut();
        if let Some(handle) = state.try_borrow::<module_loader::ImportMapHandle>() {
            handle.replace_raw(raw_import_maps);
        }
        // Replace DomState — ops will pick up the new DOM on next call
        let mut dom_state = DomState::new(dom);
        dom_state.stylesheets = stylesheets;
        dom_state.update_cached_rules();
        state.put(dom_state);
        // Reset timer state (clear pending timers from old page)
        state.put(extensions::timer_ext::TimerState::new());
    }

    /// Take the DOM out of the runtime (consumes self).
    pub fn take_dom(self) -> Dom {
        let state = self.inner.op_state();
        let mut state = state.borrow_mut();
        state.take::<DomState>().dom
    }

    /// Snapshot the current localStorage and sessionStorage contents.
    /// Used by the navigation loop to carry storage across same-origin reloads.
    pub fn get_storage(
        &mut self,
    ) -> std::collections::HashMap<String, std::collections::HashMap<String, String>> {
        let state = self.inner.op_state();
        let state = state.borrow();
        state.borrow::<DomState>().storage.clone()
    }

    /// Replace the full storage map (`"local"` and `"session"` buckets) in `DomState`.
    pub fn set_storage(
        &mut self,
        storage: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    ) {
        let state = self.inner.op_state();
        let mut state = state.borrow_mut();
        state.borrow_mut::<DomState>().set_storage(storage);
    }

    /// Snapshot only the `"local"` (`localStorage`) entries for the current document.
    pub fn get_local_storage(&mut self) -> std::collections::HashMap<String, String> {
        let state = self.inner.op_state();
        let state = state.borrow();
        if let Some(binding) = state.try_borrow::<crate::tab_context::TabContextBinding>() {
            let origin = state
                .try_borrow::<DomState>()
                .and_then(|d| {
                    d.base_url
                        .as_ref()
                        .map(|u| crate::tab_context::normalize_origin(u.as_str()))
                })
                .or_else(|| {
                    binding
                        .context
                        .get_inbox(&binding.tab_id)
                        .map(|i| i.origin())
                })
                .unwrap_or_else(|| "null".to_string());
            if !origin.is_empty() && origin != "null" {
                return binding.context.local_storage().snapshot_origin(&origin);
            }
        }
        state.borrow::<DomState>().local_storage()
    }

    /// Replace the `"local"` (`localStorage`) entries for the current document.
    pub fn set_local_storage(&mut self, entries: std::collections::HashMap<String, String>) {
        let state = self.inner.op_state();
        let mut state = state.borrow_mut();
        if let Some(binding) = state
            .try_borrow::<crate::tab_context::TabContextBinding>()
            .cloned()
        {
            let origin = state
                .try_borrow::<DomState>()
                .and_then(|d| {
                    d.base_url
                        .as_ref()
                        .map(|u| crate::tab_context::normalize_origin(u.as_str()))
                })
                .or_else(|| {
                    binding
                        .context
                        .get_inbox(&binding.tab_id)
                        .map(|i| i.origin())
                })
                .unwrap_or_else(|| "null".to_string());
            if !origin.is_empty() && origin != "null" {
                binding
                    .context
                    .local_storage()
                    .replace_origin(&origin, entries);
                return;
            }
        }
        state.borrow_mut::<DomState>().set_local_storage(entries);
    }

    /// Export all in-memory IndexedDB databases, stores, indexes, and records as JSON.
    pub fn export_indexed_db(&mut self) -> Result<serde_json::Value, deno_core::error::AnyError> {
        let state = self.inner.op_state();
        let state = state.borrow();
        Ok(webidl::indexeddb::export_state(&state))
    }

    /// Import a serialized IndexedDB JSON snapshot into the runtime, replacing any
    /// existing in-memory databases.
    pub fn import_indexed_db(
        &mut self,
        snapshot: &serde_json::Value,
    ) -> Result<(), deno_core::error::AnyError> {
        let state = self.inner.op_state();
        let mut state = state.borrow_mut();
        webidl::indexeddb::import_state(&mut state, snapshot).map_err(|msg| {
            deno_core::error::AnyError::msg(format!("IndexedDB import rejected snapshot: {msg}"))
        })
    }

    /// Get the inner deno_core JsRuntime.
    pub fn inner(&mut self) -> &mut JsRuntime {
        &mut self.inner
    }

    /// Enter this runtime's isolate and invoke `f` with a `v8::PinScope` bound
    /// to its main context. Keeps isolate-entry safety encapsulated here so
    /// crate-internal callers (e.g. `page_eval`) need zero `unsafe`.
    pub(crate) fn with_scope<R>(&mut self, f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R) -> R {
        let __ctx = self.inner.main_context();
        let _isolate_guard = IsolateEnterGuard::enter(self.inner.v8_isolate());
        v8::scope_with_context!(scope, self.inner.v8_isolate(), __ctx);
        f(scope)
    }

    /// Get the OpState (shared state).
    pub fn op_state(&mut self) -> std::rc::Rc<std::cell::RefCell<deno_core::OpState>> {
        self.inner.op_state()
    }

    pub fn record_resource_timing(&mut self, timings: crate::net::TimingStats) {
        let op_state = self.inner.op_state();
        let mut state = op_state.borrow_mut();
        extensions::fetch_ext::record_resource_timing(&mut state, timings);
    }

    // -----------------------------------------------------------------------
    // Pure-Rust InternalPageState accessors (zero JS global exposure)
    // -----------------------------------------------------------------------

    /// Reset all per-document internal page state buffers/flags for warm reuse.
    pub fn reset_internal_page_state(&mut self) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(
            &op_state,
            internal_state::InternalPageState::reset_for_reuse,
        );
    }

    pub fn document_ready_state(&mut self) -> String {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(&op_state, |s| s.document_ready_state.clone())
            .unwrap_or_else(|| "loading".to_string())
    }

    pub fn set_document_ready_state(&mut self, state: &str) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| {
            s.document_ready_state = state.to_string();
        });
    }

    pub fn take_pending_navigation(&mut self) -> Option<internal_state::PendingNavigation> {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.pending_navigation.take())
    }

    pub fn clear_pending_navigation(&mut self) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.pending_navigation = None);
    }

    pub fn set_pending_navigation(&mut self, nav: internal_state::PendingNavigation) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.pending_navigation = Some(nav));
    }

    pub fn pending_scripts(&mut self) -> usize {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(&op_state, |s| s.pending_scripts).unwrap_or(0)
    }

    pub fn set_pending_scripts(&mut self, count: usize) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.pending_scripts = count);
    }

    pub fn set_keep_long_timers_refed(&mut self, keep: bool) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.keep_long_timers_refed = keep);
    }

    pub fn is_js_terminated(&mut self) -> bool {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(&op_state, |s| s.js_terminated).unwrap_or(false)
    }

    pub fn set_js_terminated(&mut self, terminated: bool) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.js_terminated = terminated);
    }

    pub fn set_internal_base_url(&mut self, url: Option<String>) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.base_url = url);
    }

    pub fn replace_js_cookies(&mut self, cookies: std::collections::HashMap<String, String>) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.replace_js_cookies(cookies));
    }

    pub fn js_cookies_snapshot(&mut self) -> std::collections::BTreeMap<String, String> {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(&op_state, |s| s.js_cookies.clone()).unwrap_or_default()
    }

    pub fn push_script_error(&mut self, err: String) {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(&op_state, |s| s.push_script_error(err));
    }

    pub fn script_errors_snapshot(&mut self) -> Vec<String> {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(&op_state, |s| s.script_errors.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn fetch_log_snapshot(&mut self) -> Vec<internal_state::InternalFetchLogEntry> {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(&op_state, |s| s.fetch_log.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn cookie_writes_snapshot(&mut self) -> Vec<internal_state::CookieWriteEntry> {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(&op_state, |s| s.cookie_writes.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn drain_csp_violations(&mut self) -> Vec<internal_state::CspViolationEntry> {
        let op_state = self.inner.op_state();
        internal_state::with_op_state_mut(
            &op_state,
            internal_state::InternalPageState::drain_csp_violations,
        )
    }

    pub fn harvest_kpsdk_headers(&mut self) -> std::collections::HashMap<String, String> {
        let op_state = self.inner.op_state();
        internal_state::with_op_state(
            &op_state,
            internal_state::InternalPageState::harvest_kpsdk_headers,
        )
        .unwrap_or_default()
    }
}

fn dispatch_trusted_lifecycle_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    bubbles: bool,
) {
    if let Some(ev) = webidl::events::new_event(scope, ev_type, bubbles, false) {
        let _ = webidl::events::mark_event_trusted(scope, ev.into());
        let _ = webidl::events::dispatch_event_on(scope, target, ev);
    }
}

fn fire_document_lifecycle_in_scope(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let doc_opt = webidl::builder::get_prop(scope, global, "document")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());

    internal_state::set_document_ready_state(scope, "interactive");
    if let Some(doc) = doc_opt {
        dispatch_trusted_lifecycle_event(scope, doc, "readystatechange", false);
        dispatch_trusted_lifecycle_event(scope, doc, "DOMContentLoaded", true);
    }
    dispatch_trusted_lifecycle_event(scope, global, "DOMContentLoaded", true);

    internal_state::set_document_ready_state(scope, "complete");
    if let Some(doc) = doc_opt {
        dispatch_trusted_lifecycle_event(scope, doc, "readystatechange", false);
    }
    dispatch_trusted_lifecycle_event(scope, global, "load", false);
}

fn doc_lifecycle_macrotask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    fire_document_lifecycle_in_scope(scope);
}
