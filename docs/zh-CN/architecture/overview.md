# Chromia 架构设计（`0.3.4`）

> **语言**：[English](../../architecture/overview.md) | 简体中文

Chromia 是基于 **Rust 2024 Edition**（MSRV `1.91`）从零构建的无头浏览器引擎，内置 V8 `158.1.0`（`deno_core 0.415`）、自研 BoringSSL TLS + HTTP/1.1/2/3 网络栈，以及 100% 原生零 JS WebIDL 接口层（`crates/chromia/src/` 下 `0` 个 `.js` 引导文件）。

- **代码仓库**：`https://github.com/tiwe0/Chromia`
- **许可证**：采用 **GNU AGPL v3.0 或更高版本**（`AGPL-3.0-or-later`，见根目录 [`LICENSE`](../../../LICENSE)）与 **商业 / OEM 许可**（见 [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)）双重许可；上游 `browser_oxide` 的 MIT / Apache-2.0 声明完整保留在 [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md)。所有第三方依赖均保持宽松许可（由 [`deny.toml`](../../../deny.toml) 强制校验）。
- **发行包**：Rust 引擎 crate `chromia`、REST/WS 控制面服务 `chromia-manager`、MCP 服务 `chromia-mcp`、Python SDK（`pip install chromia`，PyPI `0.3.4`）以及 Node.js N-API SDK（`npm install chromia-browser`，npm `0.3.4`）。

Chromia 通过自研 TLS + 指纹 + V8 引擎原生渲染受现代反爬系统保护的页面，代码库中**不包含任何针对特定反爬厂商的绕过代码**（实测通过率与 Kasada 等已知差距见 [`SCOPE.md`](../../../SCOPE.md) 与 [`reference/benchmark.md`](../reference/benchmark.md)）。

---

## 核心设计原则

1. **默认零检测痕迹** — 无 Chromium 进程、无 CDP 自动化标记，`window` / `globalThis` 上零非标准全局属性、零 `Symbol.for` 键。内部运行时状态全部保存在纯 Rust `OpState`（`InternalPageState`）与 V8 私有槽（`v8::Private`）中。
2. **单一内聚引擎 Crate（`chromia`）** — 浏览器全部子系统（`dom`、`html_parser`、`css_*`、`layout`、`canvas`、`js_runtime`、`event_loop`、`workers`、`net`、`stealth`、`profile_store`、`tab_context`、`protocol`、`host`）均组织为 `crates/chromia` 内的模块化子目录，避免跨 crate 粘合开销。
3. **100% 原生 WebIDL（Zero-JS）** — 所有标准浏览器接口均由 Rust 直接通过 `v8::FunctionTemplate` + `v8::Signature` 构建为真正的原生函数（`[native code]`），一致覆盖 `Window`、同源 `v8::Context` iframe、跨源 `ChildIframe` 与 `DedicatedWorkerGlobalScope`。
4. **宽松第三方依赖树** — CSS 词法解析、选择器匹配、值计算与层叠全部自研，不引入 Servo 的 MPL crate。`deny.toml` 机械化强制执行宽松许可，仅对两个明确标注的例外放行（`deno_core` 传递引入的未修改 `cooked-waker`，以及默认关闭的 `blocker` 特性下的可选 `adblock`）。
5. **有界内存与可抢占执行** — 捕获环形缓冲、子资源缓存、下载缓冲、布局计算与 JS 求值均具备显式上限与墙钟时间守卫（`V8DeadlineWatcher` / `V8ActionGuard`）。

---

## 工作区与包结构

```text
Chromia/
├── Cargo.toml                     # 根工作区（chromia、chromia_manager、chromia_mcp）
├── deny.toml                      # 许可证、安全公告与依赖源策略
├── crates/
│   ├── chromia/                   # 核心浏览器引擎 crate
│   │   └── src/
│   │       ├── page.rs            # Page 生命周期与导航入口
│   │       ├── page_spa.rs        # SpaWaitOptions：导航后的等待
│   │       ├── page_wait.rs       # 等待选择器、函数或网络静默
│   │       ├── v8_deadline.rs     # V8DeadlineWatcher、V8ActionGuard：结束运行过久的脚本
│   │       ├── page_eval.rs       # 支持 Promise 等待与原生 V8 JSON 序列化的 JS 求值
│   │       ├── page_locator/      # 无状态 Locator、防 ABA ElementHandle 与 Σ-Λ 交互
│   │       ├── page_extract/      # 零 eval 单次批量结构化 DOM 提取
│   │       ├── page_interact*.rs  # Σ-Λ 拟人交互：click/type/scroll/wait_for/hover/press/select_option
│   │       ├── page_files.rs      # 原生 <input type="file"> FileList 注入
│   │       ├── page_frames*.rs    # 统一同源与跨源 iframe 定位与操作
│   │       ├── page_persistence.rs# 持久化配置状态与 NavBudget 预算控制
│   │       ├── page_diagnostics.rs# 可选 `--features debug` 诊断与预览钩子
│   │       ├── host/              # 多标签 EngineHandle / InstanceHandle / InstanceManager
│   │       ├── tab_context/       # 多标签 BrowserContext（跨标签共享 Cookie/存储/缓存）
│   │       ├── profile_store/     # 磁盘持久化 ProfileConfig + Cookie/Storage/IndexedDB
│   │       ├── net/               # BoringSSL TLS、H1/H2/H3、代理、拦截器、缓存、WS、下载
│   │       ├── js_runtime/        # V8 158（deno_core 0.415）、快照、扩展与原生 webidl/
│   │       ├── event_loop/        # BrowserEventLoop、空闲检测与性能分析
│   │       ├── workers/           # WebWorker 隔离包装（配合 worker_ext 线程隔离）
│   │       ├── dom/               # Arena DOM（NodeId）、Shadow DOM、表单与瞬态 :hover 状态
│   │       ├── html_parser/       # html5ever TreeSink → Arena DOM
│   │       ├── css_{parser,selectors,values,cascade}/ # 自研 CSS 引擎
│   │       ├── layout/            # Taffy + BudgetedLayoutTree（64 项缓存与步数/时间上限）
│   │       ├── canvas/            # 基于 Skia 的 Canvas 2D + 音频/WebGL 指纹表面
│   │       ├── stealth/           # Chrome 160 主预设、贝叶斯生成器、Σ-Λ 行为引擎
│   │       ├── protocol/          # CDP 协议适配器
│   │       └── pool.rs            # 单线程预热 PagePool（`reset_for_reuse`）
│   ├── chromia_manager/           # HTTP REST + WebSocket JSON-RPC 控制面服务（`chromia-manager`）
│   ├── chromia_mcp/               # Model Context Protocol 服务（`chromia-mcp`，16 个工具）
│   ├── chromia_py/                # 独立 PyO3 abi3-py38 原生扩展工作区
│   └── chromia_node/              # 独立 napi-rs 原生插件工作区
├── python/                        # 纯 Python 包（`chromia` 0.3.4）：同步/异步/定位器/语法糖/Scrapy
├── node/                          # Node.js/TypeScript 包（`chromia-browser` 0.3.4）与 npm/
└── docs/
    ├── api/openapi.yaml           # 正式 OpenAPI 3.1.0 规范（85 条路径 / 95 个操作）
    ├── api/ws-schema.json         # 正式 WebSocket JSON-RPC Draft 2020-12 Schema（68 个方法）
    └── getting-started/, guides/, architecture/, reference/, zh-CN/
```

`crates/chromia_py` 与 `crates/chromia_node` 作为独立工作区被根 `Cargo.toml` 排除，因为它们将 V8 编译为独立的 `cdylib` 产物（在 macOS、Windows 与 Linux `x86_64`/`aarch64` 上均直接链接预编译 V8 158），并由各自独立的 CI/发布工作流构建。

---

## 高层数据流

```text
  调用方（Rust API / Python SDK / Node.js SDK / chromia-manager REST & WS / chromia-mcp）
                                      │
                                      ▼
                host::InstanceManager / InstanceHandle / TabHandle
                   （单实例 BrowserContext + 隔离 HttpClient）
                                      │
                                      ▼
                          Page（独立 V8 Isolate）
          ┌───────────────────────────┼───────────────────────────┐
          ▼                           ▼                           ▼
   net::HttpClient             js_runtime (V8 158)        dom + css_* + layout
   - BoringSSL TLS (JA4)       - Zero-JS 原生 webidl/     - Arena DOM + Shadow DOM
   - H1 / H2（单飞连接池）      - 默认开启启动快照          - 自研 CSS 1–4 引擎
   - H3（quinn + h3）          - 同源/跨源 iframe 上下文    - BudgetedLayoutTree
   - 策略 → 缓存 → 网络         - 独立线程 Web Workers     - Skia Canvas 2D
   - 捕获 / WS / 下载           - V8DeadlineWatcher 守卫
```

---

## 外部依赖清单（`crates/chromia/Cargo.toml`）

下表每一项均直接核对自 `crates/chromia/Cargo.toml`（`0.3.4`）：

| Crate | 版本 | 许可证 | 职责 |
|---|---:|---|---|
| `deno_core` / `deno_error` | `0.415` / `0.7` | MIT | V8 `158.1.0` 运行时、`#[op2]` 操作、事件循环与启动快照 |
| `tokio` / `futures-util` | `1.55+` / `0.3` | MIT / Apache-2.0 | 异步执行器与流组合子 |
| `boring2` / `tokio-boring2` / `boring-sys2` | `4.15` | Apache-2.0 | BoringSSL TLS（`pq-experimental`、`cert-compression`） |
| `http` / `http2` / `httparse` / `bytes` | `1` / `0.5` / `1` / `1` | MIT / Apache-2.0 | HTTP/1.1 与可定制指纹的 HTTP/2 客户端栈 |
| `quinn` / `h3` / `h3-quinn` / `rustls` | `0.11` / `0.0.8` / `0.0.10` / `0.23` | MIT / Apache-2.0 | QUIC 与 HTTP/3 传输层 |
| `tokio-tungstenite` | `0.30` | MIT | WebSocket 客户端（`ws://` / `wss://`）与服务端支持 |
| `flate2`（`zlib-rs`）/ `brotli` / `zstd` | `1` / `8` / `0.13` | MIT / Apache-2.0 / BSD | 内容解压缩与字节对齐 PNG 压缩 |
| `html5ever` / `markup5ever` | `0.39` | MIT / Apache-2.0 | WHATWG HTML5 标准解析器 |
| `skia-safe` / `png` / `image` | `0.99` / `0.17` / `0.25` | MIT / Apache-2.0 | Canvas 2D 光栅化与 PNG/JPEG 编解码 |
| `fontdb` / `rustybuzz` / `swash` | `0.23` / `0.20` / `0.2` | MIT / Apache-2.0 | 字体发现、OpenType 塑形与字形度量 |
| `taffy` | `0.12` | MIT | Flexbox/Grid/Block 布局引擎（`BudgetedLayoutTree`） |
| `rustfft` | `6` | MIT / Apache-2.0 | Web Audio FFT 与确定性音频指纹 |
| `sha1` / `sha2` / `rand` / `rand_chacha` / `rand_distr` | `0.11` / `0.10` / `0.6` | MIT / Apache-2.0 | WebCrypto、确定性随机种子、Σ-Λ 运动学分布 |
| `serde` / `serde_json` / `serde_yaml_ng` / `url` / `chrono` | `1` / `0.10` / `2` / `0.4` | MIT / Apache-2.0 | 序列化、配置文件解析、URL 解析与时间戳 |
| `glow` *（可选 `webgl-render`）* | `0.18` | MIT / Apache-2.0 | 可选 OSMesa 软件 OpenGL 后端（默认关闭） |
| `adblock` *（可选 `blocker`）* | `0.13` | MPL-2.0 | 可选广告/追踪拦截引擎（默认关闭） |

**许可证合规性**：零 GPL/LGPL/AGPL 依赖。`deny.toml` 中仅允许两个带理由的 MPL-2.0 例外：`cooked-waker`（`deno_core` 未修改传递依赖）与可选 `adblock`（`blocker` 特性，默认关闭）。

---

## 可选 Cargo 特性（`crates/chromia`）

- `pointer-compression`（默认开启，`chromia_manager` 与 `chromia_mcp` 同样适用）：V8 堆占用减少约三分之一，但同一进程的所有堆共享 4 GB（macOS、Linux x64 glibc），详见[配置参考](../reference/configuration.md#v8-堆内存限制)。
- `debug`（默认关闭）：启用 `Page::diagnostics` 与有界控制台/错误历史；在 `chromia_manager` 中同时开启内置调试检查器 `/ui` 及诊断/预览接口。
- `blocker`（默认关闭）：启用基于 `adblock` 的内置过滤引擎（`net/blocker.rs`）。
- `webgl-render`（默认关闭）：链接 `glow` 软件 GL 后端以支持完整 WebGL 像素回读。

---

## 延伸阅读

- [architecture/networking.md](networking.md) — BoringSSL TLS、HTTP/1.1/2/3、连接池单飞合并、拦截器、缓存、WS 捕获与下载
- [architecture/js-runtime.md](js-runtime.md) — V8 158、Zero-JS 原生 WebIDL、快照、弱引用槽释放、iframe 与 MSE
- [architecture/event-loop.md](event-loop.md) — 定时器、内部宏任务、动态 SPA 脚本加载器、容忍 SSE 的 `networkidle` 与超时守卫
- [architecture/workers.md](workers.md) — 线程隔离 `Worker`/`SharedWorker`、`ServiceWorker`、`BroadcastChannel` 与 `BlobRegistry`
- [architecture/memory.md](memory.md) — RSS 实测、`PagePool`、有界环形缓冲、`SubresourceCache` 与 `BudgetedLayoutTree`
- [api/openapi.yaml](../../api/openapi.yaml) 与 [api/ws-schema.json](../../api/ws-schema.json) — 控制面 REST 与 WebSocket JSON-RPC 正式规范
