use crate::dom::Dom;
use crate::js_runtime::extensions::audio_ext::audio_extension;
use crate::js_runtime::extensions::canvas_ext::{CanvasState, canvas_extension};
use crate::js_runtime::extensions::console_ext::console_extension;
use crate::js_runtime::extensions::crypto_ext::crypto_extension;
use crate::js_runtime::extensions::dom_ext::dom_extension;
use crate::js_runtime::extensions::fetch_ext::{FetchState, fetch_extension};
use crate::js_runtime::extensions::input_ext::input_extension;
use crate::js_runtime::extensions::layout_ext::layout_extension;
use crate::js_runtime::extensions::nav_ext::{NavSignal, nav_extension};
use crate::js_runtime::extensions::perf_ext::{PerfState, perf_extension};
use crate::js_runtime::extensions::sse_ext::{SseState, sse_extension};
use crate::js_runtime::extensions::stealth_ext::{StealthState, stealth_extension};
use crate::js_runtime::extensions::timer_ext::{TimerState, timer_extension};
use crate::js_runtime::extensions::webgl_ext::{WebGLState, webgl_extension};
use crate::js_runtime::extensions::websocket_ext::{WebSocketState, websocket_extension};
use crate::js_runtime::extensions::worker_ext::worker_extension;
use crate::js_runtime::snapshot::startup_snapshot;
use crate::js_runtime::state::DomState;
use crate::stealth::StealthProfile;
use deno_core::{JsRuntime, RuntimeOptions, SharedArrayBufferStore, v8};

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ISOLATE_SEQ: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static THREAD_ISOLATE_STACK: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Allocate a strictly monotonic isolate creation sequence ID and push it onto
/// this OS thread's live V8 isolate stack.
pub(crate) fn register_thread_isolate() -> u64 {
    let seq = NEXT_ISOLATE_SEQ.fetch_add(1, Ordering::Relaxed);
    let _ = THREAD_ISOLATE_STACK.try_with(|stack| stack.borrow_mut().push(seq));
    seq
}

/// Remove `seq` from this OS thread's live V8 isolate stack when the runtime
/// drops. Uses `try_with` so drops occurring during thread-local teardown never
/// panic with `AccessError`.
pub(crate) fn unregister_thread_isolate(seq: u64) {
    let _ = THREAD_ISOLATE_STACK.try_with(|stack| {
        let mut s = stack.borrow_mut();
        if let Some(pos) = s.iter().rposition(|&id| id == seq) {
            s.remove(pos);
        }
    });
}

/// Returns `true` iff `seq` is currently at the top of this OS thread's live V8
/// isolate stack.
pub(crate) fn is_thread_isolate_top(seq: u64) -> bool {
    THREAD_ISOLATE_STACK
        .try_with(|stack| stack.borrow().last().copied() == Some(seq))
        .unwrap_or(false)
}

/// Returns `true` iff `tail` (ordered oldest-to-newest) matches the exact top
/// suffix of this OS thread's live V8 isolate stack.
pub(crate) fn is_thread_isolate_suffix(tail: &[u64]) -> bool {
    THREAD_ISOLATE_STACK
        .try_with(|stack| stack.borrow().ends_with(tail))
        .unwrap_or(false)
}

/// Options for creating a BrowserJsRuntime.
#[derive(Default)]
pub struct BrowserRuntimeOptions {
    pub base_url: Option<url::Url>,
    pub stealth_profile: Option<StealthProfile>,
    pub stylesheets: Vec<String>,
    /// Scripts evaluated AFTER all built-in bootstraps but BEFORE any
    /// parsed-HTML `<script>` tags. Mirrors Chromium's
    /// `Page.addScriptToEvaluateOnNewDocument` CDP command — the driver
    /// uses this to carry fingerprint/capability extensions across
    /// navigations within a frame without baking them into the runtime.
    pub init_scripts: Vec<String>,
    /// Persistent storage (localStorage / sessionStorage) carried across navigations.
    pub storage: Option<HashMap<String, HashMap<String, String>>>,
    /// Optional serialized IndexedDB snapshot to hydrate before init/page scripts run.
    pub indexed_db: Option<serde_json::Value>,
    /// Optional caller-provided isolated HTTP client. When supplied, this client is
    /// installed as the thread-local JS `fetch()` / `document.cookie` client instead
    /// of creating a fresh `HttpClient::new(profile)` that would lose cookies/proxy.
    pub http_client: Option<crate::net::HttpClient>,
    /// V8 snapshot to start from, by default the one of the engine (see
    /// [`get_snapshot`](crate::js_runtime::snapshot::get_snapshot)). All isolates
    /// that live at the same time need the same one, those of workers included,
    /// and these always take the default.
    pub startup_snapshot: Option<&'static [u8]>,
    /// Whether the document satisfies cross-origin isolation requirements
    /// (COOP=same-origin AND COEP=require-corp|credentialless). Drives
    /// `self.crossOriginIsolated` and gates SAB postMessage transfer to
    /// workers — see `crates/net/src/headers.rs::is_cross_origin_isolated`.
    /// Default false (most pages are not COI).
    pub cross_origin_isolated: bool,
    /// Whether the document URL is a secure context per WICG/secure-contexts
    /// (https/wss/file or http://localhost). Drives `self.isSecureContext`
    /// and gates the ~18 secure-context-only Web Platform APIs (mediaDevices,
    /// serviceWorker, clipboard, credentials, usb, etc.) per the IDL
    /// `[SecureContext]` extended attribute. Phase 7 fix. Default false —
    /// callers (e.g. Page::from_html_with_url) classify the URL scheme.
    pub is_secure_context: bool,
    /// When `true`, install the native Rust/V8 behavioral input humanizer
    /// (`crate::stealth::humanize::install`) after WebIDL/cleanup setup and
    /// before caller `init_scripts` and document `<script>` tags execute.
    pub enable_humanize: bool,
    /// Optional multi-tab [`crate::tab_context::TabContextBinding`] connecting
    /// this runtime to a shared `BrowserContext` (`localStorage`, `IndexedDB`,
    /// `BroadcastChannel`, `window.open`/`opener`/`WindowProxy`).
    pub tab_binding: Option<crate::tab_context::TabContextBinding>,
}

/// Create a deno_core JsRuntime configured with browser extensions.
///
/// **Backward-compatibility shim.** Prefer [`create_runtime_with_signals`]
/// in new code — it also returns the per-runtime [`NavSignal`] so the
/// event loop can short-circuit when JS sets `__pendingNavigation`
/// (some sites expect a navigation to begin within a few seconds).
/// Keeps this fn for existing callers
/// that don't need the signal.
/// Default V8 heap ceiling, in MiB. Overridable via
/// `CHROMIA_HEAP_MAX_MB`.
pub const DEFAULT_HEAP_MAX_MB: usize = 4096;

/// Default initial V8 heap reservation, in MiB. Overridable via
/// `CHROMIA_HEAP_INITIAL_MB`.
///
/// Not 256 MB: that caused early-growth GC pauses on fingerprint-heavy sites,
/// where a heavy probe allocates well past 256 MB in a single pass and V8 spent
/// time compacting old space before growing the heap. 1 GB skips those early
/// compactions.
pub const DEFAULT_HEAP_INITIAL_MB: usize = 1024;

/// Resolve `(initial, max)` V8 heap limits in bytes.
///
/// Both are environment-tunable, which matters because the right ceiling is a
/// property of the deployment, not of the engine: a 512 MB container and a
/// 64 GB scraping host want very different numbers, and the previous
/// hard-coded 4 GB silently over-committed the former.
///
/// - `CHROMIA_HEAP_MAX_MB` — ceiling, default
///   [`DEFAULT_HEAP_MAX_MB`] (4 GB).
/// - `CHROMIA_HEAP_INITIAL_MB` — initial reservation, default
///   [`DEFAULT_HEAP_INITIAL_MB`] (1 GB).
///
/// Unparseable or zero values fall back to the defaults rather than failing:
/// a typo in an env var should not take down a scrape. An initial larger than
/// the max is clamped down to the max, since V8 treats that combination as a
/// hard error.
/// Resolve `(initial, max)` V8 heap limits in bytes using an injected
/// environment lookup closure (pure and race-free for tests).
pub fn resolve_heap_limits_with_lookup(lookup: impl Fn(&str) -> Option<String>) -> (usize, usize) {
    let mb_from_env = |key: &str, default_mb: usize| -> usize {
        match lookup(key) {
            Some(raw) => match raw.trim().parse::<usize>() {
                Ok(mb) if mb > 0 => mb,
                _ => {
                    tracing::warn!(
                        env = key,
                        value = %raw,
                        default_mb,
                        "ignoring unparseable/zero heap limit; using default"
                    );
                    default_mb
                }
            },
            None => default_mb,
        }
    };

    let max_mb = mb_from_env("CHROMIA_HEAP_MAX_MB", DEFAULT_HEAP_MAX_MB);
    let initial_mb = mb_from_env("CHROMIA_HEAP_INITIAL_MB", DEFAULT_HEAP_INITIAL_MB);
    let initial_mb = initial_mb.min(max_mb);

    const MIB: usize = 1024 * 1024;
    (initial_mb * MIB, max_mb * MIB)
}

pub(crate) fn heap_limits() -> (usize, usize) {
    resolve_heap_limits_with_lookup(|k| std::env::var(k).ok())
}

/// Guarantee a tokio runtime is entered for the duration of `JsRuntime`
/// construction, falling back to a process-lifetime runtime if the caller has
/// none.
///
/// Required as of `deno_core` 0.408. It captures
/// `tokio::runtime::Handle::try_current()` at isolate-registration time
/// (`runtime/jsruntime.rs`) and spawns V8's *delayed* foreground tasks — GC
/// memory-reducer tasks and friends — on that handle. When the handle is
/// `None`, `runtime/setup.rs::spawn_delayed_task` prints a diagnostic and calls
/// `std::process::abort()`. Upstream aborts rather than panics deliberately:
/// V8 invokes it from C++ frames Rust cannot unwind through.
///
/// Two things worth being precise about, because both misled the 0.1.2
/// investigation (#37):
///
/// 1. **This is not debug-only.** The abort is unconditional. Release builds
///    pass only while V8 happens not to post a delayed task in the window
///    being exercised, which is timing, not safety.
/// 2. **It is not the caller's bug to fix.** `BrowserJsRuntime::new` /
///    `with_profile` / `with_options` are synchronous public API, callable from
///    a plain `fn main` or a `#[test]`. Requiring every embedder to wrap
///    construction in a runtime would be a silent breaking change whose
///    failure mode is a process abort.
///
/// The captured handle must stay valid for the isolate's whole life, so the
/// fallback runtime is a `OnceLock` living to process exit — a temporary would
/// leave the isolate holding a handle to a dropped runtime.
pub fn ensure_tokio_context() -> Option<tokio::runtime::EnterGuard<'static>> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return None;
    }
    static FALLBACK_RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    let rt = FALLBACK_RT.get_or_init(|| {
        // Single worker + timer driver is all V8's delayed tasks need: they
        // sleep, push onto the isolate's foreground queue, and wake it. The
        // work itself is drained synchronously by our own event loop.
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .thread_name("chromia-v8-delayed")
            .build()
            .expect("failed to build fallback tokio runtime for V8 delayed tasks")
    });
    Some(rt.enter())
}

/// The extensions of every runtime.
///
/// A snapshot refers to native functions by their position in this list, so
/// pages, workers and the snapshot itself need the same one.
pub(crate) fn extensions() -> Vec<deno_core::Extension> {
    vec![
        console_extension::init(),
        crypto_extension::init(),
        dom_extension::init(),
        timer_extension::init(),
        stealth_extension::init(),
        fetch_extension::init(),
        canvas_extension::init(),
        layout_extension::init(),
        websocket_extension::init(),
        webgl_extension::init(),
        sse_extension::init(),
        input_extension::init(),
        worker_extension::init(),
        audio_extension::init(),
        perf_extension::init(),
        nav_extension::init(),
    ]
}

pub fn create_runtime(dom: Dom, options: BrowserRuntimeOptions) -> JsRuntime {
    create_runtime_with_signals(dom, options).0
}

/// Create a runtime AND return its NavSignal so the event-loop driver
/// can poll `nav.pending()` between ticks and break out of `run_until_idle`
/// the moment JS triggers a navigation. See `nav_ext.rs`.
pub fn create_runtime_with_signals(
    dom: Dom,
    options: BrowserRuntimeOptions,
) -> (JsRuntime, NavSignal) {
    let import_map_handle = crate::js_runtime::module_loader::ImportMapHandle::from_dom(
        crate::script_runner::find_import_maps(&dom),
    );
    let mut state = DomState::new(dom);
    state.stylesheets = options.stylesheets;
    if let Some(storage) = options.storage {
        state.set_storage(storage);
    }
    if let Some(ref url) = options.base_url {
        state = state.with_base_url(url.clone());
    }
    state.update_cached_rules();

    // P2 — ES-module loader for document `<script type="module">`. Resolves
    // relative specifiers + fetches the import graph through the active HTTP
    // client (honoring per-instance isolated cookie jars and proxies when
    // `options.http_client` is supplied, falling back to the shared session
    // otherwise). Built before `stealth_profile` is moved into StealthState
    // below. Without it, module SPA bundles throw SyntaxError and are dropped.
    let module_loader: Option<std::rc::Rc<dyn deno_core::ModuleLoader>> =
        options.stealth_profile.as_ref().map(|p| {
            let loader = match options.http_client.clone() {
                Some(client) => crate::js_runtime::module_loader::BrowserModuleLoader::with_client(
                    p.clone(),
                    client,
                ),
                None => crate::js_runtime::module_loader::BrowserModuleLoader::new(p.clone()),
            }
            .with_import_maps(import_map_handle.clone());
            std::rc::Rc::new(loader) as std::rc::Rc<dyn deno_core::ModuleLoader>
        });

    // Install caller-provided isolated HttpClient when available so JS fetch()
    // and document.cookie use the exact isolated cookie jar and proxy config
    // instead of clobbering FETCH_CLIENT with a fresh HttpClient::new(profile).
    let fetch_state = if let Some(ref client) = options.http_client {
        crate::js_runtime::extensions::fetch_ext::set_fetch_client(client.clone());
        FetchState::new(Some(client.clone()))
    } else {
        match &options.stealth_profile {
            Some(profile) => {
                crate::js_runtime::extensions::fetch_ext::init_fetch_client(profile);
                FetchState::with_profile(profile)
            }
            None => FetchState::new(None),
        }
    };

    let stealth_state = StealthState::new_with_flags(
        options.stealth_profile,
        options.cross_origin_isolated,
        options.is_secure_context,
    );

    // Match Chrome 147's renderer heap budget. V8's default ~1.5 GB OOMs
    // on sites that build very large fingerprint payloads (a heavy
    // fingerprint probe hits `Builtins_ArrayPrototypePush` OOM at ~1.8 GB
    // on macOS arm64 — the engine is collecting hundreds of thousands of
    // property descriptors across every WebIDL interface). Real Chrome on
    // a desktop has 4 GB+ available per renderer; we mirror that.
    //
    let (heap_initial, heap_max) = heap_limits();
    let create_params = deno_core::v8::CreateParams::default().heap_limits(heap_initial, heap_max);

    // Must outlive the `JsRuntime::new` call below — deno_core captures the
    // current tokio handle during isolate registration. See
    // `ensure_tokio_context`.
    let _tokio_guard = ensure_tokio_context();

    let mut runtime = JsRuntime::new(RuntimeOptions {
        extensions: extensions(),
        startup_snapshot: options.startup_snapshot.or_else(startup_snapshot),
        create_params: Some(create_params),
        // Enables postMessage transfer of SharedArrayBuffer between isolates.
        // The SAB *constructor* is always exposed by V8; we gate transfer
        // separately on `cross_origin_isolated`.
        shared_array_buffer_store: Some(SharedArrayBufferStore::default()),
        module_loader,
        inspector: crate::perf_profile::cpu_enabled(),
        ..Default::default()
    });

    // Per-runtime NavSignal — populated by JS via op_set_pending_nav,
    // consumed by BrowserEventLoop to short-circuit run_until_idle.
    let nav_signal = NavSignal::new();

    // Insert states into OpState
    let initial_base_url = options.base_url.as_ref().map(|u| u.as_str().to_string());
    runtime.op_state().borrow_mut().put(state);
    runtime.op_state().borrow_mut().put(import_map_handle);
    runtime
        .op_state()
        .borrow_mut()
        .put(crate::js_runtime::internal_state::InternalPageState::new(
            initial_base_url,
        ));
    runtime.op_state().borrow_mut().put(TimerState::new());
    runtime.op_state().borrow_mut().put(PerfState::new());
    runtime
        .op_state()
        .borrow_mut()
        .put(crate::js_runtime::extensions::input_ext::BehaviorRngState::from_env_or_random());
    runtime.op_state().borrow_mut().put(nav_signal.clone());
    runtime.op_state().borrow_mut().put(stealth_state);
    runtime.op_state().borrow_mut().put(fetch_state);
    runtime.op_state().borrow_mut().put(CanvasState::new());
    runtime.op_state().borrow_mut().put(WebSocketState::new());
    runtime.op_state().borrow_mut().put(WebGLState::new());
    runtime.op_state().borrow_mut().put(SseState::new());
    // Per-Page worker-ownership tracker — every `new Worker(...)` push
    // its id here so `Page::drop` can reap orphans (see
    // `extensions::worker_ext::drain_owned_workers`).
    runtime
        .op_state()
        .borrow_mut()
        .put(crate::js_runtime::extensions::worker_ext::WorkerOwnership::default());
    if let Some(binding) = options.tab_binding {
        if let Some(ref url) = options.base_url {
            binding
                .context
                .update_tab_location(&binding.tab_id, url.as_str());
        }
        runtime.op_state().borrow_mut().put(binding);
    }

    // Capture the GENUINE `Function.prototype.toString` (pure V8 API, zero JS
    // eval, zero `Symbol.for(...)` leaks) before native WebIDL installation.
    let orig_fp_tostring: Option<deno_core::v8::Global<deno_core::v8::Function>> = {
        let __ctx = runtime.main_context();
        v8::scope_with_context!(scope, runtime.v8_isolate(), __ctx);
        crate::js_runtime::native_fns::capture_original_fp_tostring(scope)
    };

    // IframeRealmStore: holds child-realm metadata for legacy op callers.
    {
        let mut realm_store = crate::js_runtime::native_fns::IframeRealmStore::new();
        realm_store.orig_fp_tostring = orig_fp_tostring;
        realm_store.native_tag_sym = None;
        runtime.op_state().borrow_mut().put(realm_store);
    }

    // Unified Zero-JS native WebIDL installation (Waves 1..10) + post-install
    // hooks + native stealth/SC/profile cleanup. Identical for both cold start
    // and zero-BOOTSTRAP_JS V8 snapshot restore.
    {
        let __ctx = runtime.main_context();
        v8::scope_with_context!(scope, runtime.v8_isolate(), __ctx);
        crate::js_runtime::webidl::install_wave1(scope);
        crate::js_runtime::webidl::install_wave2(scope, false);
        crate::js_runtime::webidl::install_wave3a(scope, false);
        crate::js_runtime::webidl::install_wave3b(scope, false);
        crate::js_runtime::webidl::install_wave4(scope, false);
        crate::js_runtime::webidl::install_wave5(scope, false);
        crate::js_runtime::webidl::install_wave6(scope, false);
        crate::js_runtime::webidl::install_wave7(scope, false);
        crate::js_runtime::webidl::install_wave8(scope, false);
        crate::js_runtime::webidl::install_wave9(scope, false);
        crate::js_runtime::webidl::install_wave10(scope, false);
        crate::js_runtime::webidl::install_post_bootstrap(scope);
        crate::js_runtime::webidl::stealth_cleanup::run_cleanup(scope, false);
    }

    // Hydrate persisted IndexedDB snapshot directly into Rust `OpState` after
    // native setup/cleanup and before humanizer, init scripts, or `<script>` tags.
    if let Some(ref idb_snapshot) = options.indexed_db {
        let op_state = runtime.op_state();
        let mut op_state = op_state.borrow_mut();
        if let Err(e) =
            crate::js_runtime::webidl::indexeddb::import_state(&mut op_state, idb_snapshot)
        {
            tracing::warn!(error = %e, "IndexedDB snapshot hydration failed");
        }
    }

    // Install native Rust/V8 behavioral input humanizer when requested.
    // During initial navigation load (`readyState === "loading"`), only seeds
    // the private historical tap + `focusin` binding and defers ambient mouse
    // cycles unless the document is flagged as an anti-bot challenge.
    if options.enable_humanize {
        let __ctx = runtime.main_context();
        v8::scope_with_context!(scope, runtime.v8_isolate(), __ctx);
        crate::stealth::humanize::install_for_navigation(scope);
    }

    // Run caller-provided init scripts after built-in cleanup.
    // These run in order before any <script> tags parsed from HTML.
    //
    // Script name is `<anonymous>` (V8's eval-default tag) to avoid
    // leaking chromia identifiers in Error.stack frames if a
    // site script overrides Error.prepareStackTrace and bypasses our
    // filter. An earlier trace exposed a frame like
    // `at h (<init_script_0>:51:34)`, leaking the script index — which
    // real Chrome would not show. Both index and the `init_script` tag
    // are now scrubbed.
    for code in options.init_scripts.iter() {
        if let Err(e) = runtime.execute_script("<anonymous>", code.clone()) {
            tracing::warn!(error = %e, "init script failed");
        }
    }
    if !options.init_scripts.is_empty() {
        let context = runtime.main_context();
        v8::scope_with_context!(scope, runtime.v8_isolate(), context);
        crate::js_runtime::webidl::stealth_cleanup::keep_interfaces(scope);
    }

    (runtime, nav_signal)
}

/// Create a minimal JsRuntime suitable for a Web Worker.
///
/// Its global scope has no DOM, layout or input APIs. It DOES have canvas
/// (for `OffscreenCanvas`, which sites use inside workers per the WHATWG
/// spec), console, crypto, timers, fetch, and the worker-side ops.
/// `is_secure_context` is inherited from the spawning document: a Worker is a
/// secure context iff its owner is (HTML spec §"secure context"). Without this,
/// the worker realm defaulted to insecure and `cleanup_bootstrap.js` stripped
/// `crypto.subtle` / `crypto.randomUUID` — which silently broke any worker doing
/// SHA-256 proof-of-work (a common pattern in challenge scripts that run in workers).
pub fn create_worker_runtime(
    profile: Option<StealthProfile>,
    is_secure_context: bool,
) -> JsRuntime {
    // Same requirement as the page runtime — worker realms are built on their
    // own threads, which may not have a runtime entered. See
    // `ensure_tokio_context`.
    let _tokio_guard = ensure_tokio_context();

    let mut runtime = JsRuntime::new(RuntimeOptions {
        extensions: extensions(),
        startup_snapshot: startup_snapshot(),
        ..Default::default()
    });

    // The state that the ops of the extensions expect.
    runtime
        .op_state()
        .borrow_mut()
        .put(crate::js_runtime::internal_state::InternalPageState::default());
    runtime.op_state().borrow_mut().put(TimerState::new());
    runtime.op_state().borrow_mut().put(FetchState::new(None));
    runtime.op_state().borrow_mut().put(CanvasState::new());
    // PerfState is required by perf_extension's ops. Without it,
    // worker code that calls `performance.now()` or similar panics
    // inside gotham_state with "required type ... is not present".
    runtime.op_state().borrow_mut().put(PerfState::default());
    runtime.op_state().borrow_mut().put(WebSocketState::new());
    runtime.op_state().borrow_mut().put(WebGLState::new());
    runtime.op_state().borrow_mut().put(SseState::new());
    runtime.op_state().borrow_mut().put(NavSignal::new());
    runtime
        .op_state()
        .borrow_mut()
        .put(crate::js_runtime::extensions::input_ext::BehaviorRngState::from_env_or_random());
    // Inject DomState even in workers (stubbed) to hold the stealth profile
    // so op_has_stealth_profile() works in the worker isolate.
    let mut dom_state = DomState::new(crate::dom::Dom::new());
    dom_state.stealth_profile = profile.clone();
    runtime.op_state().borrow_mut().put(dom_state);

    // StealthState must also carry the profile so op_get_profile_value
    // returns the correct values inside the worker context. is_secure_context
    // is inherited from the parent document so [SecureContext] APIs
    // (crypto.subtle, crypto.randomUUID) survive cleanup_bootstrap in workers
    // spawned from secure (https / blob:https) pages.
    runtime
        .op_state()
        .borrow_mut()
        .put(StealthState::new_with_flags(
            profile,
            false,
            is_secure_context,
        ));
    // Allow nested `new Worker(...)` from inside a Worker isolate to track and
    // reap child worker threads on exit.
    runtime
        .op_state()
        .borrow_mut()
        .put(crate::js_runtime::extensions::worker_ext::WorkerOwnership::default());

    // Install Zero-JS native WebIDL interfaces (Waves 1..10, worker-exposed
    // subset) + post-install hooks + native stealth/SC/Deno cleanup — zero JS
    // bootstrap evaluation in Worker isolates.
    {
        let __ctx = runtime.main_context();
        v8::scope_with_context!(scope, runtime.v8_isolate(), __ctx);
        crate::js_runtime::webidl::install_wave1(scope);
        crate::js_runtime::webidl::install_wave2(scope, true);
        crate::js_runtime::webidl::install_wave3a(scope, true);
        crate::js_runtime::webidl::install_wave3b(scope, true);
        crate::js_runtime::webidl::install_wave4(scope, true);
        crate::js_runtime::webidl::install_wave5(scope, true);
        crate::js_runtime::webidl::install_wave6(scope, true);
        crate::js_runtime::webidl::install_wave7(scope, true);
        crate::js_runtime::webidl::install_wave8(scope, true);
        crate::js_runtime::webidl::install_wave9(scope, true);
        crate::js_runtime::webidl::install_wave10(scope, true);
        crate::js_runtime::webidl::install_post_bootstrap(scope);
        crate::js_runtime::webidl::stealth_cleanup::run_cleanup(scope, true);
    }

    runtime
}
