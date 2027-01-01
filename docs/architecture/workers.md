# Workers, Messaging & `BlobRegistry` (`workers/`, `worker_ext.rs`, `webidl/workers/`)

> **Language**: English | [简体中文](../zh-CN/architecture/workers.md)

Chromia provides real multi-threaded Web Workers alongside Chrome-compatible `SharedWorker`, `ServiceWorker`, `BroadcastChannel`, and `BlobRegistry` implementations — all dual-licensed under **AGPL-3.0-or-later** ([`LICENSE`](../../LICENSE)) and Commercial / OEM ([`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md)) with zero JS bootstrap files and strict V8 `158.1.0` isolate-disposal safety.

---

## Architecture Overview

Worker functionality spans three cohesive layers inside `crates/chromia/src/`:

| Layer | Location | Responsibility |
|---|---|---|
| **Native WebIDL Surface** | `js_runtime/webidl/workers/` (`InterfaceId 501..=509`) | `Worker`, `SharedWorker`, `WorkerGlobalScope`, `DedicatedWorkerGlobalScope`, `SharedWorkerGlobalScope`, `WorkerLocation`, `ServiceWorker`, `ServiceWorkerContainer`, `ServiceWorkerRegistration` |
| **Thread-Based Worker Engine & `BlobRegistry`** | `js_runtime/extensions/worker_ext.rs`, `worker_thread.rs` | Spawns real OS threads owning independent `deno_core::JsRuntime` V8 isolates, message passing over `tokio` channels, `importScripts` fetching, and process-global `BlobRegistry` |
| **Cross-Tab Messaging** | `js_runtime/webidl/net_apis/broadcast_channel.rs` + `tab_context/` | `BroadcastChannel` delivery within a realm and across tabs sharing a `BrowserContext` |
| **Direct Rust Wrapper** | `workers/mod.rs` (`WebWorker`) | Lightweight Rust-side standalone worker harness for unit tests and direct isolate scripting |

---

## Dedicated & Shared Web Workers

### Real Thread-Isolated V8 Isolates (`worker_ext.rs`, `worker_thread.rs`)

When page JavaScript calls `new Worker(url, opts)` or `new SharedWorker(url, opts)`:

1. **Script resolution**:
   - `blob:` URLs resolve directly from the in-process `BlobRegistry` (`op_blob_fetch_text` / `get_blob_bytes`).
   - `http:` / `https:` URLs are fetched via the instance's `HttpClient` (preserving TLS fingerprint, proxy, and cookies).
   - Module workers (`type: "module"`) load what they import, statically or with `import()`, and may `await` at their top level; messages that arrive while the imports load are kept.
2. **Thread & isolate spawn (`op_worker_spawn`)**:
   - Spawns a dedicated OS thread with its own `deno_core::JsRuntime`. Like a new page, it is not started when the scripts of the process have no room left ([heap limits](../reference/configuration.md#v8-heap-limits)).
   - Installs `[Exposed=(Window,Worker)]` native WebIDL interfaces only (`is_worker = true`): `self`, `WorkerLocation` (`self.location.href`/`origin`), `WorkerNavigator`, `fetch()`, `XMLHttpRequest` / `WebSocket` / `EventSource`, `BroadcastChannel`, `IndexedDB`, `CacheStorage`, `WebCrypto`, `Streams`, `OffscreenCanvas`, `WebGL`, `WebGPU`, `MediaSource`, `URL`, `Blob`/`File`, `Timers`, `requestAnimationFrame`, `structuredClone`, `WebAssembly`, and `importScripts()`.
   - Strictly excludes `[Exposed=Window]`-only interfaces (`Document`, `HTMLElement`, `Window`, `Storage`, `History`, `MutationObserver`, `ResizeObserver`, `IntersectionObserver`, `MediaDevices`, `RTCPeerConnection`, etc.) so worker realm parity matches Chrome 148/160.
3. **Structured-clone wire transport**:
   - Messages cross the thread boundary via one `tokio` channel in each direction. Both sides sleep until a message arrives, so a worker that has nothing to do costs no CPU time, and after two seconds without work it gives back the memory of its garbage.
   - Closing the channel ends the worker: `terminate()` and the end of the page, frame or worker that started it also end a script that would never return. `self.close()` lets the script that calls it finish, as in Chrome.
   - Wire serialization delegates directly to native Rust `webidl::clone_encoding::{serialize_wire_envelope, deserialize_wire_envelope}` (zero JS bridge hooks).
   - Each message reaches the page in a task of its own (`js_runtime/deliveries.rs`, see [event-loop.md](event-loop.md#messages-from-outside-js_runtimedeliveriesrs)). A page that loads waits 250 ms at most for its workers.

### V8 158.1.0 Safe Isolate Disposal

The `Drop` implementation of the `Worker` that owns the `deno_core::JsRuntime` of a worker thread calls:

```rust
webidl::dispose_isolate_weak_slots(self.runtime.v8_isolate());
```

This unregisters all isolate-slot `v8::Weak<v8::Object>` handles (`ObserverRegistry`, `DomWrapperCache`, `MediaSourceUrlRegistry`, `WebIdlStore`) **before** `v8::OwnedIsolate::drop` nulls `isolate_handle`, preventing V8 `158.1.0` final-GC UAF/SIGABRT when workers terminate.

---

## `BlobRegistry` (`worker_ext.rs` + `webidl/url/mod.rs`)

- **`op_blob_register` / `op_blob_revoke` / `op_blob_fetch_bytes` / `op_blob_fetch_text`**: Process-global `Mutex<BlobRegistry>` backing `URL.createObjectURL(Blob | File)` and `URL.revokeObjectURL(url)`.
- Enables inline Blob Workers (`new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })))`), `importScripts(blobUrl)`, and binary `fetch(blobUrl)` without touching the HTTP stack.
- Captured into isolate-scoped `BlobOpsSlot` / `v8::Private` handles before `Deno` is stripped so `URL.createObjectURL` works identically in the main window, child iframes, and workers.
- *(Note: `URL.createObjectURL(MediaSource)` uses the separate isolate-scoped `MediaSourceUrlRegistry` so `MediaSource` URLs remain isolated per isolate and properly GC-disposed.)*

---

## `ServiceWorker` & `BroadcastChannel`

### `ServiceWorker` Surface (`webidl/workers/service_worker.rs`)

- Exposes `[SecureContext]`-gated `ServiceWorker`, `ServiceWorkerContainer` (`navigator.serviceWorker`), and `ServiceWorkerRegistration` as genuine native `EventTarget` subclasses.
- Supports `navigator.serviceWorker.register(...)`, `.getRegistration()`, `.getRegistrations()`, `.ready` (Promise), `.controller`, and registration lifecycle properties (`scope`, `installing`, `waiting`, `active`, `update()`, `unregister()`) so anti-bot probes and PWA shells initialize without throwing.

### `BroadcastChannel` (`webidl/net_apis/broadcast_channel.rs`, `webidl/mod.rs`)

- Native `EventTarget` implementing same-origin broadcast messaging across same-page listeners and across tabs sharing a `tab_context::BrowserContext`.
- Cross-tab payloads are queued as `CrossTabEvent::BroadcastMessage` and delivered natively via `webidl::drain_cross_tab_events` using `clone_encoding` deserialization.

---

## See Also

- [architecture/js-runtime.md](js-runtime.md) — `is_worker` WebIDL gating and `dispose_isolate_weak_slots`
- [architecture/event-loop.md](event-loop.md) — Unref timers and warm-reuse cancellation
- [architecture/networking.md](networking.md) — Worker `fetch()` / `importScripts` transport inheritance
