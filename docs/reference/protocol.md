# Protocol — Control Plane (REST + WS JSON-RPC), Debug UI, and Embedded CDP

> **Language**: English | [简体中文](../zh-CN/reference/protocol.md)

Chromia (`0.3.4`, **AGPL-3.0-or-later** / [Commercial OEM](../../COMMERCIAL_LICENSE.md), root [`LICENSE`](../../LICENSE)) exposes two distinct automation protocols:

1. **Chromia Control Plane (`chromia-manager`)** — the primary production API: versioned HTTP REST (`/api/v1`) and WebSocket JSON-RPC (`/ws`, `/ws/instances/{id}`) with full multi-tab, native V8 `evaluate_json`, zero-eval batch `extract`, Playwright-style `Locator` & ABA-proof `ElementHandle`, Σ-Λ humanization, network capture/mocking, WebSocket capture, file upload/download, and unified `iframe` targeting.
2. **Embedded CDP Compatibility Server (`chromia::protocol::CdpServer`)** — an in-process Chrome DevTools Protocol WebSocket server for lightweight Puppeteer/Playwright compatibility without Chromium's `Runtime.enable` leak.

> For native zero-network embedded usage without any protocol hop, use the Rust crate (`chromia`), Python SDK (`pip install chromia`), or Node.js N-API SDK (`npm install chromia-browser`).

## 1. Chromia Control Plane (`crates/chromia_manager/`)

The control plane is formally specified by machine-validated schemas in this directory:

- **OpenAPI 3.1.0 REST specification** (**85 paths / 95 operations**):
  - [`api/openapi.yaml`](../api/openapi.yaml) — core routes, profiles, instances, network, files, and frame endpoints
  - [`api/openapi-paths-tabs.yaml`](../api/openapi-paths-tabs.yaml) — multi-tab routes (`/api/v1/instances/{id}/tabs/...`)
  - [`api/openapi-paths-locator.yaml`](../api/openapi-paths-locator.yaml) — active-tab & tab-scoped `evaluate_json`, `extract`, `locator/*`, and `handle/*` routes (34 endpoints)
  - [`api/openapi-schemas.yaml`](../api/openapi-schemas.yaml), [`api/openapi-schemas-extended.yaml`](../api/openapi-schemas-extended.yaml), & [`api/openapi-schemas-locator.yaml`](../api/openapi-schemas-locator.yaml) — request/response DTOs
- **WebSocket JSON-RPC Draft 2020-12 specification** (**68 methods**):
  - [`api/ws-schema.json`](../api/ws-schema.json), [`api/ws-schema-defs.json`](../api/ws-schema-defs.json), & [`api/ws-schema-locator.json`](../api/ws-schema-locator.json)

### Control Plane Capability Surface (`0.3.4`)

| Area | REST Routes (`/api/v1/...`) | WS JSON-RPC (`/ws`, `/ws/instances/{id}`) |
|---|---|---|
| **Health & Fingerprints** | `GET /health`, `POST /fingerprints/generate` | `ping` |
| **Persistent Profiles** | `GET\|POST /profiles`, `GET\|PUT\|DELETE /profiles/{id}`, `GET\|PUT /profiles/{id}/state` | `state.{export, import, save}` (profile-bound instances) |
| **Instances & Multi-Tab** | `GET\|POST /instances`, `GET\|DELETE /instances/{id}`, `GET\|POST /tabs`, `GET\|DELETE /tabs/{tab_id}`, `POST /tabs/{tab_id}/activate` | `instance.{create, list, info, destroy}`, `tab.{create, list, info, activate, close}` |
| **Navigation, Eval & Σ-Λ** | `POST /navigate`, `/evaluate`, `/query`, `/click`, `/type`, `/scroll`, `/wait_for`, `/hover`, `/press`, `/select_option` (page & tab scoped) | `page.{navigate, evaluate, query, click, type, scroll, wait_for, hover, press, select_option}` and `tab.*` equivalents |
| **Structured Eval, Batch Extract, Locators & Handles** | `POST /evaluate_json`, `/extract`, `/locator/{count, inspect, scroll_into_view, click, hover, type, press, select_option, wait_for, handle}`, `/handle/{valid, inspect, scroll_into_view, click, hover}` (page & `/tabs/{tab_id}/...`; `409 strict_mode_violation` & `409 stale_element`) | `evaluate_json`, `extract`, `locator_{count, inspect, scroll_into_view, click, hover, type, press, select_option, wait_for, resolve_handle}`, `handle_{is_valid, inspect, scroll_into_view, click, hover}` (all support optional `tab_id`) |
| **HTTP Interception, Capture & Cache** | `GET\|PUT /network/rules`, `GET /network/captured`, `POST /wait_for_response`, `POST /request`, `GET /network/stats`, `DELETE /network/cache` | `network.{get_rules, set_rules, captured, wait_for_response, stats, clear_cache}`, `http.request` |
| **WebSocket Bypass Capture** | `ws_capture_rules` in `/network/rules`, `GET /network/ws/captured`, `POST /wait_for_ws_frame` | `network.ws_captured`, `network.wait_for_ws_frame` |
| **Native File Upload & Downloads** | `POST /set_input_files` (page & tab; strictly base64-only, 48 MiB body limit, `400 filesystem_path_forbidden` on path fields), `GET\|DELETE /downloads`, `POST /wait_for_download` | `page.set_input_files`, `tab.set_input_files`, `downloads.{list, clear, wait}` |
| **Unified `iframe` Targeting** | `GET /frames` (page & tab), optional `frame?: FrameTarget` across page, tab, `evaluate_json`, `extract`, `locator/*`, and `handle/*` routes (`404 frame_not_found`) | `page.frames`, `tab.frames`, plus optional `frame` target on frame-capable methods |
| **Optional Debug (`--features debug`)** | `GET /ui`, `GET /ui/assets/{file}`, `GET /diagnostics`, `GET /preview` (page & tab) | `debug.diagnostics`, `tab.diagnostics` |

`/navigate` answers when the page is quiet. It waits five seconds for a request and eight for everything ([what counts](../architecture/event-loop.md#when-a-page-is-quiet)), so an application that loads its data for longer than that is only complete with `wait_for_selector`, `wait_for_function` or `wait_for_network_idle_ms`.

`navigate` answers with the address, the title and the verdict of the page, its HTML and its text. Whoever does not need the last two sends `"include_html": false` or `"include_text": false` and gets empty strings. On a long article this saves a fifth of the CPU time.

Security & middleware (`crates/chromia_manager/src/lib.rs`, `auth.rs`): optional Bearer token auth (`--api-token` / `CHROMIA_API_TOKEN`) protecting all `/api/v1/*` and `/ws*` endpoints while keeping `GET /health` public, CORS headers, request tracing, and uniform JSON error envelopes.

### Optional `--features debug` Embedded Web Inspector (`/ui`)

Building `chromia_manager` with `--features debug` enables the embedded developer inspector (`crates/chromia_manager/src/debug_ui/mod.rs` and `routes/debug.rs`):

- `GET /ui`, `GET /ui/`, and allow-listed `GET /ui/assets/{file}` (`styles.css`, `app.js`, `tabs.js`, `inspector.js`, `preview.js`, `logo.png`, `favicon.png`) are compiled into the binary (`include_str!`/`include_bytes!`, zero filesystem access) and served with strict CSP (`default-src 'self'; script-src 'self'; ...`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, and `Cache-Control: no-store`.
- Protected diagnostics APIs remain behind Bearer authentication. In default production builds (`debug` feature off), `/ui` and diagnostics routes are completely compiled out. See [`guides/debugging.md`](../guides/debugging.md).

## 2. Embedded CDP Compatibility Server (`crates/chromia/src/protocol/`)

```text
crates/chromia/src/protocol/
├── mod.rs       # Re-exports CdpServer, CdpSession, CDP JSON-RPC types
├── server.rs    # CdpServer (tokio-tungstenite WebSocket + HTTP /json/version, /json, /json/list)
├── session.rs   # CdpSession JSON-RPC method router & event emission
└── types.rs     # CdpRequest, CdpResponse, CdpEvent, CdpError, CdpErrorDetail
```

`CdpServer` runs a dedicated single-threaded Tokio runtime + `LocalSet` (`start`, `start_ephemeral`, `start_with_url`, `start_navigable`) accepting both HTTP discovery requests (`GET /json/version`, `GET /json`, `GET /json/list`) and WebSocket JSON-RPC connections.

### Implemented CDP Domains & Methods (`protocol/session.rs`)

| Domain | Implemented Methods | Emitted Events |
|---|---|---|
| **Target** | `Target.getTargets` | — |
| **Page** | `enable`, `navigate`, `getFrameTree`, `addScriptToEvaluateOnNewDocument`, `setLifecycleEventsEnabled`, `createIsolatedWorld` | `Page.frameNavigated`, `Page.domContentEventFired`, `Page.loadEventFired` |
| **Runtime** | `enable`, `disable`, `evaluate` (supports `awaitPromise`), `callFunctionOn`, `runIfWaitingForDebugger` | `Runtime.executionContextCreated` |
| **DOM** | `enable`, `disable`, `getDocument`, `querySelector`, `querySelectorAll`, `getOuterHTML` | — |
| **Network** | `enable`, `disable`, `getCookies`, `setCookies`, `setExtraHTTPHeaders`, `setRequestInterception`, `getResponseBody`, `clearBrowserCache`, `clearBrowserCookies`, `setCacheDisabled`, `emulateNetworkConditions` | — |
| **Emulation** | `setDeviceMetricsOverride`, `setUserAgentOverride`, `setTouchEmulationEnabled` | — |
| **Input** | `dispatchMouseEvent`, `dispatchKeyEvent`, `dispatchTouchEvent`, `insertText`, `setIgnoreInputEvents` | — |
| **Misc** | `Browser.getVersion`, `Log.{enable,disable}`, `Inspector.enable`, `Performance.enable`, `Security.enable` | — |

### Why `Runtime.enable` Avoids Chrome's Detection Leak

In Chromium, enabling `Runtime.enable` causes V8's DevTools agent to eagerly serialize `console.*` arguments and error stacks, triggering Proxy/getter traps deployed by anti-bot detectors. Chromia's `CdpSession` handles `Runtime.enable` purely in Rust (`protocol/session.rs`) without attaching a V8 inspector protocol agent or triggering console-argument preview serialization.

## Related Documentation

- [`api/openapi.yaml`](../api/openapi.yaml) — Full OpenAPI 3.1.0 REST specification
- [`api/ws-schema.json`](../api/ws-schema.json) — Full WebSocket JSON-RPC Draft 2020-12 schema
- [`guides/cdp.md`](../guides/cdp.md) — Practical CDP usage guide
- [`guides/debugging.md`](../guides/debugging.md) — `--features debug` Web Inspector and troubleshooting
