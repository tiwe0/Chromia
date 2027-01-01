# 事件循环、定时器与 SPA 水合（`event_loop/`、`timers/`、`spa_loader/`、`page_spa.rs`）

> **语言**：[English](../../architecture/event-loop.md) | 简体中文

Chromia 在 **`deno_core 0.415`** + **Tokio** 之上实现了贴合浏览器的任务、微任务与 SPA 水合调度体系，包含原生 V8 定时器、负数内部宏任务 ID、并行 HTTP/2 动态脚本加载器、容忍 SSE 的 `networkidle` 检测以及确定性 V8 抢占守卫。

---

## 整体架构

```text
Tokio 运行时
  └── BrowserEventLoop（crates/chromia/src/event_loop/mod.rs）
        ├── deno_core::JsRuntime 事件循环（V8 微任务 + 异步 ops + Promises）
        ├── 原生定时器（webidl/timers/mod.rs）
        │     ├── 用户 setTimeout / setInterval（正整数 ID：1, 2, ...）
        │     ├── 内部宏任务（负整数 ID：-1, -2, ... — 对 clearTimeout 不可见）
        │     ├── requestAnimationFrame（Box-Muller 高斯帧间隔抖动）
        │     └── requestIdleCallback / IdleDeadline
        ├── 动态 SPA 脚本加载器（webidl/dom/spa_loader/）
        │     ├── 并行异步 H2 拉取（`op_fetch_resource_async`）
        │     └── 按 DOM 插入顺序执行的队列（`<script async=false>`）
        ├── 跨标签事件排空（webidl::drain_cross_tab_events）
        └── 抢占守卫与水合等待（page_spa.rs）
              ├── V8DeadlineWatcher / V8ActionGuard（terminate_execution）
              └── SpaWaitOptions（wait_for_selector + 容忍 SSE 的 networkidle）
```

每个定时器回调、每条消息都是**独立任务**：它留下的微任务会在下一个任务开始前执行完，与 Chrome 一致。引擎触发的同一事件的各个监听器目前仍连续执行，它们的微任务在最后一个监听器之后才运行。

所有等待页面的操作（等待 Promise、选择器、网络静默）都经过 `BrowserEventLoop::run_until`（`event_loop/wait.rs`）：页面中一有动静就重新检查，最迟间隔 25 ms，因此结果不必等到下一轮轮询才返回。

---

## 原生定时器与内部宏任务（`webidl/timers/mod.rs`）

所有定时器回调与参数均保存在单上下文 `v8::Private` `v8::Map`（`PRIV_TIMER_CBS`、`PRIV_RAF_CBS`、`PRIV_RIC_CBS`）中，无 `v8::Global` 循环引用、无 JS 可见全局属性。`Deno.core.ops.op_timer_sleep` 与 `Deno.core.unrefOpPromise` 在清理 `Deno` 全局对象前捕获至 `v8::Private` 槽，并自动继承至同源子 iframe realm。

### 用户定时器与负数内部宏任务

- **用户定时器**（`setTimeout`、`setInterval`）分配单调递增正整数 ID（`1, 2, ...`）。最短延迟遵循 Chrome 的规则：起初没有下限，连续嵌套超过 5 层后为 4 ms。
- **引擎内部宏任务**（`timers::schedule_macrotask`）有自己的队列（`timers/tasks.rs`），既不占用定时器，也不需要 ID。
- **引擎后台定时器**（`timers::schedule_bg_timeout`）通过 `TimerRegistry::alloc_internal_id` 分配**负整数 ID（`-1, -2, ...`）**。由于 `clearTimeout` / `clearInterval` 会直接忽略 `id <= 0`，页面脚本既无法取消它们，也无法通过用户定时器 ID 间隔探测内部调度活动。
- **Unref 策略**：
  - `setTimeout` 延迟 `>= 2000 ms` 时自动 unref，除非处于 `InternalPageState.keep_long_timers_refed` 模式（如挑战等待阶段）。
  - `setInterval` 仅保持第 0 拍 ref（`< 2000 ms`），后续周期自动 unref，避免轮询定时器永久卡住 `run_until_idle`。
  - `schedule_macrotask` 始终计为未完成的工作，以确保 `run_until_idle` 完整排空引擎事件；`schedule_bg_timeout` 始终 unref，用于后台泵循环。

### 接入内部宏任务队列的子系统

多个 WebIDL 子系统将异步派发统一调度至 `timers::schedule_macrotask`（仅在无定时器的裸单元测试 Isolate 中回退为微任务）：

- **`ResizeObserver` 与 `IntersectionObserver`**（`webidl/observers/mod.rs`）— 首次观测回调在宏任务中触发，避免在 React `useLayoutEffect` / commit 阶段调用 `.observe()` 时在同一微任务检查点同步重入并引发 React Error #327。
- **`window.postMessage` 与 `MessagePort` / `MessageChannel`**（`webidl/messaging/`、`window_env/`）— 跨任务与跨 realm 异步投递结构化克隆的 `MessageEvent`。
- **W3C MSE（`MediaSource` / `SourceBuffer` / `SourceBufferList`）**（`webidl/media_rtc/`）— 按严格 FIFO 宏任务顺序触发可信 `sourceopen`、`sourceended`、`sourceclose`、`addsourcebuffer`、`removesourcebuffer`、`updatestart` → `update` → `updateend` 与 `abort` 事件，并配合 `generation` / `op_seq` 守卫抑制过期事件。

在 `Page::reset_for_reuse` 时，`timers::reset_for_reuse` 会递增 `TimerRegistry.generation` 并清空所有私有回调表与 `TimerState`，自动取消旧文档残留的所有定时器与宏任务。

---

## 动态 SPA 脚本加载器（`webidl/dom/spa_loader/`）

现代 SPA（Next.js、Webpack、Vite、TikTok、X）在水合阶段会动态插入大量 `<script src="...">`。Chromia 在不阻塞 V8 的前提下原生完成并行加载与规范执行：

1. **并行异步 H2 拉取**：JS 动态追加 `<script>` 时，`spa_loader` 经由共享的单飞 HTTP/2 连接池（与跨标签 `SubresourceCache`）并发发起 `op_fetch_resource_async`。
2. **HTML 规范有序执行队列（`spa_loader/ordered_queue.rs`）**：
   - `<script async>` 下载完成即刻执行。
   - `<script async=false>`（WHATWG HTML §4.12.1.1）并行下载但严格按 DOM 插入顺序出队执行：`SpaLoaderState` 仅存纯 POD 的 `OrderedScriptEntry`，`HTMLScriptElement` 包装对象存于 `v8::Private` `v8::Map`（`PRIV_ORDERED_SCRIPT_ELS`），且在执行脚本或派发 `load` / `error` 事件前释放全部 `RefCell` 借用，防止重入冲突。
3. **安全上限**：递归深度受限于 `MAX_SYNC_EVAL_DEPTH = 4` 与 `MAX_NODE_INSERT_DEPTH = 64`，防范自插入脚本死循环。

---

## SPA 水合与容忍 SSE 的 `networkidle`（`page_spa.rs`）

`Page::wait_for_spa` 与 `SpaWaitOptions` 提供显式水合等待原语，不会因长连接而挂死：

- **`wait_for_selector`**：等待目标 CSS 选择器出现在实时 DOM 中。
- **`wait_for_network_idle_ms`**：要求静默窗口内待处理动态 `<script>` 拉取数为 `0`，且短生命周期非 SSE 的 `fetch()` / XHR 并发数不超过 `network_idle_max_inflight`（`None` / `Some(0)` 对应 `networkidle0`，`Some(2)` 对应 `networkidle2`）。
- **SSE 与长轮询容忍**：`fetch_ext::track_active_js_fetch(is_sse)` 单独跟踪 `Accept: text/event-stream` 与长轮询流，确保常驻 SSE 流不会阻塞 `networkidle`。

---

## 抢占守卫与事件循环分析

### `V8DeadlineWatcher` 与 `V8ActionGuard`（`v8_deadline.rs`）

- **`V8DeadlineWatcher`**：整个进程共用一个守卫线程，它休眠到最早的截止时间，因此守卫一段脚本只需一次映射插入和一次移除。截止时间过后，每 10 ms 调用一次 `v8::IsolateHandle::terminate_execution()`，直到守卫被停止：V8 每次只结束一个调用，而下一个监听器或定时器同样可能永不结束。`stop_and_was_fired()` 返回之后，守卫不会再触发。
- **每段脚本都有时限**：`evaluate` 及其所有变体默认 30 s（调用方可另行指定）；`run_until_idle` 时间用完后仍在运行的脚本最多再跑 10 s。关闭标签页或引擎会结束其中残留的脚本，因此页面里的死循环不会一直占住线程。
- **`V8ActionGuard`**：面向离散交互（`click`、`type_text`、`scroll`、`hover`、`press`、`select_option`、`set_input_files`）与 iframe 操作的作用域 RAII 守卫，无论正常完成还是异步 Future 被取消/丢弃，都会停止守卫并调用 `cancel_terminate_execution()`，不会污染 `InternalPageState.js_terminated`。

### 性能分析（`event_loop/profile.rs`）

设置 `CHROMIA_EVENT_LOOP_PROFILE=1`（可选搭配 `CHROMIA_EVENT_LOOP_PROFILE_LABEL`）即可按 tick 采集微秒级耗时与 `deno_core` `RuntimeActivity` 计数（异步 op、定时器、间歇定时器、未关闭资源）并在退出时输出直方图摘要。未启用时通过 `OnceLock` 缓存，零额外开销。

---

## 延伸阅读

- [architecture/js-runtime.md](js-runtime.md) — V8 158 运行时、Zero-JS WebIDL 与 `InternalPageState`
- [architecture/networking.md](networking.md) — 支撑动态脚本加载的单飞 H2 连接池与 `SubresourceCache`
- [reference/configuration.md](../reference/configuration.md) — 导航与构建超时预算环境变量
