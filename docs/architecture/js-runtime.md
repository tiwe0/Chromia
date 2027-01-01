# JavaScript Runtime (`crates/chromia/src/js_runtime/`)

> **Language**: English | [简体中文](../zh-CN/architecture/js-runtime.md)

Chromia embeds **V8 `158.1.0`** via **`deno_core 0.415`** (MIT) with a **100% native Zero-JS WebIDL layer**: every browser constructor, prototype method, accessor, and DOM interface is built directly from `v8::FunctionTemplate` + `v8::Signature` in Rust, with **zero `.js` bootstrap files** under `crates/chromia/src/`.

---

## Module Architecture

```text
crates/chromia/src/js_runtime/
├── mod.rs                # BrowserJsRuntime wrapper + Drop calling dispose_isolate_weak_slots
├── runtime.rs            # Isolate creation, snapshot restore
├── heap.rs               # Heap limits; stops a page that reaches its limit
├── script_cache.rs       # Scripts and their compiled code, shared by pages that cannot learn from it about each other
├── snapshot.rs           # V8 startup snapshot builder + disk cache (ON by default)
├── state.rs              # DomState (DOM arena handle, base_url, storage, IndexedDB snapshots)
├── internal_state.rs     # Pure-Rust InternalPageState in OpState (zero window.* baggage)
├── module_loader.rs      # ES module loader backed by net::HttpClient
├── deliveries.rs         # Messages of workers, sockets and event streams, each in a task of its own
├── native_fns.rs         # Child realm creation + native runtime helpers
├── utils.rs              # Shared V8 conversion utilities
├── extensions/           # deno_core #[op2] extensions (16 focused op modules)
│   ├── dom_ext.rs, nav_ext.rs, fetch_ext/, websocket_ext.rs
│   ├── timer_ext.rs, perf_ext.rs, console_ext.rs, crypto_ext.rs, audio_ext.rs
│   ├── canvas_ext.rs, webgl_ext.rs, layout_ext.rs, input_ext.rs, stealth_ext.rs
│   └── worker_ext.rs     # Thread-isolated Web Workers + process-wide BlobRegistry
└── webidl/               # Zero-JS native WebIDL engine (full browser API surface)
    ├── mod.rs            # Native interface installation, apply_secure_context, reset_for_reuse, dispose_isolate_weak_slots
    ├── store/            # Per-isolate WebIdlStore + InterfaceId hierarchy + brand checks
    ├── builder/          # InterfaceBuilder, ReflectAttr table reflection, v8::Private helpers
    ├── dom/              # Arena-backed Node/Element/Document/ShadowRoot/HTML*/SVG*/Forms/FileList
    │   ├── iframe_realm/ # Same-origin v8::Context child realms + frame_bridge
    │   └── spa_loader/   # Parallel async H2 dynamic <script> loader + HTML ordered queue
    ├── events/ & events_ui/ # EventTarget dispatch + trusted UI/Pointer/Mouse/Keyboard events
    ├── timers/           # setTimeout/setInterval/rAF/rIC + negative internal macrotask IDs
    ├── media_rtc/        # MediaSource / SourceBuffer / SourceBufferList / MediaSourceUrlRegistry / WebRTC
    ├── url/ & blob/      # WHATWG URL, Blob/File, URL.createObjectURL(Blob|File|MediaSource)
    ├── indexeddb/ & storage/ & cache_storage/ # Persistent IndexedDB, Storage, Cache API
    ├── canvas/ & webgl/ & webgpu/ & audio/    # Graphics, GPU, and Web Audio surfaces
    ├── observers/        # MutationObserver, ResizeObserver, IntersectionObserver
    ├── window_env/ & navigator/ & workers/ & intl_date/ # Window, Navigator, Worker*, Intl/Date
    └── stealth_cleanup/  # Native Function.prototype.toString & stealth slot hygiene
```

---

## Zero-Footprint Stealth Invariants

1. **Zero JS bootstrap files**: `crates/chromia/src/` contains `0` `.js` files. All WebIDL functions report genuine `[native code]` from V8 and enforce WebIDL `v8::Signature` receiver brand checks (`Illegal invocation`).
2. **Pure-Rust `InternalPageState` (`internal_state.rs`)**: Script errors (`512` cap), fetch/XHR logs (`512` cap), `document.cookie` writes (`256` cap), resource timing entries (`512` cap), CSP violations (`256` cap), pending navigations, and termination flags live strictly in `deno_core`'s `OpState` — **zero non-standard properties or `Symbol.for` keys on `window` / `globalThis`**.
3. **Cycle-free `v8::Private` slots**: JS-to-JS edges (such as `[SameObject]` wrappers, event handlers, `MediaSource` blob URL maps, and pending `evaluate_with_options` Promises) live in `v8::Private` slots traced natively by V8's GC rather than `v8::Global` roots.
4. **Trusted synthetic events**: User interactions (`click`, `type_text`, `hover`, `press`, `select_option`, `set_input_files`) and MSE lifecycle events (`sourceopen`, `updatestart`, `update`, `updateend`, `sourceended`, `sourceclose`) mint genuine `isTrusted === true` events natively in Rust (`events::mark_event_trusted`).

---

## V8 158 Startup Snapshots & Weak-Slot Disposal

### Startup Snapshots (`snapshot.rs`)

- **Enabled by default (`true`)** on V8 `158.1.0` / `deno_core 0.415` (`should_use_snapshot()`).
- Opt out with `CHROMIA_NO_SNAPSHOT=1` (or `CHROMIA_USE_SNAPSHOT=0`).
- Cached on disk in a directory of the current user, `chromia-<uid>` in the system temp directory (override via `CHROMIA_SNAPSHOT_CACHE`, disable via `CHROMIA_NO_SNAPSHOT_CACHE`), keyed by the current executable's size + mtime, the Chromia and V8 versions, and the op table, so snapshots auto-invalidate on rebuild or package update. A damaged file fails its checksum and is replaced (`js_runtime/snapshot_cache.rs`).

### V8 158.1.0 Weak-Slot Disposal Rule (`webidl::dispose_isolate_weak_slots`)

In `v8 158.1.0`, `v8::OwnedIsolate::drop` nulls `isolate_handle` before dropping annex slots, which causes any `v8::Weak<T>` still living in an isolate slot to skip `v8__Global__Reset` while freeing its `WeakData` — triggering UAF/SIGABRT during final GC.

To eliminate this class of bug, **both** `BrowserJsRuntime::drop` (`js_runtime/mod.rs`) and `Worker::drop` (`extensions/worker_thread.rs`) call `webidl::dispose_isolate_weak_slots(isolate)` *before* the isolate drops, explicitly removing every slot that holds `v8::Weak<v8::Object>`:

- `observers::ObserverRegistry`
- `dom::wrapper::DomWrapperCache`
- `media_rtc::MediaSourceUrlRegistry`
- `store::WebIdlStore`

Any new isolate slot storing `v8::Weak<T>` **must** be registered in `dispose_isolate_weak_slots`.

---

## Key Engine Capabilities (`0.2.1`)

### Unified Same-Origin & Cross-Origin Iframe Realms (`page_frames*.rs`, `iframe.rs`, `dom/iframe_realm/`)

- **Same-origin iframes** (`srcdoc`, `about:blank`, same-origin `http(s):`) run in distinct `v8::Context` realms sharing the parent isolate's `Dom` arena (`dom/iframe_realm/`), with per-realm constructors/prototypes installed via `webidl::install_in_current_context` and synchronized `window.frames` / `contentWindow` / `contentDocument`.
- **Cross-origin iframes** (`ChildIframe` in `iframe.rs`) run in their own isolated V8 runtime and origin-scoped state with structured `postMessage` bridging.
- `Page::list_frames` and `Page::frame_*` (`evaluate`, `query_text`, `query_html`, `click`, `type_text`, `scroll`, `wait_for`, `hover`, `press`, `select_option`, `set_input_files`) target both models uniformly through `ResolvedFrame` / `with_frame_scope` (`DocUrlGuard` + `V8ActionGuard`).

### W3C Media Source Extensions (`media_rtc/media_source*.rs`, `source_buffer*.rs`, `url/mod.rs`)

- `URL.createObjectURL` accepts `(Blob | File | MediaSource)`, generating `blob:<origin>/<uuidv4>` (`blob:null/<uuidv4>` for opaque origins) and throwing `TypeError: Overload resolution failed` for invalid inputs.
- `MediaSourceUrlRegistry` maps `blob:` URLs to live `MediaSource` objects (with realm-private strong retention until `URL.revokeObjectURL` or `reset_for_reuse`).
- Assigning `video.src`, `setAttribute("src", ...)`, `<source src="blob:...">` + `video.load()`, `video.srcObject = ms`, or `new Audio(url)` runs WHATWG HTML §4.8.11.5 resource selection, enforces W3C MSE single-attachment, and drives full async `sourceopen` / `addSourceBuffer` / `SourceBuffer::{appendBuffer, remove, abort, changeType}` (`updatestart` → `update` → `updateend`) / `endOfStream` (`sourceended`) / detach (`sourceclose`) lifecycles — keeping real-world MSE players (`xgplayer`, `hls.js`, `dash.js`) error-free.

### Native `<input type="file">` `FileList` Injection (`page_files.rs`)

- Injects `InputFilePayload` directly into native `HTMLInputElement` state, exposing genuine `File` + `FileList` objects (`name`, `type`, `size`, `lastModified`, `text()`, `arrayBuffer()`), synthetic `C:\fakepath\<name>` `.value`, and trusted `input` + `change` events.

### Promise-Awaiting Evaluation & Preemption (`event_loop/evaluate.rs`, `page_eval.rs`)

- `Page::evaluate_with_options(js, await_promise, timeout)` compiles and runs JS natively via V8, for `timeout` at most (default `30s`). When `await_promise` is `true` and the result is a `v8::Promise`, the promise is kept in a constant `v8::Private` slot (`chromia::eval_pending_promise`, cleaned on every exit path) while the page goes on, and its value is returned as soon as it is settled.
- The same code evaluates in the page, in same-origin frames and in isolated frames, as text or as JSON.
- CPU-bound scripts and runaway listeners are preempted via `V8DeadlineWatcher` / `V8ActionGuard` (`isolate.terminate_execution()` + `cancel_terminate_execution()` on clean exit or drop).

---

## See Also

- [architecture/event-loop.md](event-loop.md) — Timers, macrotasks, dynamic SPA script loading, and `networkidle`
- [architecture/workers.md](workers.md) — Dedicated/Shared Workers, ServiceWorker surface, and `BlobRegistry`
- [architecture/memory.md](memory.md) — Heap defaults, `PagePool`, and `reset_for_reuse`
- [reference/stealth.md](../reference/stealth.md) — Fingerprint presets and anti-bot surface verification
