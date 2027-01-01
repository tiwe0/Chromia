# 指南：CDP 服务与控制面选型

> **语言**：[English](../../guides/cdp.md) | 简体中文

Chromia 提供 **Chrome DevTools Protocol（CDP）** WebSocket 端点（`chromia::protocol::CdpServer`，位于 `crates/chromia/src/protocol/`），允许现有的 Puppeteer 或 Playwright 客户端无需启动 Chromium 即可直接驱动原生 Rust 隐身引擎。

## 1. 在 Rust 中启动 CDP 服务

```rust
use chromia::protocol::CdpServer;

// 空的可导航页面，等待客户端发送 Page.navigate：
let server = CdpServer::start_navigable(9222)?;
println!("CDP WebSocket: {}", server.ws_url()); // ws://127.0.0.1:9222

// 或以指定 URL / 内联 HTML 初始化：
let server = CdpServer::start_with_url("https://example.com", 9222)?;
let server = CdpServer::start("<h1>hi</h1>", 9222)?;
let server = CdpServer::start_ephemeral("<h1>hi</h1>")?; // 操作系统自动分配端口
println!("bound port: {}", server.port());
```

`CdpServer` 运行在独立 OS 线程及专属 Tokio 运行时中；`port()` 返回实际监听端口，`ws_url()` 返回连接地址。

## 2. 从 Puppeteer 或 Playwright 连接

```js
// Puppeteer
import puppeteer from 'puppeteer-core';
const browser = await puppeteer.connect({
  browserWSEndpoint: 'ws://127.0.0.1:9222',
});
const page = await browser.newPage();
await page.goto('https://example.com');
console.log(await page.title());
```

Playwright 同样可通过 `chromium.connectOverCDP('ws://127.0.0.1:9222')` 接入。

## 3. 已支持的 CDP 命令范围

`crates/chromia/src/protocol/session.rs` 实现了面向抓取与自动化的核心 CDP 子集：

- **`Page.*`**：`enable`、`navigate`、`getFrameTree`、`addScriptToEvaluateOnNewDocument`、`setLifecycleEventsEnabled`、`createIsolatedWorld`
- **`Runtime.*`**：`enable`、`disable`、`evaluate`、`callFunctionOn`、`runIfWaitingForDebugger`
- **`DOM.*`**：`enable`、`disable`、`getDocument`、`querySelector`、`querySelectorAll`、`getOuterHTML`
- **`Network.*`**：`enable`、`disable`、`getCookies`、`setCookies`、`setExtraHTTPHeaders`、`setRequestInterception`、`getResponseBody`、`clearBrowserCache`、`clearBrowserCookies`、`setCacheDisabled`、`emulateNetworkConditions`
- **`Input.*`**：`dispatchMouseEvent`、`dispatchKeyEvent`、`dispatchTouchEvent`、`insertText`、`setIgnoreInputEvents`
- **`Target.*` / `Browser.*` / `Emulation.*`**：`Target.getTargets`、`Browser.getVersion`、`Emulation.setDeviceMetricsOverride`、`Emulation.setUserAgentOverride`、`Emulation.setTouchEmulationEnabled`

详细协议覆盖与帧格式见 [reference/protocol.md](../reference/protocol.md)。

## 4. 何时使用 CDP、原生 SDK 与 `chromia-manager`

在 `0.2.1` 中，Chromia 除 CDP 外已正式提供一等原生 SDK 与控制面服务：

| 接入方式 | 最适用场景 | 文档 |
|---|---|---|
| **Python SDK（`pip install chromia`）** | 同步与 `asyncio` 脚本、`eval_json`、`capture()`、`capture_ws()`、`Frame`、`set_input_files` | [getting-started/python.md](../getting-started/python.md) |
| **Node.js SDK（`npm install chromia-browser`）** | 原生 `napi-rs` 绑定（CJS/ESM/TS），零 HTTP/CDP 开销 | [getting-started/node.md](../getting-started/node.md) |
| **Rust 进程内（`chromia`）** | 最低开销，直接访问 `Page`、`InstanceManager` 与 `ChallengeSolver` | [getting-started/rust.md](../getting-started/rust.md) |
| **控制面服务（`chromia-manager`）** | 多租户 REST + WS JSON-RPC + `--features debug` Web 检查器 `/ui` | [crates/chromia_manager/README.md](../../../crates/chromia_manager/README.md) · [api/openapi.yaml](../../api/openapi.yaml) |
| **MCP 服务（`chromia-mcp`）** | AI Agent / LLM 工具集成 | [crates/chromia_mcp/README.md](../../../crates/chromia_mcp/README.md) |
| **CDP 服务（`CdpServer`）** | 以最小改动迁移既有 Puppeteer/Playwright 代码 | [reference/protocol.md](../reference/protocol.md) |

> **提示**：如需可视化查看实时 DOM、控制台、请求、布局线框图与 HTML 预览，请使用 `--features debug` 启动 `chromia-manager` 并访问 `http://127.0.0.1:8787/ui`（详见 [guides/debugging.md](debugging.md)）。
