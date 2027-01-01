# Guide: CDP Server & Choosing a Control Plane

> **Language**: English | [简体中文](../zh-CN/guides/cdp.md)

Chromia exposes a **browser-level multiplexed Chrome DevTools Protocol (CDP)**
endpoint directly on **`chromia-manager`** so standard **Playwright**
(`chromium.connectOverCDP`), **Puppeteer** (`puppeteer.connect`), and
CDP-compatible agent frameworks (such as Stagehand) can drive the native Rust
stealth engine without launching Chromium.

## 1. Start `chromia-manager`

```bash
chromia-manager --bind 127.0.0.1:8787
# Optional authentication (enforced on /api/v1/*, /ws*, /json/*, /devtools/*, /cdp/*):
chromia-manager --bind 127.0.0.1:8787 --api-token "$CHROMIA_API_TOKEN"
```

`chromia-manager` serves Chrome-compatible HTTP discovery and flat-session
multiplexed CDP WebSockets on the same port as the REST/WS control plane:

| Endpoint | Purpose |
|---|---|
| `GET /json/version` (and `/json/version/`) | Browser metadata + `webSocketDebuggerUrl` (`ws://<host>/devtools/browser/<id>`) |
| `GET /json`, `/json/list` | Active page targets across running instances |
| `PUT /json/new`, `GET /json/new` | Create a new page target (`?https://...` or `?url=...`) |
| `GET /json/activate/{target_id}`, `/json/close/{target_id}` | Activate or close an existing page target |
| `GET /devtools/browser` (and `/devtools/browser/{id}`) | Browser-level multiplexed CDP WebSocket (`flatten: true` `sessionId` routing) |
| `GET /devtools/page/{target_id}` | Direct page-level CDP WebSocket |
| `GET /cdp/instances/{id}` | Browserbase-style per-instance / per-profile CDP WebSocket |

## 2. Connect with Playwright (`chromium.connectOverCDP`)

```js
import { chromium } from 'playwright-core';

const browser = await chromium.connectOverCDP('http://127.0.0.1:8787');
const context = await browser.newContext(); // spawns an isolated Chromia instance
const page = await context.newPage();

await page.goto('https://example.com', { waitUntil: 'load' });
console.log(await page.title());
console.log(await page.locator('h1').textContent());

await page.close();
await context.close(); // destroys the isolated instance cleanly
await browser.close();
```

When `--api-token` is enabled, authenticate using either an HTTP header or a
`?token=` query parameter (automatically preserved in `webSocketDebuggerUrl`):

```js
// Option A: Authorization header
const browser = await chromium.connectOverCDP('http://127.0.0.1:8787', {
  headers: { Authorization: `Bearer ${process.env.CHROMIA_API_TOKEN}` },
});

// Option B: Query token (convenient for clients that only accept a URL)
const tok = encodeURIComponent(process.env.CHROMIA_API_TOKEN);
const browser2 = await chromium.connectOverCDP(`http://127.0.0.1:8787?token=${tok}`);
```

## 3. Connect with Puppeteer (`puppeteer.connect`)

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

## 4. Browserbase-Style Per-Instance / Per-Profile CDP (`/cdp/instances/{id}`)

Launch a Chromia instance with a persistent profile, proxy, or custom stealth
fingerprint via REST (`POST /api/v1/instances`), then attach Playwright or
Puppeteer directly to that exact live instance over CDP:

```js
import { chromium } from 'playwright-core';

// 1. Provision a profile-backed or proxied Chromia instance via REST
const created = await fetch('http://127.0.0.1:8787/api/v1/instances', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify({ profile_id: 'my-stealth-profile' }),
}).then((r) => r.json());

// 2. Attach Playwright directly to that instance (shares cookies, proxy, profile, and tabs)
const browser = await chromium.connectOverCDP(
  `ws://127.0.0.1:8787/cdp/instances/${encodeURIComponent(created.id)}`
);
const context = browser.contexts()[0];
const page = context.pages()[0] ?? (await context.newPage());
await page.goto('https://example.com');
console.log(await context.cookies());

// Disconnecting detaches CDP without destroying the externally managed instance.
await browser.close();
```

## 5. Supported CDP Surface

`chromia-manager` (`crates/chromia_manager/src/cdp/`) delegates V8 runtime,
isolated worlds, DOM geometry, accessibility tree, and input dispatch directly
to Chromia's native Layer 1 CDP engine (`crates/chromia/src/cdp/`):

- **`Browser.*` / `Target.*`**: `getVersion`, `getWindowForTarget`, `setWindowBounds`, `setDownloadBehavior`, `close`, `getBrowserContexts`, `createBrowserContext` (`disposeOnDetach`), `disposeBrowserContext`, `createTarget`, `closeTarget`, `attachToTarget`, `detachFromTarget`, `setAutoAttach` (`flatten: true`), `setDiscoverTargets`, `getTargets`, `getTargetInfo`, `activateTarget`
- **`Page.*`**: `enable`, `disable`, `setLifecycleEventsEnabled`, `getFrameTree`, `navigate` (full `commit`/`DOMContentLoaded`/`load`/`networkAlmostIdle`/`networkIdle` lifecycle events), `reload`, `setDocumentContent`, `createIsolatedWorld` (zero-footprint native V8 Proxy world), `addScriptToEvaluateOnNewDocument`, `removeScriptToEvaluateOnNewDocument`, `getLayoutMetrics`, `captureScreenshot`, `bringToFront`, `close`
- **`Runtime.*`**: `enable`, `disable`, `evaluate`, `callFunctionOn`, `getProperties`, `releaseObject`, `releaseObjectGroup`, `addBinding` / `removeBinding` (`Runtime.bindingCalled`), `consoleAPICalled`, `runIfWaitingForDebugger`
- **`DOM.*` / `Accessibility.*`**: `getDocument`, `describeNode`, `resolveNode`, `requestNode`, `querySelector`, `querySelectorAll`, `getOuterHTML`, `getAttributes`, `focus`, `getFrameOwner`, `getContentQuads`, `getBoxModel`, `scrollIntoViewIfNeeded`, `setFileInputFiles`, `Accessibility.getFullAXTree`, `Accessibility.queryAXTree`
- **`Input.*`**: event-faithful, zero-sleep `dispatchMouseEvent` (with native Taffy layout hit-testing), `dispatchKeyEvent`, `insertText`
- **`Storage.*` / `Network.*` / `Emulation.*`**: `Storage.getCookies` / `setCookies` / `clearCookies`, `Network.enable` / `getCookies` / `setCookies` / `setCookie` / `deleteCookies` / `clearBrowserCookies` / `clearBrowserCache` / `getResponseBody`, `Emulation.setDeviceMetricsOverride` / `clearDeviceMetricsOverride` / `setUserAgentOverride`

> **Embedded Rust Server**: For in-process Rust tests without `chromia-manager`,
> the legacy single-page `chromia::protocol::CdpServer` remains available in
> `crates/chromia/src/protocol/`. See [reference/protocol.md](../reference/protocol.md).

## 6. When to Use CDP vs Native SDKs & `chromia-manager`

| Interface | Best for | Docs |
|---|---|---|
| **Python SDK (`pip install chromia`)** | Sync & `asyncio` scripts, `eval_json`, `capture()`, `capture_ws()`, `Frame`, `set_input_files` | [getting-started/python.md](../getting-started/python.md) |
| **Node.js SDK (`npm install chromia-browser`)** | Native `napi-rs` bindings (CJS/ESM/TS), zero HTTP/CDP overhead | [getting-started/node.md](../getting-started/node.md) |
| **Rust in-process (`chromia`)** | Lowest overhead, `Page`, `InstanceManager`, `ChallengeSolver` | [getting-started/rust.md](../getting-started/rust.md) |
| **Control Plane (`chromia-manager`)** | Multi-tenant REST + WS JSON-RPC + browser-level CDP + `--features debug` Web Inspector `/ui` | [crates/chromia_manager/README.md](../../crates/chromia_manager/README.md) · [api/openapi.yaml](../api/openapi.yaml) |
| **MCP Server (`chromia-mcp`)** | AI agents / LLM tool integration | [../../crates/chromia_mcp/README.md](../../crates/chromia_mcp/README.md) |
| **CDP over `chromia-manager`** | Drop-in Playwright (`connectOverCDP`), Puppeteer (`connect`), Stagehand, and Browserbase-style per-instance sessions | [reference/protocol.md](../reference/protocol.md) |

> **Tip:** To inspect live DOM, console, fetches, layout wireframes, and HTML
> previews visually, build `chromia-manager` with `--features debug` and open
> `http://127.0.0.1:8787/ui` — see [guides/debugging.md](debugging.md).
