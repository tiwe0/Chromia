# Workers、跨上下文消息与 `BlobRegistry`（`workers/`、`worker_ext.rs`、`webidl/workers/`）

> **语言**：[English](../../architecture/workers.md) | 简体中文

Chromia 提供基于真实独立 OS 线程的多线程 Web Workers，以及与 Chrome 兼容的 `SharedWorker`、`ServiceWorker`、`BroadcastChannel` 和 `BlobRegistry` 实现 —— 全部采用 **AGPL-3.0-or-later**（[`LICENSE`](../../../LICENSE)）与商业 / OEM（[`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)）双重许可，零 JS 引导文件，并严格满足 V8 `158.1.0` Isolate 弱引用释放规范。

---

## 架构总览

Worker 能力由 `crates/chromia/src/` 下多个高内聚模块协同提供：

| 层级 | 模块位置 | 职责 |
|---|---|---|
| **原生 WebIDL 接口层** | `js_runtime/webidl/workers/`（`InterfaceId 501..=509`） | `Worker`、`SharedWorker`、`WorkerGlobalScope`、`DedicatedWorkerGlobalScope`、`SharedWorkerGlobalScope`、`WorkerLocation`、`ServiceWorker`、`ServiceWorkerContainer`、`ServiceWorkerRegistration` |
| **多线程 Worker 引擎与 `BlobRegistry`** | `js_runtime/extensions/worker_ext.rs`、`worker_thread.rs` | 为每个 Worker 启动独立 OS 线程与 `deno_core::JsRuntime` V8 Isolate，通过 `tokio` 通道传递消息，并提供 `importScripts` 拉取及进程级 `BlobRegistry` |
| **跨标签广播通信** | `js_runtime/webidl/net_apis/broadcast_channel.rs` + `tab_context/` | 支持同页及共享同一 `BrowserContext` 的跨标签 `BroadcastChannel` 消息投递 |
| **Rust 侧直连包装** | `workers/mod.rs`（`WebWorker`） | 面向单元测试与直接脚本执行的轻量级 Rust Worker 封装 |

---

## Dedicated 与 Shared Web Workers

### 独立线程 V8 Isolate（`worker_ext.rs`、`worker_thread.rs`）

当页面脚本调用 `new Worker(url, opts)` 或 `new SharedWorker(url, opts)` 时：

1. **脚本来源解析**：
   - `blob:` URL 直接从进程内 `BlobRegistry`（`op_blob_fetch_text` / `get_blob_bytes`）读取。
   - `http:` / `https:` URL 通过当前实例的 `HttpClient` 拉取（完整继承 TLS 指纹、代理与 Cookie）。
   - 模块 Worker（`type: "module"`）会加载其静态 `import` 与 `import()` 的模块，并支持顶层 `await`；模块加载期间到达的消息会被保留。
2. **线程与 Isolate 启动（`op_worker_spawn`）**：
   - 启动独立 OS 线程，创建自己的 `deno_core::JsRuntime`。与新页面一样，进程的脚本堆空间用尽时不会启动（[堆内存限制](../reference/configuration.md#v8-堆内存限制)）。
   - 仅安装 `[Exposed=(Window,Worker)]` 原生 WebIDL 接口（`is_worker = true`）：`self`、`WorkerLocation`（`self.location.href`/`origin`）、`WorkerNavigator`、`fetch()`、`XMLHttpRequest` / `WebSocket` / `EventSource`、`BroadcastChannel`、`IndexedDB`、`CacheStorage`、`WebCrypto`、`Streams`、`OffscreenCanvas`、`WebGL`、`WebGPU`、`MediaSource`、`URL`、`Blob`/`File`、定时器、`requestAnimationFrame`、`structuredClone`、`WebAssembly` 与 `importScripts()`。
   - 严格排除 `[Exposed=Window]` 专属接口（`Document`、`HTMLElement`、`Window`、`Storage`、`History`、`MutationObserver`、`ResizeObserver`、`IntersectionObserver`、`MediaDevices`、`RTCPeerConnection` 等），保持与 Chrome 148/160 一致的 Worker 全局面。
3. **结构化克隆跨线程传输**：
   - 两个方向各有一条 `tokio` 通道。两侧都休眠到消息到达，因此空闲的 Worker 不消耗 CPU；空闲两秒后它会归还垃圾占用的内存。
   - 关闭通道即结束 Worker：`terminate()`，以及启动它的页面、iframe 或 Worker 结束时，也会终止永不返回的脚本。与 Chrome 一致，`self.close()` 会让调用它的脚本先执行完。
   - 序列化直接委托原生 Rust `webidl::clone_encoding::{serialize_wire_envelope, deserialize_wire_envelope}`，无任何 JS 桥接钩子。
   - 每条消息都以独立任务送达页面（`js_runtime/deliveries.rs`，见 [event-loop.md](event-loop.md#来自外部的消息js_runtimedeliveriesrs)）。加载中的页面最多为 Worker 等待 250 ms。

### V8 158.1.0 安全销毁

持有 Worker 线程 `deno_core::JsRuntime` 的 `Worker`，其 `Drop` 实现会在 Isolate 销毁前调用：

```rust
webidl::dispose_isolate_weak_slots(self.runtime.v8_isolate());
```

从而在 `v8::OwnedIsolate::drop` 置空 `isolate_handle` 之前清理全部 `v8::Weak<v8::Object>` 槽（`ObserverRegistry`、`DomWrapperCache`、`MediaSourceUrlRegistry`、`WebIdlStore`），避免 Worker 终止时触发 V8 `158.1.0` 最终 GC 的 UAF/SIGABRT。

---

## `BlobRegistry`（`worker_ext.rs` + `webidl/url/mod.rs`）

- **`op_blob_register` / `op_blob_revoke` / `op_blob_fetch_bytes` / `op_blob_fetch_text`**：进程级 `Mutex<BlobRegistry>`，支撑 `URL.createObjectURL(Blob | File)` 与 `URL.revokeObjectURL(url)`。
- 原生支持内联 Blob Worker（`new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })))`）、`importScripts(blobUrl)` 与二进制 `fetch(blobUrl)`，无需经过 HTTP 网络层。
- 操作句柄在剥离 `Deno` 前即捕获进 Isolate 槽 / `v8::Private`，在主窗口、子 iframe 与 Worker 中行为完全一致。
- *（注：`URL.createObjectURL(MediaSource)` 使用独立的 Isolate 级 `MediaSourceUrlRegistry`，确保按 Isolate 隔离并安全随 GC 释放。）*

---

## `ServiceWorker` 与 `BroadcastChannel`

### `ServiceWorker` 接口面（`webidl/workers/service_worker.rs`）

- 在 `[SecureContext]` 条件下暴露原生 `EventTarget` 子类 `ServiceWorker`、`ServiceWorkerContainer`（`navigator.serviceWorker`）与 `ServiceWorkerRegistration`。
- 支持 `navigator.serviceWorker.register(...)`、`.getRegistration()`、`.getRegistrations()`、`.ready`（Promise）、`.controller` 及注册状态属性（`scope`、`installing`、`waiting`、`active`、`update()`、`unregister()`），保障反爬探测与 PWA 应用外壳顺利初始化。

### `BroadcastChannel`（`webidl/net_apis/broadcast_channel.rs`、`webidl/mod.rs`）

- 原生 `EventTarget` 实现，支持同源页面内及共享同一 `tab_context::BrowserContext` 的跨标签广播通信。
- 跨标签负载以 `CrossTabEvent::BroadcastMessage` 入队，并通过 `webidl::drain_cross_tab_events` 配合 `clone_encoding` 原生反序列化派发。

---

## 延伸阅读

- [architecture/js-runtime.md](js-runtime.md) — `is_worker` WebIDL 门控与 `dispose_isolate_weak_slots`
- [architecture/event-loop.md](event-loop.md) — Unref 定时器与暖复用取消机制
- [architecture/networking.md](networking.md) — Worker `fetch()` 与 `importScripts` 网络栈继承
