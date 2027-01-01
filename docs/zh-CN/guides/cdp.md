# 指南：CDP 服务与控制面选型

> **语言**：[English](../../guides/cdp.md) | 简体中文

Chromia 在 **`chromia-manager`** 上原生提供**浏览器级多路复用 Chrome DevTools Protocol（CDP）**端点，允许标准 **Playwright**（`chromium.connectOverCDP`）、**Puppeteer**（`puppeteer.connect`）及 Stagehand 等 CDP 生态客户端无需启动 Chromium 即可直接驱动原生 Rust 隐身引擎。

## 1. 启动 `chromia-manager`

```bash
chromia-manager --bind 127.0.0.1:8787
# 可选鉴权（统一保护 /api/v1/*、/ws*、/json/*、/devtools/*、/cdp/*）：
chromia-manager --bind 127.0.0.1:8787 --api-token "$CHROMIA_API_TOKEN"
```

`chromia-manager` 在同一端口同时提供与 Chrome 兼容的 HTTP 发现接口与扁平会话多路复用 CDP WebSocket：

| 端点 | 用途 |
|---|---|
| `GET /json/version`（及 `/json/version/`） | 返回浏览器版本元数据与 `webSocketDebuggerUrl`（`ws://<host>/devtools/browser/<id>`） |
| `GET /json`、`/json/list` | 列出所有运行中实例的活跃页面目标 |
| `PUT /json/new`、`GET /json/new` | 创建新页面目标（支持 `?https://...` 或 `?url=...`） |
| `GET /json/activate/{target_id}`、`/json/close/{target_id}` | 激活或关闭指定页面目标 |
| `GET /devtools/browser`（及 `/devtools/browser/{id}`） | 浏览器级多路复用 CDP WebSocket（支持 `flatten: true` `sessionId` 路由） |
| `GET /devtools/page/{target_id}` | 单页面直连 CDP WebSocket |
| `GET /cdp/instances/{id}` | Browserbase 风格按实例 / 按 Profile 直连 CDP WebSocket |

## 2. 使用 Playwright 连接（`chromium.connectOverCDP`）

```js
import { chromium } from 'playwright-core';

const browser = await chromium.connectOverCDP('http://127.0.0.1:8787');
const context = await browser.newContext(); // 自动创建隔离的 Chromia 实例
const page = await context.newPage();

await page.goto('https://example.com', { waitUntil: 'load' });
console.log(await page.title());
console.log(await page.locator('h1').textContent());

await page.close();
await context.close(); // 干净销毁隔离实例
await browser.close();
```

启用 `--api-token` 时，可通过请求头或 `?token=` 查询参数鉴权（`/json/version` 会自动在 `webSocketDebuggerUrl` 中保留 `?token=`）：

```js
// 方式一：Authorization 请求头
const browser = await chromium.connectOverCDP('http://127.0.0.1:8787', {
  headers: { Authorization: `Bearer ${process.env.CHROMIA_API_TOKEN}` },
});

// 方式二：URL 查询参数（适合仅接受连接 URL 的客户端）
const tok = encodeURIComponent(process.env.CHROMIA_API_TOKEN);
const browser2 = await chromium.connectOverCDP(`http://127.0.0.1:8787?token=${tok}`);
```

## 3. 使用 Puppeteer 连接（`puppeteer.connect`）

```js
import puppeteer from 'puppeteer-core';

const browser = await puppeteer.connect({
  browserURL: 'http://127.0.0.1:8787',
});
const page = await browser.newPage();
await page.goto('https://example.com', { waitUntil: 'load' });
console.log(await page.title());
console.log(await page.$eval('h1', (el) => el.textContent));

await page.close();
await browser.disconnect();
```

## 4. Browserbase 风格按实例直连 CDP（`/cdp/instances/{id}`）

先通过 REST（`POST /api/v1/instances`）启动绑定持久化 Profile、独立代理与隐身指纹的 Chromia 实例，再使用 Playwright 或 Puppeteer 通过 CDP 直接附着到该运行实例：

```js
import { chromium } from 'playwright-core';

// 1. 通过 REST 启动绑定 Profile 或代理的 Chromia 实例
const created = await fetch('http://127.0.0.1:8787/api/v1/instances', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify({ profile_id: 'my-stealth-profile' }),
}).then((r) => r.json());

// 2. 通过 CDP 直连该实例（共享其 Cookie、代理、Profile 状态与标签页）
const browser = await chromium.connectOverCDP(
  `ws://127.0.0.1:8787/cdp/instances/${encodeURIComponent(created.id)}`
);
const context = browser.contexts()[0];
const page = context.pages()[0] ?? (await context.newPage());
await page.goto('https://example.com');
console.log(await context.cookies());

// 断开 CDP 不会销毁由 REST 外部管理的实例。
await browser.close();
```

## 5. 已支持的 CDP 命令范围

`chromia-manager`（`crates/chromia_manager/src/cdp/`）将 V8 运行时、隔离世界、DOM 几何、无障碍树与输入事件直接委派至 Chromia 原生 Layer 1 CDP 引擎（`crates/chromia/src/cdp/`）：

- **`Browser.*` / `Target.*`**：`getVersion`、`getWindowForTarget`、`setWindowBounds`、`setDownloadBehavior`、`close`、`getBrowserContexts`、`createBrowserContext`（支持 `disposeOnDetach`）、`disposeBrowserContext`、`createTarget`、`closeTarget`、`attachToTarget`、`detachFromTarget`、`setAutoAttach`（`flatten: true`）、`setDiscoverTargets`、`getTargets`、`getTargetInfo`、`activateTarget`
- **`Page.*`**：`enable`、`disable`、`setLifecycleEventsEnabled`、`getFrameTree`、`navigate`（完整触发 `commit`/`DOMContentLoaded`/`load`/`networkAlmostIdle`/`networkIdle` 生命周期事件）、`reload`、`setDocumentContent`、`createIsolatedWorld`（零指纹泄露的原生 V8 Proxy 隔离世界）、`addScriptToEvaluateOnNewDocument`、`removeScriptToEvaluateOnNewDocument`、`getLayoutMetrics`、`captureScreenshot`、`bringToFront`、`close`
- **`Runtime.*`**：`enable`、`disable`、`evaluate`、`callFunctionOn`、`getProperties`、`releaseObject`、`releaseObjectGroup`、`addBinding` / `removeBinding`（实时推送 `Runtime.bindingCalled`）、`consoleAPICalled`、`runIfWaitingForDebugger`
- **`DOM.*` / `Accessibility.*`**：`getDocument`、`describeNode`、`resolveNode`、`requestNode`、`querySelector`、`querySelectorAll`、`getOuterHTML`、`getAttributes`、`focus`、`getFrameOwner`、`getContentQuads`、`getBoxModel`、`scrollIntoViewIfNeeded`、`setFileInputFiles`、`Accessibility.getFullAXTree`、`Accessibility.queryAXTree`
- **`Input.*`**：事件保真、零人为休眠的 `dispatchMouseEvent`（原生 Taffy 布局命中测试）、`dispatchKeyEvent`、`insertText`
- **`Storage.*` / `Network.*` / `Emulation.*`**：`Storage.getCookies` / `setCookies` / `clearCookies`、`Network.enable` / `getCookies` / `setCookies` / `setCookie` / `deleteCookies` / `clearBrowserCookies` / `clearBrowserCache` / `getResponseBody`、`Emulation.setDeviceMetricsOverride` / `clearDeviceMetricsOverride` / `setUserAgentOverride`

> **Rust 进程内旧版服务**：对于不启动 `chromia-manager` 的单页嵌入式 Rust 场景，旧版 `chromia::protocol::CdpServer`（`crates/chromia/src/protocol/`）仍完整保留向后兼容。详见 [reference/protocol.md](../reference/protocol.md)。

## 6. 何时使用 CDP、原生 SDK 与 `chromia-manager`

| 接入方式 | 最适用场景 | 文档 |
|---|---|---|
| **Python SDK（`pip install chromia`）** | 同步与 `asyncio` 脚本、`eval_json`、`capture()`、`capture_ws()`、`Frame`、`set_input_files` | [getting-started/python.md](../getting-started/python.md) |
| **Node.js SDK（`npm install chromia-browser`）** | 原生 `napi-rs` 绑定（CJS/ESM/TS），零 HTTP/CDP 开销 | [getting-started/node.md](../getting-started/node.md) |
| **Rust 进程内（`chromia`）** | 最低开销，直接访问 `Page`、`InstanceManager` 与 `ChallengeSolver` | [getting-started/rust.md](../getting-started/rust.md) |
| **控制面服务（`chromia-manager`）** | 多租户 REST + WS JSON-RPC + 浏览器级 CDP + `--features debug` Web 检查器 `/ui` | [crates/chromia_manager/README.md](../../../crates/chromia_manager/README.md) · [api/openapi.yaml](../../api/openapi.yaml) |
| **MCP 服务（`chromia-mcp`）** | AI Agent / LLM 工具集成 | [crates/chromia_mcp/README.md](../../../crates/chromia_mcp/README.md) |
| **基于 `chromia-manager` 的 CDP** | 无缝迁移 Playwright（`connectOverCDP`）、Puppeteer（`connect`）、Stagehand 与按实例附着会话 | [reference/protocol.md](../reference/protocol.md) |

> **提示**：如需可视化查看实时 DOM、控制台、请求、布局线框图与 HTML 预览，请使用 `--features debug` 启动 `chromia-manager` 并访问 `http://127.0.0.1:8787/ui`（详见 [guides/debugging.md](debugging.md)）。
