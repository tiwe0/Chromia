# 内存占用与资源上限

> **语言**：[English](../../architecture/memory.md) | 简体中文

Chromia 在一个进程中运行所有页面，而 Chrome 至少会为每个会话启动一个进程。两者的对比见[性能](../reference/performance.md)。

所有长期存在的子系统都有固定上限，因此无论处理多少页面，内存都保持平稳。

---

## V8 堆限制与启动快照

### 单 Isolate V8 堆上限（`js_runtime/heap.rs`）

| 环境变量 | 默认值 | 说明 |
|---|---:|---|
| `CHROMIA_HEAP_MAX_MB` | `2048` | 单个页面的堆上限（`DEFAULT_HEAP_MAX_MB`）。达到上限的页面会被停掉，其他页面照常运行。堆里是脚本的对象，不包括文档，也不包括 `ArrayBuffer` 的内容。 |
| `CHROMIA_HEAP_INITIAL_MB` | `512` | 第一次完整垃圾回收之前的堆大小（`DEFAULT_HEAP_INITIAL_MB`）。 |

在 macOS 与 Linux x64（glibc）上，V8 使用指针压缩，同一进程的所有堆共享 4 GB。新页面在创建堆之前就先占用自己的份额，因此同时打开的许多页面不会都看到同一块空闲空间。关闭方法与细节见[配置参考](../reference/configuration.md#v8-堆内存限制)。

### 空闲页面（`host/idle.rs`）

Server 或 MCP 宿主中的页面等待下一条命令超过 2 秒时，会回收垃圾并归还栈中未使用的部分。每次只需几毫秒，页面内存再次增长后才会重复。当进程的所有堆合计超过 2 GB 时，页面不再等待这 2 秒。

### V8 158 启动快照（`js_runtime/snapshot.rs`）

- **默认开启**（`should_use_snapshot() == true`），直接从预初始化快照恢复运行时状态，大幅降低冷启动开销。
- 磁盘缓存以当前可执行文件大小 + 修改时间、Chromia 与 V8 版本和 op 表为键自动失效（可用 `CHROMIA_SNAPSHOT_CACHE` 指定目录、`CHROMIA_NO_SNAPSHOT_CACHE` 关闭磁盘缓存，或用 `CHROMIA_NO_SNAPSHOT=1` / `CHROMIA_USE_SNAPSHOT=0` 关闭快照）。

---

## 预热复用：`PagePool` 与 `reset_for_reuse`（`pool.rs`、`webidl/mod.rs`）

`PagePool` 在单线程内复用已预热的 `Page` Isolate，跳过 Isolate 创建与初始化成本。每次借出页面前，`PagePool::acquire` 均会先执行 `page.reset_for_reuse()` 再调用 `page.reload_html(...)`。

`webidl::reset_for_reuse` 会彻底清理上一文档留下的全部瞬态结构，防止常驻进程堆随导航次数增长：
- 事件监听器、所有定时器、动画帧与空闲回调，以及孤儿 Worker 消息泵
- `MutationObserver` / `ResizeObserver` / `IntersectionObserver` 注册表与 `Performance` 缓冲
- DOM 包装器缓存、自定义元素注册表、CSSOM 计算样式缓存、`Selection` 与 `History`
- `MediaSourceUrlRegistry` 与 realm `PRIV_MS_BLOB_URLS` 表、`FontFaceSet`、`Canvas`/`WebGL`/`WebGPU` 瞬态状态及 `humanize` 鼠标/悬停状态缓冲

*提示*：`PagePool` 适用于常规内容抓取；遇到挑战页时建议使用冷启动 `Page::navigate`（或多标签 `InstanceManager`）。同时，`BrowserJsRuntime::drop` 与 `Worker::drop`（`worker_thread.rs`）在销毁 Isolate 前都会调用 `webidl::dispose_isolate_weak_slots` 安全注销弱引用。

---

## 引擎子系统内存硬上限汇总

以下上限均直接核对自 `crates/chromia/src/` 源码常量：

| 子系统 | 模块 | 有界容量 / 预算 |
|---|---|---|
| **跨标签 `SubresourceCache`** | `net/subresource_cache.rs` | 总计 **`64 MiB`**（`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`）、单条 **`4 MiB`**（`MAX_SUBRESOURCE_CACHE_ENTRY_BYTES`）、最多 **`4,096`** 条（`MAX_SUBRESOURCE_CACHE_ENTRIES`），O(1) 侵入式 LRU 淘汰，最大 TTL `86,400s` |
| **HTTP `CaptureRing`** | `net/capture_types.rs` | 最多 **`128`** 条（`MAX_CAPTURE_ENTRIES`）、总计 **`32 MiB`**（`MAX_CAPTURE_TOTAL_BYTES`），单响应体默认 `2 MiB` / 硬顶 `16 MiB`，最多 `64` 条规则 |
| **WebSocket `WsCaptureRing`** | `net/ws_capture.rs` | 最多 **`256`** 帧（`MAX_WS_CAPTURE_ENTRIES`）、总计 **`16 MiB`**（`MAX_WS_CAPTURE_TOTAL_BYTES`），单帧默认 `1 MiB` / 硬顶 `8 MiB`，最多 `64` 条规则 |
| **`DownloadInterceptor`** | `net/download.rs` | 最多 **`32`** 个下载（`MAX_DOWNLOADS`）、单文件 **`16 MiB`**（`MAX_DOWNLOAD_FILE_BYTES`）、总计 **`32 MiB`**（`MAX_DOWNLOAD_TOTAL_BYTES`） |
| **`APIRequestContext`** | `net/api_request.rs` | 请求体上限 `16 MiB`、响应体上限 `32 MiB`、最多 `10` 次重定向（零 V8 Isolate 分配） |
| **`InternalPageState`** | `js_runtime/internal_state.rs` | 有界 `VecDeque`：`512` 条脚本错误、`512` 条 fetch 日志、`256` 条 Cookie 写入、`512` 条性能资源条目、`256` 条 CSP 违规 |
| **`BudgetedLayoutTree`** | `layout/budget_tree.rs` | 单节点 **`64` 项**相联测量缓存（`MAX_MEASURE_CACHE_ENTRIES`）、单次布局上限 **`120,000`** 缓存未命中步数（`DEFAULT_MAX_LAYOUT_STEPS`）、**`120 ms`** 墙钟预算（`DEFAULT_MAX_LAYOUT_DURATION`）、最大递归深度 **`96`**（`MAX_LAYOUT_DEPTH`）— 消除深层嵌套 Flexbox $O(3^d)$ 卡顿并约束内存 |

---

## 延伸阅读

- [architecture/overview.md](overview.md) — 引擎总体架构与模块职责
- [reference/performance.md](../reference/performance.md) — 内存与 CPU 时间，与其他浏览器对比
- [reference/benchmark.md](../reference/benchmark.md) — 反爬通过率与跨标签子资源缓存实测基准
- [reference/configuration.md](../reference/configuration.md) — 堆限制、快照与超时预算环境变量
- [architecture/layout.md](layout.md) — `BudgetedLayoutTree` 缓存与步数/深度预算设计
