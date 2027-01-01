//! Native V8 WebIDL interfaces (`v8::FunctionTemplate` + `v8::Signature`).
//!
//! Replaces JS-injected shims for standard WHATWG/W3C Web Platform APIs with
//! genuine V8 API functions stored in a per-isolate [`store::WebIdlStore`].
//! Every constructor, prototype method, getter/setter, and static method is
//! natively `[native code]` with zero JS source text, enforces WebIDL receiver
//! brand checks (`Illegal invocation`), and can be instantiated cleanly into
//! both the main window realm and child iframe realms.

pub mod abort;
pub mod audio;
pub mod blob;
pub mod builder;
pub mod cache_storage;
pub mod canvas;
pub mod clone_encoding;
pub mod collections;
pub mod console;
pub mod crypto;
pub mod cssom;
pub mod dom;
pub mod dom_exception;
pub mod encoding;
pub mod events;
pub mod events_ui;
pub mod fetch_fn;
pub mod fetch_types;
pub mod form_data;
pub mod geometry;
pub mod headers;
pub mod indexeddb;
pub mod intl_date;
pub mod lazy;
pub mod media_rtc;
pub mod messaging;
pub mod navigation;
pub mod navigator;
pub mod net_apis;
pub mod observers;
pub mod performance;
pub mod range;
pub mod speech;
pub mod stealth_cleanup;
pub mod storage;
pub mod store;
pub mod streams;
pub mod surface_stubs;
pub mod timers;
pub mod url;
pub mod url_search_params;
pub mod webgl;
pub mod webgpu;
pub mod window_env;
pub mod workers;

use builder::install_template_on_global;
use deno_core::v8;
use store::WebIdlStore;

/// Build and register all Wave 1 native WebIDL `v8::FunctionTemplate`s on the
/// isolate and install their constructors into the current (main) context.
///
/// Must be called on a fresh runtime context (before JS bootstraps when not
/// restoring from snapshot, or after restore when snapshot is enabled).
pub fn install_wave1(scope: &mut v8::PinScope) {
    WebIdlStore::ensure(scope);
    dom_exception::install(scope);
    events::install(scope);
    abort::install(scope);
    blob::install(scope);
    url_search_params::install(scope);
    url::install(scope);
    encoding::install(scope);
    headers::install(scope);
    form_data::install(scope);
    fetch_types::install(scope);
}

/// Build and register all Wave 2 native WebIDL `v8::FunctionTemplate`s on the
/// isolate and install them into the current context.
///
/// When `is_worker` is `true`, `[Exposed=Window]`-only interfaces (`History`,
/// `Location`, `Storage`, `StorageEvent`, `Mutation*`, `Resize*`,
/// `Intersection*`, `PerformanceNavigationTiming`, `WebKitCSSMatrix`,
/// `WebKitMutationObserver`) are NOT registered or installed so they never
/// leak into `DedicatedWorkerGlobalScope`.
pub fn install_wave2(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    geometry::install(scope, is_worker);
    messaging::install(scope, is_worker);
    navigation::install(scope, is_worker);
    storage::install(scope, is_worker);
    observers::install(scope, is_worker);
    performance::install(scope, is_worker);
}

/// Build and register all Wave 3A native WebIDL `v8::FunctionTemplate`s on the
/// isolate and install them into the current context.
///
/// Every Wave 3A interface (Collections, Range & Selection, CSSOM, Web Audio,
/// Speech + webkit Audio aliases) is `[Exposed=Window]` ONLY and is completely
/// skipped when `is_worker == true`.
pub fn install_wave3a(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    WebIdlStore::ensure(scope);
    collections::install(scope, is_worker);
    range::install(scope, is_worker);
    cssom::install(scope, is_worker);
    audio::install(scope, is_worker);
    speech::install(scope, is_worker);
}

/// Build and register all Wave 3B native WebIDL Core DOM `v8::FunctionTemplate`s
/// (17 Window-only interfaces: `Node`, `Attr`, `NamedNodeMap`, `DOMStringMap`,
/// `CharacterData`, `Text`, `Comment`, `DocumentType`, `DocumentFragment`,
/// `ShadowRoot`, `Element`, `HTMLElement`, `SVGElement`, `HTMLTemplateElement`,
/// `HTMLIFrameElement`, `Document`, `HTMLDocument`) and install them into the
/// current context. Completely skipped when `is_worker == true`.
pub fn install_wave3b(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    WebIdlStore::ensure(scope);
    dom::install(scope, is_worker);
}

/// Build and register all Wave 4 native WebIDL `v8::FunctionTemplate`s
/// (18 `[Exposed=(Window,Worker)]` interfaces: 13 Streams + 2 Compression
/// Streams + 3 WebCrypto) and install them into the current context (both
/// Window and DedicatedWorker realms).
pub fn install_wave4(scope: &mut v8::PinScope, _is_worker: bool) {
    WebIdlStore::ensure(scope);
    streams::install(scope);
    crypto::install(scope);
    canvas::install_path2d(scope);
}

/// Build and register all Wave 5 native WebIDL interfaces and globals
/// (`console`, Timers + `IdleDeadline`, `structuredClone` / `atob` / `btoa` /
/// `ImageBitmap` / `createImageBitmap`, and the full UI & DOM `Event`
/// hierarchy) into the current context.
pub fn install_wave5(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    console::install(scope);
    timers::install(scope, is_worker);
    clone_encoding::install(scope);
    events_ui::install(scope, is_worker);
}

/// Build and register all Wave 6 native WebIDL interfaces and globals
/// (`fetch()`, `XMLHttpRequest*`, `WebSocket`, `EventSource`,
/// `BroadcastChannel`, full IndexedDB engine, `Cache`, `CacheStorage`,
/// `StorageManager`, `CookieStore`, `CookieChangeEvent`) into the current
/// context.
///
/// `[Exposed=Window]`-only interfaces (`CookieStore`, `CookieChangeEvent`,
/// `cookieStore`) are skipped when `is_worker == true`.
pub fn install_wave6(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    fetch_fn::install(scope, is_worker);
    net_apis::install(scope, is_worker);
    indexeddb::install(scope, is_worker);
    cache_storage::install(scope, is_worker);
}

/// Build and register all Wave 7 native WebIDL interfaces and globals
/// (Canvas2D & OffscreenCanvas, WebGL 1 & 2, Fonts / Media / WebRTC, and
/// WebGPU) into the current context.
///
/// `[Exposed=Window]`-only interfaces (`CanvasRenderingContext2D`,
/// `FontFaceSetLoadEvent`, `MediaStream*`, `MediaRecorder`, `BlobEvent`,
/// `MediaSession`, `MediaMetadata`, `MediaDevices`, `MediaDeviceInfo`,
/// `InputDeviceInfo`, `TimeRanges`, `MediaError`, and Window-only `RTC*`) are
/// skipped when `is_worker == true`.
pub fn install_wave7(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    canvas::install(scope, is_worker);
    webgl::install(scope, is_worker);
    media_rtc::install(scope, is_worker);
    webgpu::install(scope, is_worker);
}

/// Build and register all Wave 8 native WebIDL DOM interfaces (all 153
/// `[Exposed=Window]`-only interfaces: HTML elements, Forms & ValidityState,
/// CustomElementRegistry, SVG hierarchy, MathML/XML/DOMParser/XMLSerializer,
/// and native SPA loader op capture). Completely skipped when
/// `is_worker == true`.
pub fn install_wave8(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    WebIdlStore::ensure(scope);
    dom::install_wave8(scope, is_worker);
}

/// Build and register all Wave 9 native WebIDL interfaces (`InterfaceId
/// 425..=509`: `Window`/`WindowProperties`/`Screen`/`VisualViewport`/`BarProp`/
/// `External`/`chrome`/Window APIs, full `Navigator` & `WorkerNavigator`
/// ecosystem, native `Intl`/`Date` timezone/locale wrappers, and native
/// `Worker`/`SharedWorker`/`WorkerGlobalScope`/`ServiceWorker*`) into the
/// current Window or Worker realm.
pub fn install_wave9(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    window_env::install(scope, is_worker);
    navigator::install(scope, is_worker);
    intl_date::install(scope, is_worker);
    workers::install(scope, is_worker);
}

/// Build and register Wave 10: table-driven native Chrome 148 surface stubs
/// (`surface_stubs`, including `NodeFilter`, `webkit*` aliases, and Window `on*`
/// slots) and native stealth slots + genuine `Function.prototype.toString`
/// (`stealth_cleanup`), retiring all remaining JS bootstrap files completely.
pub fn install_wave10(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    surface_stubs::install(scope, is_worker);
    stealth_cleanup::install_stealth_slots(scope);
}

/// Unified profile-guided fast-boot installation for `BrowserJsRuntime` and
/// Worker runtimes (Track N1).
///
/// Installs core hot-path WebIDL interfaces eagerly while registering all 17
/// heavy auxiliary interface families (`WebGL`, `WebGPU`, `Media/WebRTC`,
/// `Canvas2D`, `SVG` 71-element hierarchy, `Forms`, `MathML/XML`, `Audio`,
/// `Speech`, `Streams`, `EventsUi`, `NetApis`, `IndexedDB`, `CacheStorage`,
/// `Geometry`, `NavCapabilities`, `WindowExtras`) and all 401 Wave 10 surface
/// stubs as native V8 lazy data properties (`set_lazy_data_property_with_data`).
/// Runs `[SecureContext]` gating ONCE (eliminating duplicate boot passes).
pub fn install_all_for_runtime(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    WebIdlStore::set_worker_flag(scope, is_worker);

    // Wave 1 (core foundational events, URL, Blob, Encoding, Headers, Fetch types)
    install_wave1(scope);

    // Wave 2 (eager: messaging, navigation, storage, observers, performance; lazy: geometry)
    messaging::install(scope, is_worker);
    navigation::install(scope, is_worker);
    storage::install(scope, is_worker);
    observers::install(scope, is_worker);
    performance::install(scope, is_worker);

    // Wave 3A (eager: collections, range, cssom; lazy: audio, speech + speech accessor)
    if !is_worker {
        collections::install(scope, false);
        range::install(scope, false);
        cssom::install(scope, false);
        speech::install_global_accessor_only(scope, false);
    }

    // Wave 3B (core DOM tree, Window-only)
    if !is_worker {
        dom::install(scope, false);
    }

    // Wave 4 (eager: crypto, Path2D; lazy: streams)
    crypto::install(scope);
    canvas::install_path2d(scope);

    // Wave 5 (eager: console, timers, clone_encoding; lazy: events_ui)
    console::install(scope);
    timers::install(scope, is_worker);
    clone_encoding::install(scope);

    // Wave 6 (eager: fetch_fn + net_apis Deno op capture + indexedDB/caches accessors)
    fetch_fn::install(scope, is_worker);
    net_apis::capture_ops_eager(scope, is_worker);
    indexeddb::install_global_accessor_only(scope);
    cache_storage::install_accessors_only(scope, is_worker);

    // Wave 7 (lazy: canvas, webgl, media_rtc, webgpu + fonts accessor)
    media_rtc::install_accessors_only(scope, is_worker);

    // Wave 8 (eager: html_elements, custom_elements, spa_loader; lazy: forms, svg, mathml_xml)
    if !is_worker {
        dom::install_wave8_core_only(scope);
    }

    // Wave 9 (eager: core Window/Screen/Viewport, core Navigator shell, intl_date, workers)
    window_env::install_core_only(scope, is_worker);
    navigator::install_core_only(scope, is_worker);
    intl_date::install(scope, is_worker);
    workers::install(scope, is_worker);

    // Register all 17 deferred lazy WebIDL groups as native V8 lazy data properties
    // BEFORE Wave 10 surface stubs so Wave 10 skips already-defined names cleanly.
    lazy::register_all_lazy_groups(scope, is_worker);

    // Wave 10 (lazy surface stubs + stealth slots)
    surface_stubs::install(scope, is_worker);
    stealth_cleanup::install_stealth_slots(scope);

    // Post-bootstrap hooks + minimal remaining `[SecureContext]` sync (only for
    // subsystems that don't apply SC during install: `crypto` & `workers`;
    // `lazy`, `surface_stubs`, `window_env`, `navigator`, and `cache_storage`
    // already applied SC once above) + streamlined cleanup.
    canvas::install_post_bootstrap(scope);
    media_rtc::install_post_bootstrap(scope);
    if WebIdlStore::get_template(scope, store::InterfaceId::Document).is_some() {
        dom::spa_loader::install_post_bootstrap(scope);
    }
    let is_secure = {
        let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<crate::js_runtime::extensions::stealth_ext::StealthState>()
            .map(|s| s.is_secure_context)
            .unwrap_or(true)
    };
    crypto::apply_secure_context(scope, is_secure);
    workers::apply_secure_context(scope, is_secure);
    stealth_cleanup::run_cleanup_after_bootstrap(scope, is_worker);
}

/// Apply Chrome-148-accurate `[SecureContext]` gating across all native WebIDL
/// subsystems (`Crypto`/`SubtleCrypto`/`CryptoKey`, Wave 6
/// `Cache`/`CacheStorage`/`caches`/`StorageManager`/`CookieStore`/
/// `CookieChangeEvent`/`cookieStore`, Wave 7 `MediaDevices`/`MediaDeviceInfo`
/// + full WebGPU surface, Wave 9 Window/Navigator/Worker secure surfaces, and
/// Wave 10 table-driven surface stubs).
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    crypto::apply_secure_context(scope, is_secure);
    events_ui::apply_secure_context(scope, is_secure);
    stealth_cleanup::apply_ios_device_event_permissions(scope);
    cache_storage::apply_secure_context(scope, is_secure);
    media_rtc::apply_secure_context(scope, is_secure);
    webgpu::apply_secure_context(scope, is_secure);
    window_env::apply_secure_context(scope, is_secure);
    navigator::apply_secure_context(scope, is_secure);
    workers::apply_secure_context(scope, is_secure);
    lazy::apply_secure_context(scope, is_secure);
    surface_stubs::apply_secure_context(scope, is_secure);
}

/// Install all already-registered Wave 1 native WebIDL constructors into the
/// CURRENT `v8::Context` (used for child iframe realms in
/// `native_fns::create_child_realm` and post-bootstrap re-binding).
///
/// Each context receives its own realm-distinct constructor and prototype
/// objects backed by the isolate's shared `v8::FunctionTemplate`s, and runs all
/// registered per-context prototype/symbol hooks (e.g. `DOMException.prototype`
/// -> `Error.prototype`, `Symbol.iterator` aliases).
pub fn install_in_current_context(scope: &mut v8::PinScope) {
    let ids = WebIdlStore::registered_interfaces(scope);
    if ids.is_empty() {
        return;
    }
    for id in ids {
        install_template_on_global(scope, id);
    }
    for hook in WebIdlStore::context_hooks(scope) {
        hook(scope);
    }
}

/// Post-install native integration run after Waves 1–10:
/// - Wires Wave 7/8 post-install hooks (`HTMLCanvasElement`, `FontFaceSet` /
///   Navigator media accessors, and `spa_loader`).
/// - Applies `[SecureContext]` gating once across all eager & lazy WebIDL
///   subsystems.
///
/// Note: All native singletons (`visualViewport`, `documentPictureInPicture`,
/// `screen.orientation`, `navigator.{connection,bluetooth,serviceWorker,
/// clipboard,usb,hid,serial,virtualKeyboard,devicePosture,windowControlsOverlay}`)
/// natively inherit `EventTarget` (and `navigator.permissions` stamps
/// `host_et_key` lazily upon creation), avoiding eager singleton allocation at
/// boot.
pub fn install_post_bootstrap(scope: &mut v8::PinScope) {
    canvas::install_post_bootstrap(scope);
    media_rtc::install_post_bootstrap(scope);
    if WebIdlStore::get_template(scope, store::InterfaceId::Document).is_some() {
        dom::spa_loader::install_post_bootstrap(scope);
    }

    // Apply `[SecureContext]` gating across all native WebIDL subsystems
    // (matching `StealthState.is_secure_context`).
    let is_secure = {
        let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<crate::js_runtime::extensions::stealth_ext::StealthState>()
            .map(|s| s.is_secure_context)
            .unwrap_or(true)
    };
    apply_secure_context(scope, is_secure);
}

/// Clear transient per-document native WebIDL state (event listeners,
/// `History` stack/`scrollRestoration`, Observer registries, `Performance`
/// user marks/measures/observers, `Selection`, CSSOM computed-style cache, and
/// `SpeechSynthesis`) when a pooled `Page` is reset for warm reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    events::reset_for_reuse(scope);
    console::reset_for_reuse(scope);
    timers::reset_for_reuse(scope);
    navigation::reset_for_reuse(scope);
    observers::reset_for_reuse(scope);
    performance::reset_for_reuse(scope);
    range::reset_for_reuse(scope);
    cssom::reset_for_reuse(scope);
    speech::reset_for_reuse(scope);
    dom::reset_for_reuse(scope);
    dom::reset_wave8_for_reuse(scope);
    events_ui::reset_for_reuse(scope);
    crypto::reset_for_reuse(scope);
    fetch_fn::reset_for_reuse(scope);
    if lazy::is_group_materialized(scope, lazy::LazyGroup::NetApis) {
        net_apis::reset_for_reuse(scope);
    }
    indexeddb::reset_for_reuse(scope);
    cache_storage::reset_for_reuse(scope);
    if lazy::is_group_materialized(scope, lazy::LazyGroup::Canvas) {
        canvas::reset_for_reuse(scope);
    }
    if lazy::is_group_materialized(scope, lazy::LazyGroup::WebGl) {
        webgl::reset_for_reuse(scope);
    }
    media_rtc::reset_for_reuse(scope);
    webgpu::reset_for_reuse(scope);
    window_env::reset_for_reuse(scope);
    navigator::reset_for_reuse(scope);
    intl_date::reset_for_reuse(scope);
    workers::reset_for_reuse(scope);
    lazy::reset_for_reuse(scope);
    surface_stubs::reset_for_reuse(scope);
    stealth_cleanup::reset_for_reuse(scope);
    crate::stealth::humanize::reset_buffer(scope);
}

/// Drop all isolate slots that hold `v8::Weak<v8::Object>` handles **before**
/// `v8::OwnedIsolate::drop` nulls `isolate_handle`.
///
/// In `v8 158.1.0`, `prepare_annex_for_dispose` nulls `isolate_handle` before
/// dropping annex slots, which causes `v8::Weak::drop` to skip
/// `v8__Global__Reset` while freeing `Box<WeakData<T>>`; `v8__Isolate__Dispose`
/// then runs final GC weak callbacks against freed memory (SIGABRT/UAF).
/// Removing these slots while `isolate_handle` is still live ensures every
/// `v8::Weak::drop` cleanly unregisters its finalizer with V8.
pub fn dispose_isolate_weak_slots(isolate: &mut v8::Isolate) {
    let _ = isolate.remove_slot::<observers::ObserverRegistry>();
    let _ = isolate.remove_slot::<dom::wrapper::DomWrapperCache>();
    let _ = isolate.remove_slot::<media_rtc::MediaSourceUrlRegistry>();
    let _ = isolate.remove_slot::<store::WebIdlStore>();
}

type BroadcastDeliverFn = fn(&mut v8::PinScope, &str, &str, &[u8]);
type WindowMsgDeliverFn = fn(&mut v8::PinScope, &str, &str, &str, &[u8]);

#[derive(Default)]
struct CrossTabDispatchers {
    on_broadcast: Option<BroadcastDeliverFn>,
    on_window_msg: Option<WindowMsgDeliverFn>,
}

/// Register the per-isolate cross-tab `BroadcastChannel` delivery callback
/// (invoked from `net_apis::broadcast_channel::install`).
pub fn register_cross_tab_broadcast_handler(scope: &mut v8::PinScope, handler: BroadcastDeliverFn) {
    if scope.get_slot::<CrossTabDispatchers>().is_none() {
        scope.set_slot(CrossTabDispatchers::default());
    }
    if let Some(d) = scope.get_slot_mut::<CrossTabDispatchers>() {
        d.on_broadcast = Some(handler);
    }
}

/// Register the per-isolate cross-tab `WindowProxy.postMessage` delivery
/// callback (invoked from `window_env::install`).
pub fn register_cross_tab_window_msg_handler(
    scope: &mut v8::PinScope,
    handler: WindowMsgDeliverFn,
) {
    if scope.get_slot::<CrossTabDispatchers>().is_none() {
        scope.set_slot(CrossTabDispatchers::default());
    }
    if let Some(d) = scope.get_slot_mut::<CrossTabDispatchers>() {
        d.on_window_msg = Some(handler);
    }
}

/// Drain all queued [`crate::tab_context::CrossTabEvent`]s for this tab's
/// [`crate::tab_context::TabContextBinding`] and dispatch them natively into V8.
///
/// Lock-free no-op when unbound or when the inbox is empty.
pub fn drain_cross_tab_events(scope: &mut v8::PinScope) -> usize {
    let binding = {
        let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<crate::tab_context::TabContextBinding>()
            .cloned()
    };
    let Some(binding) = binding else {
        return 0;
    };
    let events_batch = binding.context.drain_tab_events(&binding.tab_id);
    if events_batch.is_empty() {
        return 0;
    }
    let (on_broadcast, on_window_msg) = scope
        .get_slot::<CrossTabDispatchers>()
        .map(|d| (d.on_broadcast, d.on_window_msg))
        .unwrap_or((None, None));

    let mut dispatched = 0usize;
    for ev in events_batch {
        if binding.context.is_tab_closed(&binding.tab_id) {
            break;
        }
        match ev {
            crate::tab_context::CrossTabEvent::Storage {
                origin,
                url,
                key,
                old_value,
                new_value,
            } => {
                storage::deliver_cross_tab_storage(
                    scope,
                    &origin,
                    &url,
                    key.as_deref(),
                    old_value.as_deref(),
                    new_value.as_deref(),
                );
                dispatched += 1;
            }
            crate::tab_context::CrossTabEvent::BroadcastMessage {
                origin,
                channel_name,
                payload,
            } => {
                if let Some(cb) = on_broadcast {
                    cb(scope, &origin, &channel_name, &payload);
                    dispatched += 1;
                }
            }
            crate::tab_context::CrossTabEvent::WindowMessage {
                source_tab_id,
                source_origin,
                target_origin,
                payload,
            } => {
                if let Some(cb) = on_window_msg {
                    cb(
                        scope,
                        &source_tab_id,
                        &source_origin,
                        &target_origin,
                        &payload,
                    );
                    dispatched += 1;
                }
            }
            crate::tab_context::CrossTabEvent::TabClosed { .. } => {}
        }
    }
    dispatched
}
