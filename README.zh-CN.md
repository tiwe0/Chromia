<p align="center">
  <img src="assets/logo.png" alt="Chromia" width="140" />
</p>

<h1 align="center">Chromia</h1>

<p align="center">
  <strong>基于 Rust 原生内核的隐身无头浏览器引擎 —— 原生 V8 WebIDL、持久化指纹环境与多实例控制平面</strong>
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md"><strong>简体中文</strong></a>
</p>

<p align="center">
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg" alt="License: MIT OR Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/built%20with-Rust%202024%20(1.91+)-orange.svg" alt="Rust 2024 (1.91+)" />
  <img src="https://img.shields.io/badge/V8-158%20(deno__core%200.415)-blue.svg" alt="V8 158" />
  <img src="https://img.shields.io/badge/identity-Chrome%20160-4285F4.svg" alt="Chrome 160" />
  <img src="https://img.shields.io/badge/JS%20bootstrap-0%20files%20(100%25%20Rust%2FV8)-brightgreen.svg" alt="Zero JS Bootstrap" />
  <img src="https://img.shields.io/badge/Chrome%20148%20WebIDL-100%25%20(960%2F960)-brightgreen.svg" alt="Chrome 148 WebIDL: 100%" />
  <img src="https://img.shields.io/badge/bindings-Rust%20%C2%B7%20Python%20%C2%B7%20MCP%20%C2%B7%20REST%2FWS-informational.svg" alt="Bindings: Rust · Python · MCP · REST/WS" />
</p>

---

**Chromia** 是一款使用 Rust 从零构建的零 JS 隐身无头浏览器引擎，集成了 Arena 内存布局的 DOM/CSS/Layout 引擎、支持单飞（Single-Flight）HTTP/2 连接合并的 BoringSSL TLS/JA4 指纹模拟、搭载 **100% 原生 Rust/V8 WebIDL（`crates/chromia/src/` 下 `0` 个 `.js` 引导或拟人化脚本）** 的 V8 158.1.0 运行时、完整多标签 `BrowserContext`、持久化指纹环境，以及多实例 HTTP REST / WebSocket 控制平面 —— **底层无 Chromium 进程，无 Chrome DevTools Protocol (CDP) 驱动痕迹**。

> **当前状态：pre-1.0，源码编译使用。** 尚未发布至 crates.io 或 PyPI，请通过 Cargo 与 `maturin develop` 从源码构建。采用 **MIT OR Apache-2.0** 双许可协议。

## 核心能力

- **Rust 2024 Edition 与 V8 158.1.0（`deno_core` 0.415）**：工作区采用 `edition = "2024"` / `resolver = "3"`（MSRV **1.91+**）；完整支持 ES2025/2026（含原生 `Temporal`）、WebAssembly、JIT，并**默认启用 V8 158 启动快照**与统一堆上限及磁盘缓存（可通过 `CHROMIA_NO_SNAPSHOT=1` 或 `CHROMIA_USE_SNAPSHOT=0` 关闭）。
- **零 JS 100% 原生 Rust/V8 WebIDL 引擎（`crates/chromia/src/` 下 `0` 个 `.js` 文件）**：全部 19 个遗留 JS 引导/拟人化脚本（12,979 行）已彻底退役并迁移为真实 `v8::FunctionTemplate` + `v8::Signature` 原生实现（原生 `[native code]`、严格 receiver 品牌校验、无 GC 环的 `v8::Private` 插槽、零 JS 闭包、零 `BOOTSTRAP_JS` 快照），完整覆盖 **509 个全功能原生接口 + 401 个表驱动原生表面构造器 + 7 个历史别名 + `NodeFilter`**：DOM/HTML/Forms/SVG/MathML/XML/CustomElements、Canvas 2D（`skia-safe` 0.99）、WebGL 1/2、WebGPU、Fonts/Media/WebRTC、WebCrypto、Streams、Fetch/XHR/WebSocket/SSE/BroadcastChannel、原生 Rust `OpState` `IndexedDB`、`CacheStorage`、`Window`/`WindowProxy`/`Screen`/`VisualViewport`/TrustedTypes/PaymentRequest、完整 `Navigator`/`WorkerNavigator` 生态、按隔离域独立的原生 `Intl`/`Date` 时区/解析/Setter 包装、`Worker`/`SharedWorker`/`ServiceWorker*`、原生 Σ-Λ 行为拟人化器，以及无 GC 环的原生 V8 `v8::Context` iframe 隔离域（完整保留父级 `HttpClient` CookieJar 与代理配置）。
  - 与本地真实 `/usr/bin/google-chrome` 148 差分对比：**Secure Window 100.0%（960/960）**、**Secure Worker 100.0%（298/298）**、**Insecure Window 100.0%（735/735）**，**0 个 `[SecureContext]` 泄漏，0 处形态/原型链差异**。
- **零痕迹生产隐身、事件循环对齐与有界 Flex 布局**：
  - **默认构建与 `--features debug` 均保持零 JS 痕迹**：`window`/`globalThis` 上零内部全局变量、零 `Symbol.for` 泄漏；所有诊断与遥测数据仅存于 Rust `OpState`（`InternalPageState`）与 `v8::Private`，`Document.prototype.cookie`、`fetch`、`XMLHttpRequest` 与 `window.onerror` 始终保持原生未篡改状态（`[native code]`）。
  - **Chrome 对齐的宏任务调度**：`ResizeObserver`、`IntersectionObserver`、`window.postMessage`、`MessageChannel` 及延迟 `<script>` 事件均在宏任务边界派发，内部计时器采用独立负数 ID 避免被页面 `clearTimeout()` 误清，并实现 `focus`/`blur` 去重，彻底消除 React 水合错误 `#327`。
  - **`BudgetedLayoutTree`（`taffy`）**：每节点 64 槽位关联测量缓存配合步数/时间/深度硬上限，彻底消除深层嵌套 Flexbox DOM 树的指数级布局卡顿。
- **并行异步 HTTP/2 动态脚本加载与单飞（Single-Flight）H2 连接池自愈**：
  - 动态插入的 `<script>` 与 `<link rel="stylesheet">` 通过共享 HTTP/2 连接池并行拉取（单页 **32** 并发、上限 **512** 个资源），遵循 WHATWG HTML §4.12.1.1 `"force async"` 语义与非异步脚本插入顺序执行队列，并强制执行 CSP 与 `nonce` 校验。
  - 按 `(host, port)` 维度的**单飞 HTTP/2 建连合并**（`net/pool.rs`）将冷主机并发子资源突发折叠为 1 次 TCP+TLS+H2 握手并配备取消安全的 RAII 唤醒机制，同时内置基于代际校验的故障连接淘汰（遇到 `connection reset`/`GOAWAY`/`unexpected EOF` 或驱动退出自动驱逐），杜绝坏连接污染连接池。
- **高阶原生 Σ-Λ 交互动作 API（`click`、`type`、`scroll`、`wait_for`）**：
  - 纯 Rust/V8 原生动作驱动（覆盖 `Page::{click, type_text, scroll, wait_for}`、`InstanceManager`/`InstanceHandle`/`TabHandle`、REST、WebSocket、Python SDK 与 MCP），全程派发 `isTrusted === true` 真实事件：Sigma-Lognormal 鼠标轨迹、CMU+Buffalo 双字键入节奏（`MAX_TYPE_TEXT_LEN = 65_536`）、兼容 React 受控组件的原生值 Setter、惯性曲线滚轮/滚动步进、循环 `<label>` / 禁用控件 / 死循环监听器防护，且零 JS 全局变量泄漏。
- **Wave A —— 零痕迹网络响应捕获、`wait_for_response`、无 V8 `APIRequestContext`、资源拦截/Mock 与 `BandwidthMeter`**：
  - 纯 Rust `NetworkInterceptor` 与无锁 `BandwidthMeter` 严格运行在 `HttpClient` / `SharedBrowserContext` / `fetch_ext` 层（**零 JS 全局变量、零 JS 猴子补丁、零敏感请求头/正文日志**）：
    - **响应捕获与无竞态 `wait_for_response`**：有界 FIFO `CaptureRing`（`128` 条 / `32 MiB`，单响应体上限 `16 MiB`）、线性时间 Thompson NFA 正则引擎 `url_regex.rs`（`Substring`/`Glob`/`Regex`）、RAII 临时等待器，以及实例销毁即时取消。
    - **资源拦截与合成响应（`NetworkPolicy`）**：支持 `block_resource_types`（`document`/`script`/`stylesheet`/`image`/`media`/`font`/`fetch`/`xhr`/`other`）、`block_url_patterns`、`allow_url_patterns`（始终优先放行）与 `mock_responses`（解码前 Base64 长度硬限制）。
    - **无 V8 `APIRequestContext`（`POST /api/v1/instances/{id}/request`、WS `http.request`、Python `browser.request()`）**：直接复用实例的 BoringSSL TLS/H2 连接池、代理/绕过规则与共享 `CookieJar`（响应非 `HttpOnly` `Set-Cookie` 自动同步至打开标签页并严格隔离 `HttpOnly`，跨源重定向自动剥离 `Authorization`/`Proxy-Authorization`/`Cookie`，HTTPS→HTTP 降级自动清除 `Referer`/`Origin`）。
- **C1 —— 单实例跨标签不可变 `SubresourceCache`**：
  - 纯 Rust O(1) 侵入式 LRU 缓存（总容量 `64 MiB` / 单条目 `4 MiB` / `4,096` 条，按实例默认开启并支持 `disable_subresource_cache: true` 关闭；严格隔离于单实例 `SharedBrowserContext` 内，绝不跨实例或跨环境共享）。
  - 严格遵循 RFC 9111 缓存规则（仅缓存 `GET` + `200` + `{Script, Stylesheet, Font, Image}`；支持带引号的 `immutable`/`max-age` 且 TTL 上限 24h；拒绝 `no-store`/`no-cache`/`max-age=0`/`Set-Cookie`/`Vary: *|Cookie|Authorization`），强制 `NetworkPolicy → SubresourceCache → Network` 优先级（提供 `DELETE /api/v1/instances/{id}/network/cache`、WS `network.clear_cache` 与 `GET /network/stats` `subresource_cache` 指标）。
  - 实测登录态双标签 `x.com/home`：**带宽降低 `80.7%`**（`14.92 MiB → 2.89 MiB`）、**子资源命中率 `94.8%`**（`164` 次命中）、**端到端延迟降低 `49.9%`**（`9.01s → 4.52s`，**提速 2.0×**）。
- **韧性 SPA 等待、纯净文本/裁决、超时状态保留与 `await_promise` 异步求值**：
  - 当调用方显式指定导航超时，构建期预算自动放宽超过默认 25 s 上限（仍尊重显式设置的 `CHROMIA_BUILD_BUDGET_MS`）。
  - **提交前（pre-commit）**导航失败或超时完整保留原 `Page` 与标签元数据；**提交后（post-commit）**超时保留已部分渲染的 `Page`，确保 `/evaluate`、`/query`、`/diagnostics`、`/preview` 与 `GET /tabs` 立即可检查。
  - **容忍 SSE/心跳的 `wait_for_network_idle_ms`**：自动豁免 `Accept: text/event-stream` 与持续 ≥5 s 的长轮询，防止 `networkidle` 死锁；导航与建标签接口支持可选 `network_idle_max_inflight`（默认 `0`，如设为 `2` 即 `networkidle2`）。
  - **纯净可见文本、实时 DOM 裁决与细粒度错误码**：纯 Rust `dom_text` 从 `Page::text_content()`、REST `text` 与 MCP `fetch_page` 中剔除 `<script>`/`<style>`/`<noscript>`/`<template>`/`hidden` 与内联 `display: none`；实时 DOM 裁决准确将有效静态页（如 `example.com`）判定为 `pass` 同时保留未水合 SPA 空壳告警；提供独立错误码（`404 element_not_found`、`504 navigation_timeout`、`504 evaluate_timeout`、`504 wait_timeout`）、单层清晰超时文案及零无门控生产 `stderr` 输出。
  - **全栈 `await_promise`（兼容别名 `awaitPromise`）与 `timeout_ms`**（`1..=120_000`，默认 `30_000`）：覆盖 `Page::evaluate_with_options`、`InstanceManager`、REST `/evaluate` 与 `/tabs/{tab_id}/evaluate`、WebSocket `page.evaluate` 与 `tab.evaluate`、CDP `Runtime.evaluate`、MCP `evaluate`，以及 Debug UI `/ui` REPL 中的 `Await Promise` 开关。
- **完整多标签 `BrowserContext`（`SharedBrowserContext`）**：
  - 单实例内支持多标签并发运行（独立 V8 线程，`max_tabs` 默认 **32**、上限 **64**；自动创建 `tab-1` 保证 100% 向后兼容；基于 `TabInbox` 的零 CPU 空闲事件唤醒）。
  - 同实例内共享 `HttpClient`/CookieJar/代理/TLS 指纹、按 Origin 共享 `localStorage` 并实时跨标签派发 `StorageEvent`、严格按标签隔离 `sessionStorage`、按 Origin 共享原生 `IndexedDB`，以及统一多 Origin 状态导出/导入。
  - 支持同源跨标签 `BroadcastChannel` 与原生 `window.open()` / `window.opener` / `WindowProxy`（`closed`、`close()`、`focus()`、`blur()`、带 `event.source` 身份校验 / `targetOrigin` / `ArrayBuffer` 转移的双向 `postMessage()`、`noopener`/`noreferrer` 隔离与命名目标复用）。
- **Chrome 160 全栈一致性**：基于 BoringSSL（`boring2`）的 TLS/JA4 ClientHello、HTTP/1.1 + HTTP/2（HTTP/3 已接入但默认关闭，因上游 `quinn-proto` 会随机打乱传输参数顺序）、确定性 Chromium GREASE Client Hints（`Sec-CH-UA*`）实现 **HTTP ↔ Window ↔ Worker 三层字节级一致**，内置 `chrome_160_{macos,windows,linux}`、`firefox_135_{macos,windows,linux}`、`pixel_9_pro_chrome_160` 与 `iphone_15_pro_safari_18` 预设（并支持 YAML/JSON 自定义加载）。
- **持久化指纹环境与贝叶斯指纹生成器**：`ProfileConfig` 与 `FsProfileStore` 跨会话持久化 Cookies、`localStorage` 与原生 Rust `OpState` `IndexedDB`；`FingerprintGenerator` 基于贝叶斯网络生成跨层自洽的操作系统、浏览器、GPU/WebGL、屏幕几何、地区语言及确定性 Canvas/Audio 种子。
- **多实例隔离、系统/默认代理与 GeoIP 自动对齐**：`chromia::host::InstanceManager` 与 `EngineHandle` 为每标签 `!Send` V8 隔离区提供 `Send + Sync` 桥接（库层默认严格隔离、不隐式继承外部代理），支持按实例独立的 SOCKS5/HTTP 代理（自动脱敏凭据）、环境变量 `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`/`NO_PROXY` 与操作系统代理自动识别（macOS `scutil --proxy` `ExceptionsList`、Windows `ProxyOverride`），以及启动前 GeoIP 时区/语言自动校准。
- **`chromia-server` 控制平面与可选 Debug Web Inspector**：基于 `axum` 的版本化 `/api/v1` REST API（含完整 `/tabs` 生命周期、按标签操控、`await_promise`/`awaitPromise`、`network_idle_max_inflight` 与按实例 `"direct": true` 直连绕过）及 `/ws`、`/ws/instances/{id}` JSON-RPC WebSocket 协议（`tab.*` 与 `page.*`），支持可选 Bearer Token 鉴权（`CHROMIA_API_TOKEN`）、服务端 `--default-proxy`（`CHROMIA_DEFAULT_PROXY`）与 `--no-system-proxy`（`CHROMIA_NO_SYSTEM_PROXY=1`）、`GET /health` 返回脱敏 `default_proxy`，并提供按需编译的 `--features debug` 零 CDN 嵌入式调试台（`/ui`），内建顶部多标签栏、带 `Await Promise` 开关的 JS REPL、控制台日志、JS 异常、请求瀑布、存储、布局盒模型与净化 DOM 预览。
- **CDP 兼容接口与 MCP 服务**：内置 Puppeteer/Playwright 兼容 CDP WebSocket 服务（`chromia::protocol::CdpServer`，支持 `Runtime.evaluate` 的 `awaitPromise` 与 `timeout`）以及面向 AI Agent 的 Model Context Protocol 服务（`chromia-mcp`）。

## 工作区架构

Chromia 由 **4 个 Crate** 构成（3 个位于主 Cargo Workspace，1 个独立 PyO3 Workspace）：

| Crate / 路径 | 二进制 / 包名 | 职责 |
|---|---|---|
| [`crates/chromia`](crates/chromia) | `chromia`（lib） | 核心无头浏览器引擎：HTML5 解析器（`html5ever`）、Arena DOM / Shadow DOM / 原生 iframe 域、CSS Syntax L3 / Selectors L4 / Cascade、`BudgetedLayoutTree`（`taffy`）布局、Canvas 2D（`skia-safe` 0.99）、V8 158.1.0（默认启动快照）+ 零 JS 100% 原生 WebIDL（509 个全功能接口 + 401 个表面构造器）与零痕迹 Rust `OpState` 诊断、支持单飞合并与代际淘汰的 BoringSSL 隐身 HTTP/2 与并行异步动态脚本加载、多标签 `SharedBrowserContext`（`localStorage`/`StorageEvent`、`IndexedDB`、`BroadcastChannel`、`window.open`/`WindowProxy`）、`FsProfileStore`、贝叶斯 `FingerprintGenerator`、`EngineHandle`/`InstanceManager`/`TabHandle`（超时状态保留与 `evaluate_with_options`）、`PagePool` 与 `CdpServer`。 |
| [`crates/chromia_server`](crates/chromia_server) | `chromia-server` | 基于 `axum` 的 HTTP REST（`/api/v1/*`，含 `/instances/{id}/tabs*`）与 WebSocket（`/ws`、`/ws/instances/{id}`，含 `tab.*`）多实例多标签控制平面，以及可选 `--features debug` 嵌入式调试台（`/ui`，含顶部多标签栏）。详见 [`crates/chromia_server/README.md`](crates/chromia_server/README.md)。 |
| [`crates/chromia_mcp`](crates/chromia_mcp) | `chromia-mcp` | 面向 AI Agent 的 Model Context Protocol 服务，基于持久化 `EngineHandle` 暴露 7 个有状态工具（`fetch_page`、`evaluate`、`check_protection`、`click`、`type`、`scroll`、`wait_for`）。 |
| [`crates/chromia_py`](crates/chromia_py) + [`python/chromia`](python/chromia) | `chromia`（Python） | 独立 PyO3 工作区（`abi3-py38`，通过 `maturin develop` 构建），暴露同步 `Browser`/`Tab`/`TabInfo`/`Page`/`Profile`/`Verdict`、Python 3.8+ `AsyncBrowser`/`AsyncTab`/`AsyncPage`、PEP 561 `_native.pyi` 类型存根、细粒度异常体系、Wave A 网络捕获/拦截/Mock/`request()`、C1 `SubresourceCache` 与 Scrapy 中间件示例，全程释放 GIL（`py.detach`）。 |

## 快速开始

### 1. Rust 库（`chromia`）

由于 V8 Isolate 绑定单线程（`!Send`），请在单线程 Tokio 运行时 + `LocalSet` 中使用 `Page`（若需跨线程 `Send + Sync` 句柄，请使用 `chromia::host::EngineHandle` 或 `InstanceManager`）：

```rust
use chromia::{ChallengeVerdict, Page};

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        let profile = chromia::stealth::presets::chrome_160_macos();
        let mut page = Page::navigate("https://example.com", profile, 5)
            .await
            .expect("navigation failed");

        println!("title   : {}", page.title());
        println!("ua      : {}", page.evaluate("navigator.userAgent").unwrap());
        println!("verdict : {}", page.challenge_verdict().as_str());

        if page.challenge_verdict() == ChallengeVerdict::Pass {
            println!("rendered {} bytes", page.content().len());
        }
    });
}
```

运行内置示例：

```bash
cargo run --release -p chromia --example getting_started -- https://example.com
```

从 YAML/JSON 加载自定义指纹配置并持久化到本地环境存储：

```rust
use chromia::stealth::StealthProfile;
use chromia::{FsProfileStore, ProfileConfig, ProfileStorageBackend};

let profile = StealthProfile::load_from_file("crates/chromia/profiles/chrome_160_macos.yaml")?;
profile.validate().map_err(|errs| errs.join("; "))?;

let store = FsProfileStore::open("./.chromia_data")?;
let cfg = ProfileConfig::from_stealth_profile("macOS Chrome 160", profile);
store.create(&cfg)?;
```

### 2. 多实例控制平面与 Debug Web Inspector（`chromia-server`）

```bash
# 生产构建（默认不含调试接口与前端资源，/health 返回 debug_enabled: false）
cargo run --release -p chromia_server --bin chromia-server -- \
  --bind 127.0.0.1:8787 \
  --data-dir ./.chromia_data \
  --default-proxy http://127.0.0.1:7890   # 可选（或 --no-system-proxy / CHROMIA_NO_SYSTEM_PROXY=1）

# 开发调试构建（启用含多标签栏与 Await Promise REPL 的嵌入式调试台 http://127.0.0.1:8787/ui）
cargo run --release -p chromia_server --features debug --bin chromia-server -- \
  --bind 127.0.0.1:8787 \
  --data-dir ./.chromia_data
```

**多标签控制平面 API（`chromia-server`）：**

- **实例创建、代理与元数据**：`POST /api/v1/instances` 支持可选 `max_tabs`（默认 `32`，上限 `64`）、`"direct": true`、`network_rules`、`block_resource_types` 与 `disable_subresource_cache`；`GET /health` 返回脱敏 `default_proxy`；实例信息返回 `active_tab_id`、`tab_count` 与实时 `bandwidth`。新建实例自动创建 `tab-1`，所有既有 `/api/v1/instances/{id}/{navigate,evaluate,query,diagnostics,preview}` 接口保持 100% 向后兼容。
- **REST `/tabs`、高阶交互、Wave A 网络、C1 缓存与异步求值接口**：
  - `GET /api/v1/instances/{id}/tabs` 与 `POST /api/v1/instances/{id}/tabs`（支持 `url`、`name`、`activate`、`timeout_ms` 与含 `network_idle_max_inflight` 的 SPA 等待选项；超限返回 `429 too_many_tabs`）
  - `GET /api/v1/instances/{id}/tabs/{tab_id}` 与 `DELETE /api/v1/instances/{id}/tabs/{tab_id}`
  - `POST /api/v1/instances/{id}/{click,type,scroll,wait_for}` 与 `POST /api/v1/instances/{id}/tabs/{tab_id}/{activate,navigate,evaluate,query,click,type,scroll,wait_for}`（`evaluate` 支持 `await_promise` / `awaitPromise` 与 `timeout_ms` `1..=120_000`、默认 `30_000`；`click_count` `1..=3`，`type` 上限 `65_536` 字节；细粒度错误码 `404 element_not_found`、`504 navigation_timeout`、`504 evaluate_timeout`、`504 wait_timeout`；导航超时保留既有或部分渲染的标签页状态）
  - `GET`/`PUT /api/v1/instances/{id}/network/rules`、`GET /api/v1/instances/{id}/network/captured`、`POST /api/v1/instances/{id}/wait_for_response`、`POST /api/v1/instances/{id}/request`、`GET /api/v1/instances/{id}/network/stats` 与 `DELETE /api/v1/instances/{id}/network/cache`
  - `GET /api/v1/instances/{id}/tabs/{tab_id}/{diagnostics,preview}`（`--features debug`）
- **WebSocket JSON-RPC（`/ws` 与 `/ws/instances/{id}`）**：`page.navigate`、`page.evaluate`（支持 `await_promise`/`awaitPromise` 与 `timeout_ms`）、`page.query`、`page.{click,type,scroll,wait_for}`、`tab.list`、`tab.create`、`tab.info`、`tab.activate`、`tab.close`、`tab.navigate`、`tab.evaluate`、`tab.query`、`tab.{click,type,scroll,wait_for}`、`network.{set_rules,get_rules,captured,wait_for_response,stats,clear_cache}`、`http.request`，以及 `--features debug` 下的 `tab.diagnostics`（`debug.diagnostics` 亦支持可选 `tab_id`）。
- **Debug Web Inspector `/ui` 多标签栏（`--features debug`）**：顶部多标签条（`+ New Tab`、切换、关闭、`popup ← opener_tab_id` 标识），导航、JS REPL（含 `Await Promise` 开关）、控制台与异常、网络瀑布、DOM 预览与线框均按当前标签隔离呈现，存储面板统一展示共享 `BrowserContext` 状态。

完整 REST、WebSocket 与 Debug Inspector 接口文档请参阅 [`crates/chromia_server/README.md`](crates/chromia_server/README.md)。

### 3. Python 绑定（`chromia` —— 同步、Asyncio 与 Scrapy，源码构建）

与 Rust 引擎能力全面对齐（`Browser`、`Tab`、`TabInfo`、`Page`、`AsyncBrowser`、`AsyncTab`、`AsyncPage`、PEP 561 `_native.pyi` 类型存根、细粒度异常体系、多标签 `BrowserContext`、原生 Σ-Λ 交互、Wave A 响应捕获/拦截/Mock/`request()` 与 C1 `SubresourceCache`，支持 Python 3.8+ `abi3-py38`）：

```bash
# 在当前虚拟环境中通过 maturin 编译安装
maturin develop --release -m crates/chromia_py/Cargo.toml
```

```python
import asyncio
from chromia import AsyncBrowser, Profile, Verdict

async def main():
    async with AsyncBrowser(
        profile=Profile.chrome_160_windows(),
        block_resource_types=["image", "media", "font"],
    ) as browser:
        page = await browser.navigate("https://example.com", timeout_ms=30_000)
        if page.verdict == Verdict.PASS:
            print(page.title, await page.evaluate("navigator.userAgent"))
        api = await browser.request("https://crates.io/api/v1/crates/tokio")
        print(api["status"], await browser.bandwidth_stats())

asyncio.run(main())
```

详见 [`python/README.md`](python/README.md)、[`python/examples/async_crawler.py`](python/examples/async_crawler.py) 与 [`python/examples/scrapy_middleware.py`](python/examples/scrapy_middleware.py)。

### 4. MCP 服务（AI Agent 接入，`chromia-mcp`）

基于持久化 `EngineHandle` 提供 7 个有状态 stdio JSON-RPC 工具（`fetch_page`、`evaluate` [支持可选 `url`、`await_promise`、`timeout_ms`]、`check_protection`、`click`、`type`、`scroll`、`wait_for`），支持 Agent 连续编排 `fetch_page` → `type` → `click` → `scroll` → `wait_for` → `evaluate` 且保持零 `stderr` 杂讯：

```bash
cargo build --release -p chromia_mcp --bin chromia-mcp
```

```json
{
  "mcpServers": {
    "chromia": {
      "command": "/path/to/target/release/chromia-mcp"
    }
  }
}
```

### 5. CDP 兼容服务（Puppeteer / Playwright 直连）

```rust
use chromia::protocol::CdpServer;

let server = CdpServer::start_navigable(9222)?;
// 使用 Puppeteer 或 Playwright 连接 ws://127.0.0.1:9222
```

## 真实站点验证与基准说明

### 真实站点实测（零 JS `--release --features debug` 验证 —— 8/8 全部通过）

以下 8 个真实目标站点均已在零 JS 发布版二进制（`crates/chromia/src/` 下 `0` 个 `.js` 文件）搭配 `chrome_160_windows` 配置下实测通过（`x.com/home`、`crates.io/crates/tokio` 与 `x.com/rustlang` 已在 Waves 1–3 完成后复测）：

| 目标站点 | 实测结果 |
|---|---|
| `x.com/home`（登录态） | **通过**（200，`wait_for_selector="article"` `7.49s` / 默认 `15.18s`，最高 `3,334` 节点与 `12` 条真实 `<article>` 推文）：`HomeTimeline 200`、`0` 条 React `#327` 错误、`0` 条 `[INSTRUMENT]` 日志、`0` 个全局/Symbol 泄漏、`await_promise` `0.27–0.51s`、`0` 次 H2 连接池重置 |
| `crates.io/crates/tokio` | **通过**（200，`9.34s`，`947` 节点，`0` 报错）：完整 Ember SPA 水合（`<h1>tokio v1.55.1</h1>`）、Chart.js `<canvas>` `960×404`、`21/21` 请求 `200`；提交后超时仍保留标签页供 `/evaluate` 与 `/diagnostics` 检查 |
| `x.com/rustlang` | **通过**（200，`8.74s`，`875` 节点，`0` `script_errors`）：完整 SPA 引导与时间线推文水合（`5` 条 `<article>` 推文、`UserByScreenName` GraphQL `200`） |
| **CreepJS** | **通过**（200，7.4s，**22/22** 计时模块全部完成、`FP ID` 收敛）：Window 与 `SharedWorkerGlobalScope` 隔离域均一致报告 `America/New_York (300)`（1113 年 LMT `-27028667038000`，零宿主机时区偏移泄漏） |
| **Pixelscan** | **通过**（200，1,456 节点，0 报错）：首页与全部检测器完整水合，Chrome 160 浏览器 / TLS / 时区 / 硬件指纹一致 |
| **Sannysoft** | **通过**（**10/10** 全部通过 / 0 失败 / 0 警告）：Chrome 160、WebDriver 与 WebDriver Advanced、`window.chrome`、Permissions、5 项 `PluginArray`、NVIDIA RTX 3060 |
| **BrowserLeaks** | **通过**（200，814 节点）：`Chrome/160.0.0.0`、`userAgentData`、`crypto.subtle`、V8 158 原生 `Temporal`、`America/New_York` `GMT-0500`、真实 `iframe.contentWindow` |
| **`tls.peet.ws/api/all`** | **通过**（200，2.6s，0 报错）：HTTP/2（`h2`）、TLS 1.3（`772`）、Chrome 160 JA4（`t13d1516h2_8daaf6152771_d8a2da3f94cd`）、Akamai H2 与 `Sec-CH-UA*` 完整对齐 |

### 上游历史语料库与内存基准

本仓库同时保留了上游项目的历史 126 站点反爬语料库与内存占用对比文档（单进程 Rust 对比多进程无头 Chrome，单页峰值 RSS 轻约 13×–21×，零定制绕过代码下多配置路由通过率 118/126；Kasada 仍为开源通用难点）。详细历史测试口径与说明请参阅 [`docs/BENCHMARK.md`](docs/BENCHMARK.md) 与 [`docs/MEMORY.md`](docs/MEMORY.md)。

## 构建与测试

双特性验证（默认配置 + `--features debug`，Rust 2024 Edition，默认启用 V8 158 启动快照）全量离线测试矩阵已全部通过（`1,341+` 项通过，`0` 条 clippy/rustdoc 警告，`crates/chromia/src/` 下 `0` 个 `.js` 文件）：

```bash
# V8 Isolate 绑定线程，运行 Cargo 测试时请始终附带 --test-threads=1
cargo test --workspace -- --test-threads=1
cargo test -p chromia -p chromia_server --features debug -- --test-threads=1
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p chromia -p chromia_server --all-targets --features debug -- -D warnings
cargo fmt --all -- --check
```

## 文档导航

| 文档 | 说明 |
|---|---|
| [`docs/getting-started-rust.md`](docs/getting-started-rust.md) | Rust 快速上手、页面导航、裁决结果与 `PagePool` |
| [`docs/getting-started-python.md`](docs/getting-started-python.md) | Python 绑定（`Browser`/`Page`/`Profile`/`Verdict`） |
| [`crates/chromia_server/README.md`](crates/chromia_server/README.md) | REST API、WebSocket JSON-RPC 与 `--features debug` 调试台 |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | 引擎内部架构与模块说明 |
| [`docs/STEALTH.md`](docs/STEALTH.md) | `StealthProfile` 字段定义、YAML/JSON 加载与一致性校验 |
| [`docs/CONFIGURATION.md`](docs/CONFIGURATION.md) | 环境变量、超时、CSP 与运行参数调优 |
| [`docs/guides/PROFILES.md`](docs/guides/PROFILES.md) | 内置浏览器预设与自定义身份配置 |
| [`docs/guides/CHALLENGES.md`](docs/guides/CHALLENGES.md) | `ChallengeVerdict` 语义与 `ChallengeSolver` 扩展接口 |
| [`docs/guides/CDP.md`](docs/guides/CDP.md) | Puppeteer / Playwright 兼容 CDP 服务指南 |
| [`docs/BENCHMARK.md`](docs/BENCHMARK.md) 与 [`docs/MEMORY.md`](docs/MEMORY.md) | 上游历史语料库通过率与内存占用基准 |

## 项目来源、致谢与引用

Chromia 基于并深度扩展了 Yury Fedoseev 创建的开源 Rust 浏览器引擎 [`yfedoseev/browser_oxide`](https://github.com/yfedoseev/browser_oxide)（采用 **MIT OR Apache-2.0** 双许可），在其基础上演进为零 JS 的 100% 原生 Rust/V8 WebIDL 引擎（509 个全功能原生接口 + 401 个表驱动表面构造器，100% Chrome 148 差分覆盖）、原生 V8 iframe 隔离域、支持单飞合并的并行异步 HTTP/2 动态脚本加载、完整多标签 `BrowserContext`（共享 `localStorage`/`StorageEvent`、`IndexedDB`、`BroadcastChannel`、`window.open`/`WindowProxy`）、Chrome 160 全栈一致性对齐、`FsProfileStore` 持久化环境、贝叶斯指纹生成器、多实例代理与 GeoIP 自动对齐，以及 `chromia-server` REST/WebSocket 控制平面与嵌入式 Debug Web Inspector。

如果在科研或项目中使用了 Chromia，请同时引用以下两个项目：

```bibtex
@software{chromia,
  title  = {Chromia: A Rust-Native Stealth Headless Browser Engine with Native V8 WebIDL, Persistent Fingerprint Profiles, and Control Plane},
  author = {Ivory},
  year   = {2026},
  url    = {https://github.com/tiwe0/Chromia}
}

@software{browser_oxide,
  title  = {browser_oxide: A From-Scratch Stealth Headless Browser Engine in Rust},
  author = {Yury Fedoseev},
  year   = {2026},
  url    = {https://github.com/yfedoseev/browser_oxide}
}
```

## 开源许可

本项目采用以下任一许可协议（可任选其一）：

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）

请自觉遵守目标网站的服务条款、`robots.txt` 规范及请求频率限制。
