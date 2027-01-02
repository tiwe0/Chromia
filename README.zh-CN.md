<p align="center">
  <img src="assets/logo.png" alt="Chromia" width="128" />
</p>

<h1 align="center">Chromia</h1>

<p align="center">
  <strong>基于 Rust 从零构建的隐匿无头浏览器引擎 — 具备完整的 HTML5、CSS、DOM、布局、V8 与 BoringSSL TLS/JA4 栈，无需 Chromium 二进制文件，也不强制依赖 CDP 驱动。</strong>
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0--or--later-blue.svg" alt="License: AGPL-3.0-or-later" /></a>
  <a href="COMMERCIAL_LICENSE.md"><img src="https://img.shields.io/badge/Commercial-OEM%20License-green.svg" alt="Commercial / OEM License" /></a>
</p>

<p align="center">
  Rust 2024 · MSRV 1.91 · V8 158（<code>deno_core</code> 0.415）· BoringSSL（<code>boring2</code> 4.15）· AGPL-3.0-or-later / 商业 OEM 双重许可
</p>

---

Chromia 直接在 Rust 中实现了完整的无头浏览器管线，面向 AI Agent、网页归档、无障碍渲染、安全研究与自动化工作流。与封装或魔改 Chromium / Firefox 不同，Chromia 自研 HTML5/CSS/布局引擎，通过 `deno_core` 集成 V8 并以**零 JS 文件的原生 WebIDL** 暴露完整浏览器环境（`crates/chromia/src` 下 `0` 个 `.js` 文件），同时为每个隔离实例提供线级一致的 BoringSSL TLS 与 HTTP/2 指纹。

> **完整文档**：浏览中英双语文档索引 [**`docs/zh-CN/README.md`**](docs/zh-CN/README.md)（Rust / Python / Node.js 快速上手、实战指南、架构文档与 OpenAPI 3.1 / WS 协议规范）。

## 系统架构

```mermaid
flowchart TB
    subgraph Clients["控制平面与多语言 SDK"]
        RS["Rust 核心库 (chromia)"]
        SRV["控制平面管理器 (chromia-manager: REST + WS + /ui)"]
        MCP["MCP 服务 (chromia-mcp: stdio JSON-RPC 2.0)"]
        PY["Python SDK (chromia: PyO3 同步 + AsyncBrowser)"]
        NODE["Node.js SDK (chromia-browser: napi-rs)"]
        CDP["CDP 服务 (CdpServer: 兼容 Puppeteer / Playwright)"]
    end

    subgraph Host["多实例与多标签页托管层"]
        MGR["InstanceManager + FsProfileStore (持久化环境档案)"]
        CTX["SharedBrowserContext (localStorage, IndexedDB, BroadcastChannel, window.open)"]
        TAB["每标签页独立 OS 线程 (64 MiB 栈, 单线程 Tokio + LocalSet)"]
    end

    subgraph Engine["核心浏览器引擎 (crates/chromia)"]
        DOM["html5ever DOM Arena + 自研 CSS 引擎 + BudgetedLayoutTree (taffy)"]
        JS["V8 158 / deno_core 0.415 (启动快照, 零 JS 原生 WebIDL, InternalPageState)"]
        GFX["Canvas 2D / WebGL / WebAudio (skia-safe, rustybuzz, swash, 可选 OSMesa)"]
        STL["隐匿引擎 (贝叶斯 FingerprintGenerator, Chrome 160 预设, 原生 Sigma-Lambda 拟人输入)"]
    end

    subgraph Net["隐匿网络协议栈"]
        POL["NetworkInterceptor (捕获环形缓冲, 策略拦截/Mock, BandwidthMeter)"]
        CACHE["SubresourceCache (单实例 64 MiB LRU) + APIRequestContext (免 V8 直连请求)"]
        TRANS["BoringSSL TLS/JA4 + Single-Flight HTTP/2 建连合并 + HTTP/1.1 + 可选 HTTP/3 (quinn/h3)"]
        PROXY["代理层 (HTTP/HTTPS CONNECT, SOCKS5/SOCKS5h, GeoIP 地域校准)"]
    end

    Clients --> Host
    Host --> Engine
    Engine --> Net
    POL --> CACHE --> TRANS --> PROXY
```

### Workspace 结构

| Crate | 路径 | 产物 | 职责说明 |
| --- | --- | --- | --- |
| `chromia` | `crates/chromia` | 库（`rlib`） | 核心浏览器引擎：DOM、CSS、布局、V8 WebIDL、BoringSSL 网络栈、指纹与拟人隐匿、多标签页托管及 CDP 服务。 |
| `chromia_manager` | `crates/chromia_manager` | `chromia-manager` | 版本化 HTTP REST（`/api/v1`）+ WebSocket（`/ws`）多实例控制平面，以及按需编译的嵌入式调试检查器（`/ui`）。 |
| `chromia_mcp` | `crates/chromia_mcp` | `chromia-mcp` | 基于 stdio JSON-RPC 2.0 的 Model Context Protocol 服务，为 AI Agent 提供 16 个网页导航、结构化提取、定位器与交互工具。 |
| `chromia_py` | `crates/chromia_py` | `chromia._native`（`cdylib`） | 独立的 PyO3 Workspace（`abi3-py38`，默认排除在根 Workspace 之外），提供 `Browser`、`AsyncBrowser`、`Tab`、`Page`、`Frame`、`Locator`、`ElementHandle`、`Profile`、`Verdict`、原生 V8 `eval_json` / `evaluate_json`、批量 `extract` 及作用域 `capture()` / `capture_ws()`。 |
| `chromia_node` | `crates/chromia_node` | `chromia-browser`（`.node`） | 独立的 `napi-rs` Node.js / TypeScript 原生扩展（`node/`，默认排除在根 Workspace 之外），提供异步 `Browser`、`Tab`、`Page`、`Frame`、`Locator`、`ElementHandle`、原生 V8 `evalJson` / `evaluateJson`、批量 `extract`、`withCapture`、`withWsCapture`、文件上传与下载捕获。 |

### 可选 Cargo 特性

| Feature | 所属 Crate | 默认状态 | 说明 |
| --- | --- | --- | --- |
| `pointer-compression` | `chromia`、`chromia_manager`、`chromia_mcp` | 开启 | V8 堆占用减少约三分之一，但同一进程的所有堆共享 4 GB（macOS、Linux x64）。 |
| `debug` | `chromia`、`chromia_manager` | 关闭 | 启用 `Page::diagnostics`、有界控制台/请求/错误诊断采集、`/diagnostics` 与 `/preview` 接口，以及 `/ui` 嵌入式 Web Inspector。 |
| `webgl-render` | `chromia` | 关闭 | 链接 `glow` 与系统 `OSMesa` 软件 OpenGL 后端，启用完整 WebGL 像素渲染。 |
| `blocker` | `chromia` | 关闭 | 通过 Brave 的 `adblock` crate（MPL-2.0）启用可选引擎内广告与追踪器拦截。 |

## 核心工程能力

### 渲染管线、V8 运行时与零 JS 原生 WebIDL
- **V8 158 与启动快照**：基于 `deno_core` 0.415（`v8` 158.1），默认开启启动快照（进程内 `OnceLock` + 跨进程原子磁盘缓存，按构建与 V8 版本自动失效；可通过 `CHROMIA_NO_SNAPSHOT=1` 或 `CHROMIA_NO_SNAPSHOT_CACHE=1` 关闭）。
- **零 JS 原生 WebIDL**：全部浏览器 Web API（`DOM`、`CSSOM`、`Events`、`Fetch`、`Streams`、`WebCrypto`、`Canvas 2D`、`WebGL`、`WebGPU`、`AudioContext`、`IndexedDB`、`Storage`、`CacheStorage`、`Workers`、`Observers`、`Range/Selection`、`Intl`）均直接在 Rust/V8 层注册，**`crates/chromia/src` 下不存在任何 `.js` 文件**。
- **零全局污染内部状态**：页面诊断日志、待执行导航、脚本异常历史、`document.cookie` 写入记录与 CSP 违规事件均存储于 `OpState` 中的纯 Rust `InternalPageState`（`globalThis`/`window` 上无任何非标准属性残留）。
- **受预算保护的布局树**：自研 CSS 词法/选择器/值/级联模块配合基于 `taffy` 0.12 的 `BudgetedLayoutTree`——为每个节点提供 64 项关联测量缓存以消除深层嵌套 Flex 的指数级回溯，并强制执行 `120,000` 次缓存未命中步数、`120 ms` 时长与 `96` 层递归深度硬上限。
- **可见文本提取、诚实判定与 SPA 就绪等待**：原生 DOM 可见文本提取（`dom_text`）自动跳过 `<script>`、`<style>`、`<noscript>`、`<template>` 与隐藏节点；`Page::challenge_verdict()` 结合实时 DOM 信号输出准确的 `Pass`、`ThinShell`、`RenderIncomplete`、`EdgeBlock`、`SensorFail` 或 `ChallengeIncomplete`；`Page::evaluate_with_options()` 使用 `v8::Private` 私有槽位和 `V8DeadlineWatcher` 安全等待异步 `Promise`；`Page::wait_for_spa()` 支持 `wait_for_selector`、`wait_for_function` 与 `wait_for_network_idle_ms`（支持 `network_idle_max_inflight`，且自动豁免 SSE 与 ≥ 5 s 的长轮询请求）。
- **原生 V8 `evaluate_json`、无状态 `Locator` / `ElementHandle` 与零求值批量 `extract`**：`Page::evaluate_json_with_options()` / `evaluate_json_in_frame()` 直接在 V8 C++ 层调用 `v8::json::stringify` 完成结构化序列化（零 JS IIFE 字符串包装、免疫页面篡改 `window.JSON.stringify`，支持 `await_promise` 与 `iframe` 作用域）；无状态 Playwright 风格 `Locator`（`LocatorQuery`：支持链式 CSS 步骤、负下标 `nth` / `.first` / `.last`、`has_text`、`visible_only`、`strict` 严格模式、`count`/`inspect`/`text`/`get_attribute`/`bounding_box`/`is_visible`/`scroll_into_view`、原生 Σ-Λ 交互及同源/跨域 `iframe` 定位）配合短生命周期防 ABA 且防导航陈旧的 `ElementHandle`（`v8::Private` 私有身份标记、`is_valid`、`stale_element`）；`Page::extract()` 在零 JS `eval` 下单次完成批量结构化 DOM 提取（`base_selector`、`offset`/`limit`、13 种 `ExtractFieldKind`、上下文嵌套 `nested`/`list`、`all: true`、`8`/`128`/`10,000` 深度/字段/条目硬上限及 `iframe` 支持）。

### 隐匿网络协议栈、拦截与混合 HTTP
- **BoringSSL TLS/JA4 与 HTTP/2 线级仿真**：基于 `boring2` 4.15（开启 `pq-experimental` X25519+MLKEM768 与证书压缩）和 `http2` 0.5，精确还原 Chrome 147–160、Firefox 135 与 Safari iOS 18 的 TLS ClientHello、HTTP/2 `SETTINGS`、连接窗口增量、伪头部顺序与请求头排列。内置 QUIC/HTTP/3（`quinn` + `h3`）实现，并在内置预设中默认关闭（`allow_http3: false`）。
- **Single-Flight HTTP/2 建连合并与并行 SPA 资源加载**：`ConnectionPool` 对同一 `(host, port)` 的并发冷建连合并为单次握手，并结合单调递增连接代际（`evict_if_generation`）实现安全的单次过期连接重试（`h2_retry`）。动态插入的 `<script>` 与 `<link rel="stylesheet">` 复用共享连接池并发加载，最高支持 `32` 路并发、单页上限 `512` 个资源。
- **纯 Rust 网络拦截、WebSocket 帧捕获、Mock 与流量计量**：`NetworkInterceptor` 在有界 FIFO 环形缓冲中捕获 HTTP 交换（`128` 条 / `32 MiB`）与 WebSocket 帧（`256` 条 / `16 MiB`，零 JS 猴子补丁）并提供无竞态 `wait_for_response` / `wait_for_ws_frame`；`NetworkPolicy` 支持拦截 HTTP/WS URL 或 `ResourceType` 与合成 Mock 响应（单条最大 `4 MiB`）；`BandwidthMeter` 基于原子计数器无锁计量。
- **原生文件上传、下载流捕获与统一 `iframe` 定位**：`set_input_files` 原生注入 `FileList`（SDK 支持本地路径/字节，REST/WS 强制仅限 base64 并拒绝路径访问 `filesystem_path_forbidden`）；`DownloadInterceptor` 捕获 `<a download>` / 附件下载流（`32` 条 / `32 MiB`）并支持 `wait_for_download`；`frames()` / `frame(...)` 统一操控同源、`srcdoc`、嵌套及跨域 `<iframe>`。
- **免 V8 的 `APIRequestContext` 与跨标签页静态资源缓存**：`HttpClient::send_api_request` 直接复用实例的 BoringSSL TLS/H2 指纹、代理、`CookieJar`、策略和流量计发起 HTTP(S) 请求，无需唤醒 V8。`SubresourceCache` 在同一实例的多个标签页间共享 `immutable` 与 `max-age` 静态资源（`64 MiB` / `4,096` 条 LRU），同时确保不同实例完全隔离。
- **代理与 GeoIP 地域校准**：支持 `http://`、`https://`、`socks5://`、`socks5h://` 代理（SOCKS5 始终远端解析 DNS，API 与错误消息自动脱敏代理凭据），支持环境变量（`HTTP(S)_PROXY` / `ALL_PROXY` / `NO_PROXY`）与系统代理自动发现（macOS `scutil`、Windows 注册表；可通过 `CHROMIA_NO_SYSTEM_PROXY=1` 禁用），以及启动期 GeoIP 时区/语言自动对齐（`geo_probe`）。

### 指纹生成与拟人交互
- **贝叶斯指纹生成器与内置预设**：`FingerprintGenerator::default_bayesian()` 按统计相关性联合采样操作系统、浏览器、GPU、分辨率、语言与硬件参数，并校验 TLS、HTTP/2、`Sec-CH-UA` GREASE、`navigator`、WebGL 与确定性 Canvas/Audio 种子之间的跨层一致性。内置预设涵盖 Chrome 160（`chrome_160_{macos,windows,linux,ru,cn,de,jp}`、`pixel_9_pro_chrome_160` 及 Apple Silicon 采样器 `chrome_160_macos_sampled`）、Firefox 135（`firefox_135_{macos,windows,linux}`）、iOS Safari 18（`iphone_15_pro_safari_18`）以及兼容旧版的 Chrome 148 别名。
- **原生 Rust Σ-Λ 拟人输入与可信事件**：`Page::{click, type_text, scroll, wait_for, hover, press, select_option}` 直接在 Rust 层派发 `isTrusted === true` 的指针、鼠标、键盘（含组合快捷键与修饰键）、输入、下拉选择与滚轮事件，结合 Plamondon Sigma-Lognormal 鼠标轨迹动力学与 CMU+Buffalo 双字母击键时序（完整兼容 React 受控输入与真实 DOM/CSS `:hover` 状态）。

### 多实例、多标签页与持久化
- **严格单实例隔离**：`InstanceManager` 为每个标签页分配独立 OS 线程（`64 MiB` 栈），运行单线程 Tokio + `LocalSet`，并隔离各实例的 `HttpClient`、代理与 `StealthProfile`。
- **多标签页共享上下文**：`SharedBrowserContext`（默认上限 `32` 个标签页，硬上限 `64`）在严格的锁序契约（`L1 → L2 → L3 → L4`）下同步跨标签页 `localStorage` + `StorageEvent`、共享 `IndexedDB`、`BroadcastChannel` 以及 `window.open()` / `window.opener` / `postMessage()`。
- **持久化环境档案**：`FsProfileStore` 实现“1 个环境档案 = 1 套固定指纹 + 持久化 Cookies / localStorage / IndexedDB”的指纹浏览器模型，采用原子文件写入。
- **CDP 协议兼容**：`chromia::protocol::CdpServer` 同时提供 Chrome DevTools Protocol WebSocket 服务端，便于对接既有 Puppeteer / Playwright 脚本。

## 快速开始

### 1. Rust 核心库（`chromia`）

由于 V8 Isolate 绑定线程，`Page` 为 `!Send`。请在单线程 Tokio 运行时配合 `LocalSet` 中使用；多线程异步服务可直接使用 `Send + Sync` 的 `chromia::host::{EngineHandle, InstanceManager}`。

```rust
use std::time::Duration;
use chromia::{ChallengeVerdict, ClickOptions, Page, stealth::presets};

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        let profile = presets::chrome_160_macos();
        let mut page = Page::navigate("https://example.com", profile, 5)
            .await
            .expect("navigation failed");

        println!("title   : {}", page.title());
        println!("h1      : {:?}", page.text_of("h1"));
        println!("verdict : {}", page.challenge_verdict().as_str());

        let ua = page
            .evaluate_with_options(
                "Promise.resolve(navigator.userAgent)",
                true,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        println!("ua      : {ua}");

        if page.challenge_verdict() == ChallengeVerdict::Pass && page.has_element("a") {
            let _ = page.click(&ClickOptions::new("a")).await;
        }
    });
}
```

运行内置示例：

```bash
cargo run --release -p chromia --example getting_started -- https://example.com
```

### 2. 控制平面服务（`chromia-manager`）

```bash
# 生产模式启动（默认监听 127.0.0.1:8787）
cargo run --release -p chromia_manager -- --bind 127.0.0.1:8787 --data-dir ./.chromia_data

# 可选：启用嵌入式 Debug Web Inspector（访问 http://127.0.0.1:8787/ui）
cargo run --release -p chromia_manager --features debug -- --bind 127.0.0.1:8787
```

```bash
# 创建带 Chrome 160 预设与静态资源拦截的隔离实例
curl -s -X POST http://127.0.0.1:8787/api/v1/instances \
  -H 'Content-Type: application/json' \
  -d '{"instance_id":"demo","preset":"chrome_160_macos","block_resource_types":["image","font"]}'

# 导航并等待指定选择器渲染完成
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/demo/navigate \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://example.com","wait_for_selector":"h1","timeout_ms":30000}'

# 执行 JavaScript（支持等待 Promise）
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/demo/evaluate \
  -H 'Content-Type: application/json' \
  -d '{"script":"Promise.resolve(document.title)","await_promise":true}'

# 复用实例 TLS、代理与 CookieJar 发起免 V8 直连 HTTP 请求
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/demo/request \
  -H 'Content-Type: application/json' \
  -d '{"method":"GET","url":"https://example.com","header_mode":"fetch"}'
```

### 3. Python SDK（`chromia`）

可直接安装预编译 `cp38-abi3` Wheel（`pip install chromia`，支持 macOS arm64/x86_64、Windows x64、Linux x86_64/aarch64 glibc），或使用 `maturin` 本地构建 PyO3 扩展（`abi3-py38`，支持 Python 3.8+）：

```bash
maturin develop --release -m crates/chromia_py/Cargo.toml
```

```python
from chromia import Browser, Profile, Verdict

with Browser(
    profile=Profile.chrome_160_macos(),
    block_resource_types=["image", "media", "font"],
) as browser:
    page = browser.navigate("https://example.com", wait_for_selector="h1", timeout_ms=30_000)
    print(page.title, page.verdict, page.query_text("h1"))
    if page.verdict == Verdict.PASS:
        print(page.evaluate("Promise.resolve(navigator.userAgent)", await_promise=True))
    resp = browser.request("https://example.com", header_mode="fetch")
    print(resp["status"], browser.bandwidth_stats())
```

异步场景请使用 `AsyncBrowser`（`async with AsyncBrowser(...) as b:`）——所有阻塞式引擎调用均通过 `py.detach(...)` 释放 Python GIL。完整示例见 [`python/examples/async_crawler.py`](python/examples/async_crawler.py) 以及零外部依赖的 Scrapy 下载器中间件 [`python/examples/scrapy_middleware.py`](python/examples/scrapy_middleware.py)。

### 4. MCP 服务（`chromia-mcp`）

编译基于 stdio JSON-RPC 2.0 的 MCP 可执行文件（`protocolVersion: 2024-11-05`）：

```bash
cargo build --release -p chromia_mcp
```

在 MCP 客户端（Claude Desktop、Claude Code、Cursor 等）中配置：

```json
{
  "mcpServers": {
    "chromia": {
      "command": "chromia-mcp"
    }
  }
}
```

### Playwright → Chromia 对照速查表

| Playwright（Python） | Chromia（Python） |
| --- | --- |
| `page.goto(url, wait_until="networkidle")` | `browser.navigate(url, wait_for_network_idle_ms=500)` |
| `page.evaluate(...)` / `eval_on_selector(...)` | `page.eval_json("({ title: document.title })")` *（原生 V8 `v8::json::stringify`，免疫被篡改的 `JSON.stringify`，支持 `await_promise=True`）* |
| `page.locator(".card").nth(-1).locator("a")` | `page.locator(".card").last.locator("a")` *（可链式调用 `.nth()`、`.first`、`.filter(has_text=..., visible_only=True)`、`.strict()`）* |
| `loc.count()` / `loc.is_visible()` / `loc.bounding_box()` | `loc.count()` / `loc.is_visible()` / `loc.bounding_box()` / `loc.inspect()` / `loc.element_handle()` *（防 ABA/防导航陈旧的 `ElementHandle`）* |
| 多卡片 DOM 循环抓取 | `page.extract(base_selector=".card", fields={...})` *（单次零 `eval` 批量提取，支持嵌套列表与分页）* |
| `page.expect_response("**/api/*")` | `browser.wait_for_response(url_pattern="*/api/*")` 或 `with browser.capture("*/api/*") as cap:` |
| `context.request.get(url)` | `browser.request(url)` *（免 V8，共享 TLS/H2、代理与 `HttpOnly` Cookie）* |
| `click` / `fill` / `hover` / `press` / `select_option` | `loc.click` / `loc.type_text(..., clear=True)` / `loc.hover` / `loc.press` / `loc.select_option` *（或 `page.*`）* |
| `page.set_input_files("#up", files)` | `page.set_input_files("#up", files)` *（SDK 支持本地路径/字节，REST/WS 仅限 base64）* |
| `page.expect_download()` | `browser.wait_for_download(filename_pattern="*.csv")` / `browser.downloads()` |
| `page.frame_locator("iframe#pay")` | `page.frame(selector="iframe#pay")` *（统一支持同源、`srcdoc`、嵌套与跨域 iframe）* |
| `page.on("websocket", ...)` | `with browser.capture_ws("*/ws*") as ws:` / `browser.wait_for_ws_frame(...)` |
| `context.new_page()` | `browser.new_tab(url)` *（共享 `CookieJar`、`localStorage`、`IndexedDB` 与 `SubresourceCache`）* |

## API 参考

### `chromia-manager` 命令行参数与环境变量

| CLI 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `--bind <ADDR>` | `CHROMIA_BIND` | `127.0.0.1:8787` | HTTP / WebSocket 监听地址。 |
| `--data-dir <PATH>` | `CHROMIA_DATA_DIR` | `./.chromia_data` | `FsProfileStore` 持久化档案存储目录。 |
| `--max-instances <N>` | `CHROMIA_MAX_INSTANCES` | `16` | 允许并发运行的最大浏览器实例数。 |
| `--api-token <TOKEN>` | `CHROMIA_API_TOKEN` | *（未启用）* | 可选 Bearer 鉴权密钥（`Authorization: Bearer <token>`，WS 支持 `?token=`）。 |
| `--geo-probe-url <URLS>` | `CHROMIA_GEO_PROBE_URL` | *（引擎默认）* | 逗号分隔的 GeoIP 探测端点，供 `auto_calibrate_geo` 使用。 |
| `--nav-timeout-ms <MS>` | `CHROMIA_NAV_TIMEOUT_MS` | `30000` | 默认单次导航超时毫秒数（`1..=86400000`）。 |
| `--default-proxy <URL>` | `CHROMIA_DEFAULT_PROXY` / `CHROMIA_PROXY` | *（自动发现）* | 全局默认代理（未显式指定代理且未设置 `direct: true` 时生效）。 |
| `--no-system-proxy` | `CHROMIA_NO_SYSTEM_PROXY=1` | *（自动发现）* | 禁用 `HTTP(S)_PROXY` / `ALL_PROXY` 环境变量及操作系统代理自动发现。 |

### REST API 路由（`/api/v1`）

完整的机器可读协议规范见 [`docs/api/openapi.yaml`](docs/api/openapi.yaml)（OpenAPI 3.1.0 — **85 条路径 / 95 个操作**，拆分于 `docs/api/openapi-paths-tabs.yaml`、`docs/api/openapi-paths-locator.yaml` 与 `docs/api/openapi-schemas*.yaml`）及 [`docs/api/ws-schema.json`](docs/api/ws-schema.json)（JSON Schema Draft 2020-12 — **68 个方法**，拆分于 `docs/api/ws-schema-defs.json` 与 `docs/api/ws-schema-locator.json`）。启用 `--api-token` 后，全部 `/api/v1/*` 与 `/ws*` 路由均执行常量时间 Bearer 鉴权（`GET /health` 与静态 `/ui` 资源保持公开）。所有错误均返回统一的脱敏信封 `{"error":{"code":"...","message":"..."}}`（常见错误码：`unauthorized`、`not_found`、`already_exists`、`capacity_exceeded`、`too_many_tabs`、`profile_in_use`、`no_page`、`element_not_found`、`frame_not_found`、`strict_mode_violation`（`409`）、`stale_element`（`409`）、`filesystem_path_forbidden`、`navigation_timeout`、`evaluate_timeout`、`wait_timeout`、`invalid_proxy`）。

| 模块 | 方法与路径 | 用途 |
| --- | --- | --- |
| 健康检查 | `GET /health` | 返回服务版本、活跃/最大实例数、`debug_enabled` 与脱敏后的默认代理。 |
| 指纹生成 | `POST /api/v1/fingerprints/generate` | 按约束与可选种子采样通过跨层校验的贝叶斯 `StealthProfile`。 |
| 档案管理 | `POST\|GET /api/v1/profiles`、`GET\|PUT\|DELETE /api/v1/profiles/{id}` | 持久化环境档案增删改查（`FsProfileStore`）。 |
| 档案状态 | `GET\|PUT /api/v1/profiles/{id}/state` | 导出或覆写已存储的 Cookies、`localStorage` 与 `IndexedDB`。 |
| 实例管理 | `POST\|GET /api/v1/instances`、`GET\|DELETE /api/v1/instances/{id}` | 创建、枚举、查看与销毁隔离浏览器实例。 |
| 页面与 iframe | `GET .../frames`、`POST .../{navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files}` | 导航、枚举 iframe、执行 JS/拟人交互（均支持可选 `frame` 目标）及注入 base64 文件上传。 |
| 结构化求值、提取与定位器 | `POST .../{evaluate_json,extract,locator/{count,inspect,scroll_into_view,click,hover,type,press,select_option,wait_for,handle},handle/{valid,inspect,scroll_into_view,click,hover}}` *（含 `/tabs/{tab_id}/...`）* | 原生 V8 `v8::json::stringify` 求值、零 `eval` 批量结构化提取、无状态链式 `LocatorQuery` 查询与 Σ-Λ 交互，以及防 ABA `ElementHandle` 操作（`409 strict_mode_violation` / `stale_element`）。 |
| 多标签页 | `GET\|POST .../tabs`、`GET\|DELETE .../tabs/{tab_id}`、`GET .../tabs/{tab_id}/frames`、`POST .../tabs/{tab_id}/{activate,navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files}` | 在共享 `SharedBrowserContext` 中打开、切换、关闭并操作指定标签页及 iframe。 |
| 网络、WS 与下载 | `GET\|PUT .../network/rules`、`GET .../network/{captured,ws/captured,stats}`、`POST .../{wait_for_response,wait_for_ws_frame,request,wait_for_download}`、`GET\|DELETE .../downloads`、`DELETE .../network/cache` | 下发 HTTP/WS 捕获与策略规则、等待响应/WS 帧/下载、查询统计、发送免 V8 请求。 |
| 会话状态 | `GET .../state`、`POST .../state/save`、`POST .../state/import` | 导出当前会话状态、持久化到绑定档案或导入外部状态。 |
| 调试检查器（`--features debug`） | `GET /ui`、`GET .../instances/{id}/{diagnostics,preview}`、`GET .../tabs/{tab_id}/{diagnostics,preview}` | 嵌入式 Web Inspector、控制台/请求/布局诊断与净化后的 HTML 预览。 |

### WebSocket RPC（`/ws` 与 `/ws/instances/{id}`）

消息帧格式为 `{"id":"req-1","method":"...","params":{...}}` → `{"id":"req-1","ok":true,"result":{...}}`（失败时返回 `"ok":false,"error":{...}`）；形式化 Schema 见 [`docs/api/ws-schema.json`](docs/api/ws-schema.json)（**68 个方法**）。连接 `/ws/instances/{id}` 时会自动绑定 `instance_id`。

| 命名空间 | 方法列表 |
| --- | --- |
| 系统 | `ping` |
| 实例 | `instance.create`、`instance.list`、`instance.info`、`instance.destroy` |
| 活跃页面 | `page.{navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files,frames}` |
| 结构化求值、提取、定位器与句柄 | `evaluate_json`、`extract`、`locator_{count,inspect,scroll_into_view,click,hover,type,press,select_option,wait_for,resolve_handle}`、`handle_{is_valid,inspect,scroll_into_view,click,hover}` *（均支持可选 `tab_id`）* |
| 标签页 | `tab.{list,create,info,activate,close,navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files,frames}` |
| 状态与下载 | `state.{export,save,import}`、`downloads.{list,clear,wait}` |
| 网络与请求 | `network.{set_rules,get_rules,captured,wait_for_response,ws_captured,wait_for_ws_frame,stats,clear_cache}`、`http.request` |
| 调试（`--features debug`） | `debug.diagnostics`、`tab.diagnostics` |

### MCP 工具列表（`chromia-mcp` — 16 个工具）

| 工具名 | 必填参数 | 主要可选参数 | 功能说明 |
| --- | --- | --- | --- |
| `fetch_page` | `url` | `profile`、`format`（`text` \| `html`） | 渲染目标 URL，返回可见文本或 HTML 以及 `ChallengeVerdict`。 |
| `evaluate` | `js` | `url`、`profile`、`await_promise`、`timeout_ms`、`frame` | 在当前页面或指定 iframe 执行 JS（支持先导航及等待 Promise 解析）。 |
| `evaluate_json` | `script` | `url`、`profile`、`await_promise`、`timeout_ms`、`frame` | 原生 V8 C++ `v8::json::stringify` 求值并直接返回结构化 JSON（免疫篡改 `window.JSON.stringify`）。 |
| `extract` | `fields` | `url`、`profile`、`base_selector`、`offset`、`limit`、`frame` | 单次零 `eval` 批量结构化 DOM 提取，支持嵌套对象/列表、属性与分页。 |
| `locator_query` | `query`、`op` | `url`、`profile`、`attribute`、`frame` | 对扁平或链式 `LocatorQuery` 执行 `count`、`inspect`、`text`、`attribute`、`bounding_box`、`is_visible` 或 `resolve_handle`（支持 `strict` 模式）。 |
| `locator_action` | `query`、`action` | `url`、`profile`、`frame`、动作参数（`button`、`click_count`、`text`、`clear`、`press_enter`、`wpm`、`key`、`modifiers`、`repeat`、`values`、`labels`、`indices`、`state`、`humanize`、`timeout_ms`） | 对定位器执行原生 Σ-Λ `click`、`hover`、`type`、`press`、`select_option`、`scroll_into_view` 或 `wait_for`。 |
| `handle_op` | `handle`、`op` | `button`、`click_count`、`humanize`、`timeout_ms` | 对防 ABA 的 `ElementHandle` 执行 `is_valid`、`inspect`、`scroll_into_view`、`click` 或 `hover`（陈旧时清晰返回 `stale_element`）。 |
| `list_frames` | *（无）* | `url`、`profile` | 枚举全部活跃 iframe（同源、`srcdoc`、嵌套与跨域）及确定性 `frame_id`。 |
| `check_protection` | `url` | `profile` | 返回页面 `verdict`、`is_challenge`、`rendered_bytes` 与 `title`。 |
| `click` | `selector` | `url`、`profile`、`button`、`click_count`、`humanize`、`timeout_ms`、`frame` | 使用原生 Σ-Λ 鼠标轨迹点击元素（`isTrusted === true`）。 |
| `type` | `selector`、`text` | `url`、`profile`、`clear`、`press_enter`、`humanize`、`wpm`、`timeout_ms`、`frame` | 按原生击键节奏向可编辑元素输入文本（上限 `64 KiB`）。 |
| `scroll` | *（无）* | `url`、`profile`、`selector`、`delta_x`、`delta_y`、`to_top`、`to_bottom`、`humanize`、`frame` | 使用惯性曲线滚轮/滚动事件滚动窗口或容器。 |
| `wait_for` | *（至少指定一项条件）* | `url`、`profile`、`selector`、`function`、`network_idle_ms`、`network_idle_max_inflight`、`timeout_ms`、`frame` | 等待 CSS 选择器、JS 断言或网络静默窗口达成。 |
| `hover` | `selector` | `url`、`profile`、`humanize`、`timeout_ms`、`frame` | 按 Σ-Λ 轨迹悬停元素并实时更新 CSS `:hover` 状态。 |
| `press` | `key` | `url`、`profile`、`selector`、`modifiers`、`repeat`、`humanize`、`timeout_ms`、`frame` | 按下 DOM 键名或组合键（如 `Control+A`、`Enter`）并派发可信 `KeyboardEvent`。 |
| `select_option` | `selector` | `url`、`profile`、`values`、`labels`、`indices`、`timeout_ms`、`frame` | 按值、可见标签或下标选择 `<select>` 中的 `<option>`。 |

### Python 与 Node.js SDK 接口概览

- **Python（`chromia`）**：同步封装 `Browser`、`Tab`、`TabInfo`、`Page`、`Frame`、`FrameInfo`、`Locator`、`ElementHandle`、`Profile`、`Verdict`，异步封装 `AsyncBrowser`、`AsyncTab`、`AsyncPage`、`AsyncFrame`、`AsyncLocator`、`AsyncElementHandle`，原生 V8 `evaluate_json(...)` / `eval_json(...)`、批量 `extract(...)` 以及作用域 `CaptureSession`（`with browser.capture(...)`）与 `WsCaptureSession`（`with browser.capture_ws(...)`）。类型化异常：`ChromiaError`（`NavigationTimeoutError`、`EvaluateTimeoutError`、`WaitTimeoutError`、`ElementNotFoundError`、`FrameNotFoundError`、`TabNotFoundError`、`StrictModeError`、`StaleElementError`）。
- **Node.js（`chromia-browser`）**：位于 `crates/chromia_node` / `node/` 的原生 `napi-rs` 扩展，暴露异步 `Browser`、`Tab`、`Page`、`Frame`、流式 `Locator`、防 ABA `ElementHandle`、原生 V8 `evaluateJson` / `evalJson`、批量 `extract`、`withCapture`、`withWsCapture`、`setInputFiles`、`downloads`、类型化 `ChromiaError` 错误码（含 `ERR_CHROMIA_STRICT_MODE_VIOLATION` 与 `ERR_CHROMIA_STALE_ELEMENT`）及完整 TypeScript 类型定义（`node/index.d.ts` 与 `node/locator.d.ts`，CJS + ESM）。

## 构建前置条件与测试

- **工具链**：Rust **1.91+**（MSRV，Rust **2024** edition）。
- **系统依赖**：
  - C/C++ 编译器（`clang` 或 `gcc`）、`cmake` 以及 `libclang`/LLVM 头文件（供 `boring-sys2` / `bindgen` 编译）。
  - **Linux**：需安装 `libfontconfig1-dev` 与 `libfreetype6-dev`（供 `skia-safe` 链接；macOS 使用 CoreText，Windows 使用 DirectWrite）。
  - **可选（`--features webgl-render`）**：需安装 `OSMesa`（Debian/Ubuntu 为 `libosmesa6-dev`）。
  - **首次构建联网**：默认构建会下载约 130 MB 的 V8 预编译静态库，后续构建可离线运行。
- **线程栈与单线程测试**：`.cargo/config.toml` 配置了 `RUST_MIN_STACK=67108864`（64 MiB）以匹配 Chrome 渲染线程的 V8 栈空间。由于 V8 Isolate 按线程绑定，运行测试需指定单线程：

```bash
cargo build --workspace
cargo test --workspace -- --test-threads=1
cargo clippy --all-targets --workspace -- -D warnings
cargo fmt --all -- --check
```

- **Python 与 Node.js 原生绑定构建说明（`crates/chromia_py`、`crates/chromia_node`）**：预编译 `v8 158.1.0` 在 macOS（`arm64`/`x86_64`）、Windows（`x64`）以及 Linux（`x86_64`/`aarch64` glibc）上均可直接链接为 `-shared` 共享库（`cdylib`），无需 `V8_FROM_SOURCE=1`（详见 [`.github/workflows/python.yml`](.github/workflows/python.yml) 与 [`.github/workflows/node.yml`](.github/workflows/node.yml)）。

## 使用范围与伦理边界

在提交 Issue 或 PR 前请先阅读 [`SCOPE.md`](SCOPE.md)。Chromia 定位于网页归档、无障碍支持、AI Agent、安全研究与经授权的防御性测试。**本仓库不内置任何针对特定反爬厂商的挑战求解器**——`Page::navigate` 默认注册空的求解器集合，同时通过 `ChallengeSolver` trait（`Page::navigate_with_solvers`）为嵌入方保留扩展点。

## 引用与致谢

Chromia 在上游 [`browser_oxide`](https://github.com/yfedoseev/browser_oxide) 引擎的基础上持续演进与扩展。若你在科研或工程出版物中使用了 Chromia，请同时引用两个项目：

```bibtex
@software{chromia,
  title  = {Chromia: Stealth Headless Browser Engine, Multi-Instance Control Plane, and AI Agent Runtime in Rust},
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

## 许可证

Chromia 采用 **GNU Affero General Public License v3.0 或更高版本（`AGPL-3.0-or-later`）** 与 **商业 / OEM 许可（Commercial / OEM License）** 双重许可模式：

- **开源许可（`AGPL-3.0-or-later`）**：[`LICENSE`](LICENSE) — 适用于开源项目、科研、个人使用以及遵循 AGPL 条款的部署。
- **商业 / OEM 许可**：[`COMMERCIAL_LICENSE.md`](COMMERCIAL_LICENSE.md) — 面向希望将 Chromia 嵌入专有 SaaS、云浏览器平台（BaaS）、商业 AI Agent / 抓取平台或闭源企业发行的组织，豁免 AGPL 源码公开义务。
- **上游 `browser_oxide` 许可声明（MIT / Apache-2.0）**：完整原文保留于 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。

启用可选的 `blocker` 特性后会引入 Brave 的 `adblock` crate（MPL-2.0 文件级著佐权协议，默认关闭）。
