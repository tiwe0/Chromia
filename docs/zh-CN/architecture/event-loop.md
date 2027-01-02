# 事件循环、定时器与 SPA 水合（`event_loop/`、`timers/`、`spa_loader/`、`page_spa.rs`）

> **语言**：[English](../../architecture/event-loop.md) | 简体中文

Chromia 在 **`deno_core 0.415`** + **Tokio** 之上实现了贴合浏览器的任务、微任务与 SPA 水合调度体系，包含所有定时器共用的原生时钟、并行 HTTP/2 动态脚本加载器、容忍 SSE 的 `networkidle` 检测以及确定性 V8 抢占守卫。

---

## 整体架构

```text
Tokio 运行时
  └── BrowserEventLoop（crates/chromia/src/event_loop/mod.rs）
        ├── deno_core::JsRuntime 事件循环（V8 微任务 + 异步 ops + Promises）
        ├── 原生定时器（webidl/timers/）
        │     ├── 每个 isolate 一个时钟（clock.rs）、一个任务队列（tasks.rs）
        │     ├── setTimeout / setInterval（timeouts.rs）
        │     ├── requestAnimationFrame（animation_frame.rs，高斯节奏抖动）
        │     └── requestIdleCallback / IdleDeadline（idle.rs）
        ├── 动态 SPA 脚本加载器（webidl/dom/spa_loader/）
        │     ├── 脚本、模块与样式表并行加载
        │     ├── 需按顺序执行的内容，各为独立任务（ordered_queue.rs）
        │     └── DOMContentLoaded 与 load（progress.rs）
        ├── 跨标签事件排空（webidl::drain_cross_tab_events）
        └── 抢占守卫与水合等待（page_spa.rs）
              ├── V8DeadlineWatcher / V8ActionGuard（terminate_execution）
              └── SpaWaitOptions（wait_for_selector + 容忍 SSE 的 networkidle）
```

每个定时器回调、每条消息都是**独立任务**：它留下的微任务会在下一个任务开始前执行完，与 Chrome 一致。引擎触发的同一事件的各个监听器目前仍连续执行，它们的微任务在最后一个监听器之后才运行。

所有等待页面的操作（等待 Promise、选择器、网络静默）都经过 `BrowserEventLoop::run_until`（`event_loop/wait.rs`）：页面中一有动静就重新检查，最迟间隔 25 ms，因此结果不必等到下一轮轮询才返回。

---

## 定时器与任务（`webidl/timers/`）

- **一个时钟**（`clock.rs`）。一个 isolate 的所有定时器放在 Rust 里的同一张有序表中，只有一个 Tokio 任务休眠到最早到期的时刻。事件循环不把它计入，所以页面即使有明天才到期的定时器，也可以处于空闲状态。启动一个定时器只需一次插入，清除只需一次移除，之后不留任何东西。
- **一个任务队列**（`tasks.rs`）。到期的回调按时间顺序在这里执行，每个回调都是独立任务。
- **让出时机**（`js_runtime/breaks.rs`）。任务一个接一个的页面（例如 React 调度器的时间片）每工作 4 ms 就停下，等 Tokio 看过网络与时钟再继续，响应、定时器与时限因此能在任务之间生效。更长的任务独占一轮。
- **Chrome 的最短延迟**。起初没有下限，当前任务由连续超过 5 个定时器引出后为 4 ms。无论回调执行多久，`setInterval` 都保持自己的节奏。
- **引擎自身的工作不可见**。`timers::schedule_macrotask` 与 `timers::schedule_bg_timeout` 使用同一个队列和时钟，但没有页面能看到或清除的编号。`timers::act_next` 与 `timers::act_at` 同理，用于执行 Rust 函数。

### 页面何时算安静

只要没有会带来内容的工作在进行，`run_until_idle` 就立即返回：

- **定时器计 2 秒**。从一串互相启动的定时器中的第一个算起，2 秒内到期的定时器、动画帧或空闲回调才让页面保持忙碌。定时器之间可以隔着消息和请求（`timers::Cause`），请求本身花的时间不计。因此分步出现的内容会等到，永远轮询服务器或绘制的循环不会。`setInterval` 的后续周期从不计入。等待挑战的页面例外（`InternalPageState.keep_long_timers_refed`）。
- **请求计 5 秒**（`fetch_ext::LONG_POLL_EXEMPT_AGE`），因为服务器会让部分请求一直挂起到有消息为止。模块、`import()`，以及脚本加入的脚本与样式表同样计 5 秒。所有请求随页面一起结束，下一个页面不会替它们等待。
- **Worker、WebSocket 与事件流计 250 ms**，从启动时算起，无论它们发送多少消息。
- **轮询结果的脚本能看到结果**。页面所等待的内容到达后，接下来 250 ms 内到期的定时器也计入。因此定时检查某个响应的循环来得及把它显示出来。如果它随后又请求下一项内容（例如第二个库），还会再等一次（`timers::Looks`），但不会无限等下去：每次检查都向服务器发请求的页面，检查几次之后即视为就绪。
- **上限为 8 秒**，适用于始终安静不下来的页面。

没有计入的工作仍会继续，只要还有别的操作在等待页面。

### 使用任务队列的子系统

多个子系统通过 `timers::schedule_macrotask` 派发：

- **`ResizeObserver` 与 `IntersectionObserver`**（`webidl/observers/mod.rs`）— 首次观测回调在宏任务中触发，避免在 React `useLayoutEffect` / commit 阶段调用 `.observe()` 时在同一微任务检查点同步重入并引发 React Error #327。
- **`window.postMessage` 与 `MessagePort` / `MessageChannel`**（`webidl/messaging/`、`window_env/`）— 跨任务与跨 realm 异步投递结构化克隆的 `MessageEvent`。
- **W3C MSE（`MediaSource` / `SourceBuffer` / `SourceBufferList`）**（`webidl/media_rtc/`）— 按严格 FIFO 宏任务顺序触发可信 `sourceopen`、`sourceended`、`sourceclose`、`addsourcebuffer`、`removesourcebuffer`、`updatestart` → `update` → `updateend` 与 `abort` 事件，并配合 `generation` / `op_seq` 守卫抑制过期事件。

`Page::reset_for_reuse` 会清空时钟与队列（`timers::reset_for_reuse`），并结束旧文档的 Worker、连接与请求。

### 来自外部的消息（`js_runtime/deliveries.rs`）

Worker、WebSocket 与事件流发来的消息，以及请求的响应，各以独立任务送达页面，而不是靠一串 Promise：

- **消息之间互不依赖**。某个监听器因运行过久被终止，不会让之后的消息失声。
- **消息属于某个窗口**。页面跳转、iframe 离开或标签页关闭时，它的 Worker 会停止，它的服务器会得知页面已离开（关闭码 1001），与 Chrome 一致。
- **没有人再需要的请求会立即结束**。`fetch()`、`XMLHttpRequest` 与图片经由同一条路径访问网络、`data:` 与 `blob:` 地址（`fetch_ext::Request`）。`abort()`、`timeout` 以及页面结束都会关闭连接。
- **事件流边到达边读取**（`webidl/net_apis/event_stream.rs`）。流结束时页面会得知，并在服务器要求的间隔之后从中断处继续。
- **静止的页面不会被淹没**。每个发送方最多有 32 条消息正在送往脚本，其后最多等待 16 MB。再多时，WebSocket 的服务器需要等待，Worker 则停在下一次 `postMessage()`。

---

## 动态 SPA 脚本加载器（`webidl/dom/spa_loader/`）

应用在运行时会向页面加入脚本、模块和样式表。加载器负责这些内容，也负责客户端用 `document.open()`、`write()`、`close()` 写出的文档中的脚本与样式表：

- **全部同时加载**，经由页面自己的客户端以及同一会话各标签页共用的 `SubresourceCache`。模块连同它的所有依赖一起加载，不必等前面的模块执行完。
- **需按顺序执行的内容排成一队**（`ordered_queue.rs`）：`async = false` 的脚本按加入的先后，写出的文档中的脚本与样式表按标记中的先后，各为独立任务。`async` 脚本到位即执行；在写出的文档中则排在它前面的脚本之后，因为浏览器的解析器那时才读到它。模块执行到第一个 `await` 即算完成。
- **脚本只等待生效的样式表**，不等待用于打印的、备用的（alternate）或其他 `type` 的样式表。
- **死循环的脚本只耽误其他脚本的时间，不会让它们失去机会**。守卫线程会结束它，排在后面的内容在事件循环的下一轮执行。
- **它们全部到位后才触发 `load`**（`progress.rs`），包括被加入的脚本自己又加入的脚本。每一个最多等待 5 秒。无论有多少，`load` 都会在导航必须返回之前 1.5 秒触发；总时间不足 3 秒时，则在过半时触发。因此从 `load` 开始的应用会出现在调用方得到的页面里。
- **内容安全策略对它们都有效**：地址受 `script-src-elem` 与 `style-src-elem` 约束；内联模块受 nonce、哈希、`'strict-dynamic'` 与 `'unsafe-inline'` 约束（`net/csp/inline.rs`）。

正在执行的脚本用 `document.write()` 写入的脚本会立即执行，之后原脚本才继续。嵌套深度有上限（`MAX_SYNC_EVAL_DEPTH = 4`、`MAX_LOAD_DEPTH = 64`）。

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
- **每段脚本都有时限**：`evaluate` 及其所有变体默认 30 s（调用方可另行指定）；`run_until_idle` 时间用完后仍在运行的脚本最多再跑 10 s（该页面一旦有脚本被终止过，就只剩 250 ms）。会阻塞页面的请求（例如同步 `XMLHttpRequest`）随脚本一起结束。脚本也会在不起眼的地方运行，例如 `scroll` 读取的页面自定义 getter，或其他标签页消息的监听器。没有单独时限的脚本会在 30–35 s 后被结束（`ScriptLimit`）：运行时在启动脚本时记下时间（无需加锁），守卫线程每 5 s 查看一次。关闭标签页或引擎会结束其中残留的脚本，因此页面里的死循环不会一直占住线程。
- **`V8ActionGuard`**：面向离散交互（`click`、`type_text`、`scroll`、`hover`、`press`、`select_option`、`set_input_files`）与 iframe 操作的作用域 RAII 守卫，无论正常完成还是异步 Future 被取消/丢弃，都会停止守卫并调用 `cancel_terminate_execution()`，不会污染 `InternalPageState.js_terminated`。

### 性能分析（`event_loop/profile.rs`）

设置 `CHROMIA_EVENT_LOOP_PROFILE=1`（可选搭配 `CHROMIA_EVENT_LOOP_PROFILE_LABEL`）即可按 tick 采集微秒级耗时与 `deno_core` `RuntimeActivity` 计数（异步 op、定时器、未关闭资源）并在退出时输出直方图摘要。未启用时通过 `OnceLock` 缓存，零额外开销。

---

## 延伸阅读

- [architecture/js-runtime.md](js-runtime.md) — V8 158 运行时、Zero-JS WebIDL 与 `InternalPageState`
- [architecture/networking.md](networking.md) — 支撑动态脚本加载的单飞 H2 连接池与 `SubresourceCache`
- [reference/configuration.md](../reference/configuration.md) — 导航与构建超时预算环境变量
