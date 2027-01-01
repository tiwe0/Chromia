# Guide: CDP Server & Choosing a Control Plane

> **Language**: English | [简体中文](../zh-CN/guides/cdp.md)

Chromia exposes a **Chrome DevTools Protocol (CDP)** WebSocket endpoint
(`chromia::protocol::CdpServer`, implemented in `crates/chromia/src/protocol/`)
so existing Puppeteer or Playwright clients can drive the native Rust stealth
engine without launching Chromium.

## 1. Start a CDP Server in Rust

```rust
use chromia::protocol::CdpServer;

// Empty navigable page ready for Page.navigate:
let server = CdpServer::start_navigable(9222)?;
println!("CDP WebSocket: {}", server.ws_url()); // ws://127.0.0.1:9222

// Or seed with a URL or inline HTML:
let server = CdpServer::start_with_url("https://example.com", 9222)?;
let server = CdpServer::start("<h1>hi</h1>", 9222)?;
let server = CdpServer::start_ephemeral("<h1>hi</h1>")?; // OS-assigned port
println!("bound port: {}", server.port());
```

`CdpServer` runs on its own dedicated OS thread with its own Tokio runtime;
`port()` returns the bound TCP port and `ws_url()` returns the WebSocket URL.

## 2. Connect from Puppeteer or Playwright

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

Playwright connects over the same endpoint via
`chromium.connectOverCDP('ws://127.0.0.1:9222')`.

## 3. Supported CDP Surface

`crates/chromia/src/protocol/session.rs` implements a scraping-focused subset of
CDP domains:

- **`Page.*`**: `enable`, `navigate`, `getFrameTree`, `addScriptToEvaluateOnNewDocument`, `setLifecycleEventsEnabled`, `createIsolatedWorld`
- **`Runtime.*`**: `enable`, `disable`, `evaluate`, `callFunctionOn`, `runIfWaitingForDebugger`
- **`DOM.*`**: `enable`, `disable`, `getDocument`, `querySelector`, `querySelectorAll`, `getOuterHTML`
- **`Network.*`**: `enable`, `disable`, `getCookies`, `setCookies`, `setExtraHTTPHeaders`, `setRequestInterception`, `getResponseBody`, `clearBrowserCache`, `clearBrowserCookies`, `setCacheDisabled`, `emulateNetworkConditions`
- **`Input.*`**: `dispatchMouseEvent`, `dispatchKeyEvent`, `dispatchTouchEvent`, `insertText`, `setIgnoreInputEvents`
- **`Target.*` / `Browser.*` / `Emulation.*`**: `Target.getTargets`, `Browser.getVersion`, `Emulation.setDeviceMetricsOverride`, `Emulation.setUserAgentOverride`, `Emulation.setTouchEmulationEnabled`

See [reference/protocol.md](../reference/protocol.md) for the exact command coverage and framing
details.

## 4. When to Use CDP vs Native SDKs & `chromia-manager`

In `0.2.1`, Chromia ships first-class native SDKs and a dedicated REST/WebSocket
control plane alongside CDP:

| Interface | Best for | Docs |
|---|---|---|
| **Python SDK (`pip install chromia`)** | Sync & `asyncio` scripts, `eval_json`, `capture()`, `capture_ws()`, `Frame`, `set_input_files` | [getting-started/python.md](../getting-started/python.md) |
| **Node.js SDK (`npm install chromia-browser`)** | Native `napi-rs` bindings (CJS/ESM/TS), zero HTTP/CDP overhead | [getting-started/node.md](../getting-started/node.md) |
| **Rust in-process (`chromia`)** | Lowest overhead, `Page`, `InstanceManager`, `ChallengeSolver` | [getting-started/rust.md](../getting-started/rust.md) |
| **Control Plane (`chromia-manager`)** | Multi-tenant REST + WS JSON-RPC + `--features debug` Web Inspector `/ui` | [crates/chromia_manager/README.md](../../crates/chromia_manager/README.md) · [api/openapi.yaml](../api/openapi.yaml) |
| **MCP Server (`chromia-mcp`)** | AI agents / LLM tool integration | [../../crates/chromia_mcp/README.md](../../crates/chromia_mcp/README.md) |
| **CDP Server (`CdpServer`)** | Migrating existing Puppeteer/Playwright code with minimal edits | [reference/protocol.md](../reference/protocol.md) |

> **Tip:** To inspect live DOM, console, fetches, layout wireframes, and HTML
> previews visually, build `chromia-manager` with `--features debug` and open
> `http://127.0.0.1:8787/ui` — see [guides/debugging.md](debugging.md).
