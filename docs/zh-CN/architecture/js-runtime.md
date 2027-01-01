# JavaScript 运行时（`crates/chromia/src/js_runtime/`）

> **语言**：[English](../../architecture/js-runtime.md) | 简体中文

Chromia 通过 **`deno_core 0.415`**（MIT）内嵌 **V8 `158.1.0`**，并构建了 **100% 原生零 JS（Zero-JS）WebIDL 层**：每个浏览器构造函数、原型方法、访问器与 DOM 接口都直接在 Rust 中由 `v8::FunctionTemplate` + `v8::Signature` 创建，`crates/chromia/src/` 下**不存在任何 `.js` 引导文件**。

---

## 模块架构

```text
crates/chromia/src/js_runtime/
├── mod.rs                # BrowserJsRuntime 包装器，Drop 时调用 dispose_isolate_weak_slots
├── runtime.rs            # Isolate 创建、快照恢复
├── heap.rs               # 堆上限；停止达到上限的页面
├── script_cache.rs       # 页面之间共享的脚本及其编译结果，会话之间无法借此互相识别
├── snapshot.rs           # V8 启动快照构建器 + 磁盘缓存（默认开启）
├── state.rs              # DomState（DOM arena 句柄、base_url、存储与 IndexedDB 快照）
├── internal_state.rs     # 存于 OpState 中的纯 Rust InternalPageState（零 window.* 挂载）
├── module_loader.rs      # 基于 net::HttpClient 的 ES 模块加载器
├── deliveries.rs         # Worker、WebSocket 与事件流的消息，每条都是独立任务
├── native_fns.rs         # 子 realm 创建与原生运行时辅助函数
├── utils.rs              # 通用 V8 值转换工具
├── extensions/           # deno_core #[op2] 扩展（16 个按领域拆分的 op 模块）
│   ├── dom_ext.rs, nav_ext.rs, fetch_ext/, websocket_ext.rs
│   ├── timer_ext.rs, perf_ext.rs, console_ext.rs, crypto_ext.rs, audio_ext.rs
│   ├── canvas_ext.rs, webgl_ext.rs, layout_ext.rs, input_ext.rs, stealth_ext.rs
│   └── worker_ext.rs     # 线程隔离 Web Workers 与进程级 BlobRegistry
└── webidl/               # Zero-JS 原生 WebIDL 引擎（完整浏览器接口面）
    ├── mod.rs            # 原生接口安装、apply_secure_context、reset_for_reuse、dispose_isolate_weak_slots
    ├── store/            # 单 Isolate WebIdlStore、InterfaceId 继承体系与品牌校验
    ├── builder/          # InterfaceBuilder、ReflectAttr 表驱动反射、v8::Private 工具
    ├── dom/              # Arena DOM Node/Element/Document/ShadowRoot/HTML*/SVG*/表单/FileList
    │   ├── iframe_realm/ # 同源 v8::Context 子 realm 与 frame_bridge
    │   └── spa_loader/   # 并行异步 H2 动态 <script> 加载器 + HTML 有序队列
    ├── events/ & events_ui/ # EventTarget 分发 + 可信 UI/Pointer/Mouse/Keyboard 事件
    ├── timers/           # setTimeout/setInterval/rAF/rIC + 负数内部宏任务 ID
    ├── media_rtc/        # MediaSource / SourceBuffer / SourceBufferList / MediaSourceUrlRegistry / WebRTC
    ├── url/ & blob/      # WHATWG URL、Blob/File、URL.createObjectURL(Blob|File|MediaSource)
    ├── indexeddb/ & storage/ & cache_storage/ # 持久化 IndexedDB、Storage 与 Cache API
    ├── canvas/ & webgl/ & webgpu/ & audio/    # 图形、GPU 与 Web Audio 接口
    ├── observers/        # MutationObserver、ResizeObserver、IntersectionObserver
    ├── window_env/ & navigator/ & workers/ & intl_date/ # Window、Navigator、Worker*、Intl/Date
    └── stealth_cleanup/  # 原生 Function.prototype.toString 与隐身槽清理
```

---

## 零痕迹隐身不变量

1. **零 JS 引导脚本**：`crates/chromia/src/` 内共有 `0` 个 `.js` 文件。所有 WebIDL 函数均由 V8 原生返回 `[native code]`，并严格执行 `v8::Signature` 接收者品牌校验（`Illegal invocation`）。
2. **纯 Rust `InternalPageState`（`internal_state.rs`）**：脚本错误（上限 `512`）、fetch/XHR 日志（上限 `512`）、`document.cookie` 写入记录（上限 `256`）、资源计时条目（上限 `512`）、CSP 违规记录（上限 `256`）、待处理导航与中断标记均严格存储在 `deno_core` 的 `OpState` 中 —— **`window` / `globalThis` 上零非标准属性、零 `Symbol.for` 键**。
3. **无环 `v8::Private` 槽**：JS 对象之间的强引用边（如 `[SameObject]` 缓存包装器、事件处理器、`MediaSource` 对象 URL 映射表、以及 `evaluate_with_options` 挂起的 `Promise`）全部存放在 `v8::Private` 槽中，由 V8 GC 原生追踪回收，绝不引入实例级 `v8::Global` 循环引用。
4. **可信合成事件**：拟人交互（`click`、`type_text`、`hover`、`press`、`select_option`、`set_input_files`）与 MSE 生命周期事件（`sourceopen`、`updatestart`、`update`、`updateend`、`sourceended`、`sourceclose`）均在 Rust 中原生标记为 `isTrusted === true`（`events::mark_event_trusted`）。

---

## V8 158 启动快照与弱引用槽安全释放

### 启动快照（`snapshot.rs`）

- 在 V8 `158.1.0` / `deno_core 0.415` 上**默认开启（`true`）**（`should_use_snapshot()`）。
- 如需关闭，可设置 `CHROMIA_NO_SNAPSHOT=1`（或 `CHROMIA_USE_SNAPSHOT=0`）。
- 快照默认缓存在系统临时目录下当前用户专属的 `chromia-<uid>` 目录（可通过 `CHROMIA_SNAPSHOT_CACHE` 指定目录，或通过 `CHROMIA_NO_SNAPSHOT_CACHE` 禁用落盘），缓存键绑定当前可执行文件的大小与修改时间、Chromia 与 V8 版本以及 op 表，二进制重建或包升级时自动失效重建。文件损坏时校验和不通过，会重新生成（`js_runtime/snapshot_cache.rs`）。

### V8 158.1.0 弱引用槽释放规范（`webidl::dispose_isolate_weak_slots`）

在 `v8 158.1.0` 中，`v8::OwnedIsolate::drop` 会先将 `isolate_handle` 置空再析构 annex 槽，导致仍在 Isolate 槽中的 `v8::Weak<T>` 在释放 `WeakData` 时跳过 `v8__Global__Reset`，进而在 V8 最终 GC 阶段触发 UAF/SIGABRT。

为此，`BrowserJsRuntime::drop`（`js_runtime/mod.rs`）与 `Worker::drop`（`extensions/worker_thread.rs`）均会在 Isolate 销毁**之前**调用 `webidl::dispose_isolate_weak_slots(isolate)`，显式移除所有持有 `v8::Weak<v8::Object>` 的槽：

- `observers::ObserverRegistry`
- `dom::wrapper::DomWrapperCache`
- `media_rtc::MediaSourceUrlRegistry`
- `store::WebIdlStore`

后续凡是新增持有 `v8::Weak<T>` 的 Isolate 槽，都**必须**在 `dispose_isolate_weak_slots` 中注册清理。

---

## 关键引擎能力（`0.2.1`）

### 统一同源与跨源 iframe 上下文（`page_frames*.rs`、`iframe.rs`、`dom/iframe_realm/`）

- **同源 iframe**（`srcdoc`、`about:blank`、同源 `http(s):`）运行在独立的 `v8::Context` realm 中并共享父级 `Dom` arena（`dom/iframe_realm/`），通过 `webidl::install_in_current_context` 安装 realm 独立的构造函数/原型，同步维护 `window.frames`、`contentWindow` 与 `contentDocument`。
- **跨源 iframe**（`iframe.rs` 中的 `ChildIframe`）运行在各自独立的 V8 运行时与源隔离状态中，并通过结构化克隆 `postMessage` 通信。
- `Page::list_frames` 与 `Page::frame_*`（`evaluate`、`query_text`、`query_html`、`click`、`type_text`、`scroll`、`wait_for`、`hover`、`press`、`select_option`、`set_input_files`）通过 `ResolvedFrame` / `with_frame_scope`（含 `DocUrlGuard` 与 `V8ActionGuard`）对两类 iframe 提供完全一致的调用体验。

### W3C Media Source Extensions（`media_rtc/media_source*.rs`、`source_buffer*.rs`、`url/mod.rs`）

- `URL.createObjectURL` 支持 `(Blob | File | MediaSource)`，生成 `blob:<origin>/<uuidv4>`（不透明源为 `blob:null/<uuidv4>`），对非法参数按规范抛出 `TypeError: Overload resolution failed`。
- `MediaSourceUrlRegistry` 维护 Isolate 级 `blob:` URL → `MediaSource` 映射，并在创建 realm 的 `v8::Private` `v8::Map` 中保活直至 `URL.revokeObjectURL` 或 `reset_for_reuse`。
- 通过 `video.src`、`setAttribute("src", ...)`、`<source src="blob:...">` + `video.load()`、`video.srcObject = ms` 或 `new Audio(url)` 绑定时，自动执行 WHATWG HTML §4.8.11.5 资源选择、强制 W3C MSE 单绑定约束，并完整驱动异步 `sourceopen`、`addSourceBuffer`、`SourceBuffer::{appendBuffer, remove, abort, changeType}`（`updatestart` → `update` → `updateend`）、`endOfStream`（`sourceended`）与解绑（`sourceclose`）生命周期，保障 `xgplayer`、`hls.js`、`dash.js` 等真实播放器顺畅运行。

### 原生 `<input type="file">` `FileList` 注入（`page_files.rs`）

- 直接将 `InputFilePayload` 注入原生 `HTMLInputElement` 状态，暴露标准 `File` + `FileList` 对象（`name`、`type`、`size`、`lastModified`、`text()`、`arrayBuffer()`）、`C:\fakepath\<name>` 虚拟路径 `.value` 以及可信 `input` + `change` 事件。

### 异步 Promise 求值与执行抢占（`event_loop/evaluate.rs`、`page_eval.rs`）

- `Page::evaluate_with_options(js, await_promise, timeout)` 原生编译并执行 JS，最长运行 `timeout`（默认 `30s`）。当 `await_promise` 为 `true` 且返回 `v8::Promise` 时，Promise 保存在固定的 `v8::Private` 槽（`chromia::eval_pending_promise`，所有退出路径均清理）中，页面继续运行，Promise 一落定就返回其值。
- 页面、同源 frame 与隔离 frame 中的求值（文本或 JSON）共用同一份代码。
- 死循环脚本或失控监听器会由 `V8DeadlineWatcher` / `V8ActionGuard` 抢占中止（`isolate.terminate_execution()`，退出或析构时调用 `cancel_terminate_execution()` 恢复干净状态）。

---

## 延伸阅读

- [architecture/event-loop.md](event-loop.md) — 定时器、内部宏任务、动态 SPA 脚本加载与 `networkidle`
- [architecture/workers.md](workers.md) — Dedicated/Shared Workers、ServiceWorker 接口与 `BlobRegistry`
- [architecture/memory.md](memory.md) — 堆默认限制、`PagePool` 与 `reset_for_reuse`
- [reference/stealth.md](../reference/stealth.md) — 指纹预设与反爬接口面校验
