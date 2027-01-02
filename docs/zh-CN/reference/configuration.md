# 配置指南 — 环境变量参考

> **语言**：[English](../../reference/configuration.md) | 简体中文

Chromia 支持通过环境变量调节导航预算、隐身身份、网络代理、V8 堆大小、快照与调试日志。所有变量均为可选，不设置时全部使用合理默认值。

`CHROMIA_*` 环境变量由引擎核心（单一 `chromia` crate 及其内部模块）读取。

---

## 导航与超时预算

导航循环以**墙钟时间预算**作为上限运行（非固定等待）：页面提前渲染完成即立即返回；重型 SPA 或挑战页则需要更高上限。基线为 15 s，可用以下变量覆盖：

| 变量 | 默认值 | 作用 |
|---|---|---|
| `CHROMIA_NAV_BUDGET_MS` | `15000`（15 s） | **全局**覆盖每个站点的单次导航预算上限。 |
| `CHROMIA_HOST_BUDGET_MS` | 未设置（基线 15 s） | **按主机后缀**覆盖预算，逗号分隔 `<host-suffix>=<ms>`（如 `example.com=45000,shop.example.com=90000`）。采用后缀匹配（`www.example.com` 匹配 `example.com`），重叠时**最长后缀优先**；格式错误的条目会被忽略。 |
| `CHROMIA_SECCPT_BUDGET_MS` | `140000`（140 s） | **Akamai sec-cpt 挑战类**（按响应标记识别）的通用预算上限。页内 SHA-256 PoW 在 V8 上约需 131 s；可设为 `30000` 快速跳过 PoW，或 `1000000` 取消上限。 |
| `CHROMIA_NAV_BUDGET_EXTEND_MS` | `25000`（25 s） | 第 0 轮已返回真实内容但仍处于渲染中时授予的一次性延长预算。 |
| `CHROMIA_BUILD_BUDGET_MS` | `25000`（25 s） | 构建阶段（HTML 解析 + 内联脚本执行）墙钟上限，防止 CPU 密集型内联脚本无限阻塞。 |

> 提高预算时，请同步确保外层单站超时大于对应预算（例如 140 s 的 sec-cpt 默认预算需要 ≥ 170 s 的外层超时）。

## 隐身、身份与网络

| 变量 | 作用 |
|---|---|
| `CHROMIA_PROFILE` / `CHROMIA_TARGET` | 为支持该变量的工具与示例选择隐身预设（如 `chrome_160_macos`、`firefox_135_macos`）。 |
| `CHROMIA_PROXY` | 为引擎默认 HTTP/TLS 栈指定出口代理 URL（`ProxyConfig::resolve`）。 |
| `CHROMIA_NO_SYSTEM_PROXY` | 设为真值（`1`/`true`/`yes`/`on`）时，禁用环境变量 `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY` 与操作系统代理自动探测（macOS `scutil` / Windows 注册表）。 |
| `CHROMIA_CSP_BYPASS` | 设置后仅解析和上报 CSP 而不拦截子资源请求（便于 A/B 对比 CSP 影响）。 |
| `CHROMIA_BLOCKER` / `CHROMIA_BLOCKER_RULES` | 启用可选广告/追踪拦截器（`blocker` feature）并指定规则文件路径。 |
| `CHROMIA_BEHAVIOR_SEED` | 为 Σ-Λ 拟人化行为引擎固定随机种子，获得可复现的鼠标/击键时序。 |

## 会话、Cookie 与状态共享

默认情况下，进程内多次导航会共享 Cookie Jar、HTTP 会话及已学习的 `Accept-CH` 提示（更贴近真实浏览器行为）。需要严格隔离或基准测试公平性时，可通过下列变量关闭：

| 变量 | 作用 |
|---|---|
| `CHROMIA_COOKIE_JAR` | 启动时预加载的 Cookie 文件路径（导入已有会话）。 |
| `CHROMIA_NO_SHARED_COOKIES` | 设置后不在多次导航间共享 Cookie Jar。 |
| `CHROMIA_NO_SHARED_SESSION` | 设置后不复用 HTTP 会话（每次导航使用全新连接与状态）。 |
| `CHROMIA_NO_SHARED_ACCEPT_CH` | 设置后不在导航间延续已学习的 `Accept-CH` 客户端提示升级。 |
| `CHROMIA_COOKIE_COLLISION_PAIRS` | 解决跨域名改名遗留 Cookie 冲突的可选清理规则，格式为逗号分隔 `<domain-a>=<domain-b>`（如 `twitter.com=x.com`）。当访问任一域名且 Cookie Jar 同时存在双方 Cookie 时，双方一并清空；默认未设置。 |

## V8 堆内存限制

| 变量 | 默认值 | 作用 |
|---|---|---|
| `CHROMIA_HEAP_MAX_MB` | `2048`（2 GB） | 单个页面的 V8 堆上限（MiB）。合适的值取决于部署环境：512 MB 的容器和 64 GB 的主机需要的值差别很大。 |
| `CHROMIA_HEAP_INITIAL_MB` | `512` | 第一次完整垃圾回收之前的堆大小（MiB）。设得太低时，V8 会在脚本大量分配内存期间反复回收。 |

页面达到上限时，它的脚本会被永久停止，当前调用返回错误，同一进程的其他页面不受影响。随后 Server 与 MCP 宿主会关闭该页面，在同一标签页重新导航即可继续。

在 macOS 与 Linux x64（glibc）上，V8 使用指针压缩：堆占用的内存减少约三分之一，而同一进程内所有页面和 Worker 的堆共享 4 GB。其中 1 GB 始终留空，因为 V8 无法拒绝这么大的单个对象：

| 所有堆合计 | 行为 |
|---|---|
| 超过 2 GB | 页面执行完命令后立即回收垃圾，而不是等待两秒。 |
| 超过 2.75 GB | 不再打开新页面。需要更多页面时请再启动一个进程。 |
| 超过 3 GB | 占用高于平均值的页面会先回收全部垃圾；如果仍然不够，再停止它的脚本。 |

如果单个进程需要更多内存，可以关闭指针压缩进行构建。此时与其他平台一样没有上述限制，默认值为两倍：

```bash
cargo build --release -p chromia_manager --no-default-features
```

这会关闭 Cargo 特性 `pointer-compression`；`chromia`、`chromia_manager` 和 `chromia_mcp` 默认启用它。

V8 只能停止脚本，不能停止它自己的内置函数。因此，单次就填满数 GB 的调用（例如对超大文本执行 `JSON.parse`）可能越过上限；如果耗尽全部空间，整个进程会结束。运行不受信任的页面时，请调低 `CHROMIA_HEAP_MAX_MB`，或减少每个进程的会话数。

无法解析或为 0 的值会打印警告并回退默认值；初始值大于上限时会自动截断至上限。

## V8 启动快照与性能

| 变量 | 默认值 | 作用 |
|---|---|---|
| `CHROMIA_NO_SNAPSHOT` / `CHROMIA_USE_SNAPSHOT` | 默认**开启** | V8 158 启动快照**默认开启**（进程内 `OnceLock` + 原子落盘缓存）。设为 `CHROMIA_NO_SNAPSHOT=1`（`true`/`yes`）或 `CHROMIA_USE_SNAPSHOT=0`（`false`/`no`）可关闭快照回退冷启动。 |
| `CHROMIA_NO_SNAPSHOT_CACHE` | 未设置 | 禁用磁盘快照缓存（强制每进程在内存中构建）。 |
| `CHROMIA_SNAPSHOT_CACHE` | 系统临时目录下的 `chromia-<uid>` | 覆盖磁盘快照缓存目录。能写入该目录的人即可在进程内执行代码。 |

> **嵌入提示**：从 `deno_core 0.408+`（当前为 `0.415` / V8 158）起，V8 Isolate 必须在已进入的 Tokio 运行时上下文中构造，否则延迟前台 GC 任务会触发 `std::process::abort()`。`chromia` 的同步构造函数在调用方缺少运行时会自动进入进程级兜底运行时，因此在普通 `fn main` 或 `#[test]` 中直接构造 `BrowserJsRuntime::new` 依然安全。

## 调试与追踪标志

| 变量 | 作用 |
|---|---|
| `CHROMIA_DEBUG_NAV` | 输出详细导航日志：请求发送、预算/看门狗事件、挑战轮询、Cookie 增量重试与挑战检测日志。 |
| `CHROMIA_FP_OUTDIR` | 导出采集到的指纹产物目录。 |
| `CHROMIA_DUMP_POST_DIR` | 导出发出的 POST 请求体目录（用于请求载荷排查）。 |
| 子系统细粒度开关：`CHROMIA_CHALLENGE_TRACE`、`CHROMIA_SECCPT_TRACE`、`CHROMIA_DEBUG_REDIRECTS`、`CHROMIA_DEBUG_CHILD_REALM`、`CHROMIA_VARIANCE_LOGS` | 分别追踪拦截挑战、sec-cpt、重定向、子 iframe 领域及跨次运行差异，仅供开发排查使用。 |

### 耗时剖析标志

用于输出阶段墙钟耗时（与隐身配置 `CHROMIA_PROFILE` 无关）：

| 变量 | 作用 |
|---|---|
| `CHROMIA_BUILD_PROFILE` | 记录构建阶段（HTML 解析 + 内联脚本）耗时。 |
| `CHROMIA_WARM_PROFILE` | 记录温导航耗时。 |
| `CHROMIA_EVENT_LOOP_PROFILE` / `CHROMIA_EVENT_LOOP_PROFILE_LABEL` | 剖析事件循环耗时（后者为对比标签）。 |
| `CHROMIA_SAMPLE_PROFILE` | 在 `sweep_metrics` 中启用采样配置输出（仅 Chrome 预设）。 |

## 批量扫描示例（`sweep_metrics`）

```bash
cargo run --release -p chromia --example sweep_metrics -- <profile> <corpus.json> <out.json>
```

| 变量 | 作用 |
|---|---|
| `CHROMIA_SWEEP_POOL` | 使用**温页面池**加速。⚠️ 温路径会跳过挑战跟随循环导致挑战站点低估，正式数据请保持关闭（冷路径）。 |
| `CHROMIA_PARALLEL_WORKERS` | 进程内 `holistic_sweep` 测试的并发工作数。 |
| `CHROMIA_SAMPLE_PROFILE` | 在 `sweep_metrics` 中启用采样配置输出（仅 Chrome 预设）。 |

---

> 仅由 `#[ignore]` 联网集成测试读取的变量（例如 `CHROMIA_TEST_PROXY`）不影响常规运行，故不在此列出。
