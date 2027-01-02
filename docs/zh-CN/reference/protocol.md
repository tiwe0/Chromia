# 协议 — 控制平面（REST + WS JSON-RPC）、调试面板与内置 CDP

> **语言**：[English](../../reference/protocol.md) | 简体中文

Chromia（`0.3.4`，**AGPL-3.0-or-later** / [商业 OEM 许可](../../../COMMERCIAL_LICENSE.md)，见根目录 [`LICENSE`](../../../LICENSE)）提供两套清晰的自动化协议：

1. **Chromia 控制平面（`chromia-manager`）**——主力生产协议：版本化 HTTP REST（`/api/v1`）与 WebSocket JSON-RPC（`/ws`、`/ws/instances/{id}`），完整覆盖多标签页、原生 V8 `evaluate_json`、零 `eval` 批量 `extract`、Playwright 风格 `Locator` 与防 ABA `ElementHandle`、Σ-Λ 拟人化交互、网络抓包/拦截/Mock、WebSocket 抓包、文件上传/下载与统一 `iframe` 定位。
2. **内置 CDP 兼容服务（`chromia::protocol::CdpServer`）**——进程内 Chrome DevTools Protocol WebSocket 服务，提供轻量级 Puppeteer/Playwright 兼容能力，且规避 Chromium 的 `Runtime.enable` 检测泄漏。

> 如需零网络开销的原生嵌入式调用，可直接使用 Rust crate（`chromia`）、Python SDK（`pip install chromia`）或 Node.js N-API SDK（`npm install chromia-browser`）。

## 1. Chromia 控制平面（`crates/chromia_manager/`）

控制平面由机器校验的正式协议规范定义：

- **OpenAPI 3.1.0 REST 规范**（**85 条路径 / 95 个操作**）：
  - [`api/openapi.yaml`](../../api/openapi.yaml) — 核心路由、配置档、实例、网络、文件与帧端点
  - [`api/openapi-paths-tabs.yaml`](../../api/openapi-paths-tabs.yaml) — 多标签页路由（`/api/v1/instances/{id}/tabs/...`）
  - [`api/openapi-paths-locator.yaml`](../../api/openapi-paths-locator.yaml) — 活跃页与标签页作用域下的 `evaluate_json`、`extract`、`locator/*` 与 `handle/*` 路由（34 个端点）
  - [`api/openapi-schemas.yaml`](../../api/openapi-schemas.yaml)、[`api/openapi-schemas-extended.yaml`](../../api/openapi-schemas-extended.yaml) 与 [`api/openapi-schemas-locator.yaml`](../../api/openapi-schemas-locator.yaml) — 请求/响应 DTO 定义
- **WebSocket JSON-RPC Draft 2020-12 规范**（**68 个方法**）：
  - [`api/ws-schema.json`](../../api/ws-schema.json)、[`api/ws-schema-defs.json`](../../api/ws-schema-defs.json) 与 [`api/ws-schema-locator.json`](../../api/ws-schema-locator.json)

### 控制平面能力矩阵（`0.3.4`）

| 能力域 | REST 路由（`/api/v1/...`） | WS JSON-RPC（`/ws`, `/ws/instances/{id}`） |
|---|---|---|
| **健康检查与指纹生成** | `GET /health`, `POST /fingerprints/generate` | `ping` |
| **持久化配置档** | `GET\|POST /profiles`, `GET\|PUT\|DELETE /profiles/{id}`, `GET\|PUT /profiles/{id}/state` | `state.{export, import, save}`（绑定配置档的实例） |
| **实例与多标签页** | `GET\|POST /instances`, `GET\|DELETE /instances/{id}`, `GET\|POST /tabs`, `GET\|DELETE /tabs/{tab_id}`, `POST /tabs/{tab_id}/activate` | `instance.{create, list, info, destroy}`, `tab.{create, list, info, activate, close}` |
| **导航、求值与 Σ-Λ 交互** | `POST /navigate`, `/evaluate`, `/query`, `/click`, `/type`, `/scroll`, `/wait_for`, `/hover`, `/press`, `/select_option`（页面级与标签页级） | `page.{navigate, evaluate, query, click, type, scroll, wait_for, hover, press, select_option}` 与对应 `tab.*` |
| **结构化求值、批量提取、定位器与句柄** | `POST /evaluate_json`, `/extract`, `/locator/{count, inspect, scroll_into_view, click, hover, type, press, select_option, wait_for, handle}`, `/handle/{valid, inspect, scroll_into_view, click, hover}`（页面级与 `/tabs/{tab_id}/...`；支持 `409 strict_mode_violation` 与 `409 stale_element`） | `evaluate_json`, `extract`, `locator_{count, inspect, scroll_into_view, click, hover, type, press, select_option, wait_for, resolve_handle}`, `handle_{is_valid, inspect, scroll_into_view, click, hover}`（均支持可选 `tab_id`） |
| **HTTP 拦截、抓包与缓存** | `GET\|PUT /network/rules`, `GET /network/captured`, `POST /wait_for_response`, `POST /request`, `GET /network/stats`, `DELETE /network/cache` | `network.{get_rules, set_rules, captured, wait_for_response, stats, clear_cache}`, `http.request` |
| **WebSocket 旁路抓包** | `/network/rules` 中的 `ws_capture_rules`, `GET /network/ws/captured`, `POST /wait_for_ws_frame` | `network.ws_captured`, `network.wait_for_ws_frame` |
| **原生文件上传与下载捕获** | `POST /set_input_files`（页面与标签页级；严格仅允许 base64，48 MiB 请求体上限，传入路径字段返回 `400 filesystem_path_forbidden`）, `GET\|DELETE /downloads`, `POST /wait_for_download` | `page.set_input_files`, `tab.set_input_files`, `downloads.{list, clear, wait}` |
| **统一 `iframe` 定位** | `GET /frames`（页面与标签页级），页面、标签页、`evaluate_json`、`extract`、`locator/*` 与 `handle/*` 路由均支持可选 `frame?: FrameTarget`（`404 frame_not_found`） | `page.frames`, `tab.frames`，以及各帧能力方法的可选 `frame` 参数 |
| **可选调试面板（`--features debug`）** | `GET /ui`, `GET /ui/assets/{file}`, `GET /diagnostics`, `GET /preview`（页面与标签页级） | `debug.diagnostics`, `tab.diagnostics` |

`/navigate` 在页面安静下来时返回：单个请求最多等 5 秒，整个页面最多等 8 秒（[计入哪些工作](../architecture/event-loop.md#页面何时算安静)）。加载数据需要更久的应用，要配合 `wait_for_selector`、`wait_for_function` 或 `wait_for_network_idle_ms` 才是完整的。

`navigate` 返回页面的地址、标题、判定结果、HTML 与文本。不需要后两项时，请求中加上 `"include_html": false` 或 `"include_text": false`，对应字段返回空字符串。对长文章页面可节省五分之一的 CPU 时间。

安全与中间件（`crates/chromia_manager/src/lib.rs`、`auth.rs`）：支持可选 Bearer Token 认证（`--api-token` / `CHROMIA_API_TOKEN`），保护所有 `/api/v1/*` 与 `/ws*` 端点并保持 `GET /health` 公开，内置 CORS、请求追踪与统一 JSON 错误格式。

### 可选 `--features debug` 嵌入式调试面板（`/ui`）

使用 `--features debug` 编译 `chromia_manager` 时启用内置 Web Inspector（`crates/chromia_manager/src/debug_ui/mod.rs` 与 `routes/debug.rs`）：

- `GET /ui`、`GET /ui/` 及白名单静态资源 `GET /ui/assets/{file}`（`styles.css`、`app.js`、`tabs.js`、`inspector.js`、`preview.js`、`logo.png`、`favicon.png`）全部通过 `include_str!`/`include_bytes!` 编译进二进制（零宿主机文件系统访问），并附带严格 CSP（`default-src 'self'; script-src 'self'; ...`）、`X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer` 与 `Cache-Control: no-store` 响应头。
- 受保护的诊断 API 仍受 Bearer 鉴权保护。在默认生产构建（未开启 `debug` 特性）中，`/ui` 与诊断路由会被完全编译移除。详见 [`guides/debugging.md`](../guides/debugging.md)。

## 2. 内置 CDP 兼容服务（`crates/chromia/src/protocol/`）

```text
crates/chromia/src/protocol/
├── mod.rs       # 导出 CdpServer, CdpSession 与 CDP JSON-RPC 类型
├── server.rs    # CdpServer（tokio-tungstenite WebSocket + HTTP /json/version, /json, /json/list）
├── session.rs   # CdpSession JSON-RPC 方法路由与事件推送
└── types.rs     # CdpRequest, CdpResponse, CdpEvent, CdpError, CdpErrorDetail
```

`CdpServer` 运行独立的单线程 Tokio 运行时与 `LocalSet`（提供 `start`、`start_ephemeral`、`start_with_url`、`start_navigable`），同时响应 HTTP 发现端点（`GET /json/version`、`GET /json`、`GET /json/list`）与 WebSocket JSON-RPC 连接。

### 已实现的 CDP 域与方法（`protocol/session.rs`）

| 域 | 已实现方法 | 推送事件 |
|---|---|---|
| **Target** | `Target.getTargets` | — |
| **Page** | `enable`, `navigate`, `getFrameTree`, `addScriptToEvaluateOnNewDocument`, `setLifecycleEventsEnabled`, `createIsolatedWorld` | `Page.frameNavigated`, `Page.domContentEventFired`, `Page.loadEventFired` |
| **Runtime** | `enable`, `disable`, `evaluate`（支持 `awaitPromise`）, `callFunctionOn`, `runIfWaitingForDebugger` | `Runtime.executionContextCreated` |
| **DOM** | `enable`, `disable`, `getDocument`, `querySelector`, `querySelectorAll`, `getOuterHTML` | — |
| **Network** | `enable`, `disable`, `getCookies`, `setCookies`, `setExtraHTTPHeaders`, `setRequestInterception`, `getResponseBody`, `clearBrowserCache`, `clearBrowserCookies`, `setCacheDisabled`, `emulateNetworkConditions` | — |
| **Emulation** | `setDeviceMetricsOverride`, `setUserAgentOverride`, `setTouchEmulationEnabled` | — |
| **Input** | `dispatchMouseEvent`, `dispatchKeyEvent`, `dispatchTouchEvent`, `insertText`, `setIgnoreInputEvents` | — |
| **其他** | `Browser.getVersion`, `Log.{enable,disable}`, `Inspector.enable`, `Performance.enable`, `Security.enable` | — |

### `Runtime.enable` 如何规避 Chrome 检测泄漏

在 Chromium 中，启用 `Runtime.enable` 会促使 V8 DevTools 代理主动序列化 `console.*` 参数与错误堆栈，从而触发反爬脚本埋设的 Proxy/getter 陷阱。Chromia 的 `CdpSession` 完全在 Rust 层（`protocol/session.rs`）响应 `Runtime.enable`，不挂载 V8 检查器协议代理，也不会触发控制台参数预览序列化。

## 相关文档

- [`api/openapi.yaml`](../../api/openapi.yaml) — 完整 OpenAPI 3.1.0 REST 规范
- [`api/ws-schema.json`](../../api/ws-schema.json) — 完整 WebSocket JSON-RPC Draft 2020-12 规范
- [`guides/cdp.md`](../guides/cdp.md) — CDP 实用接入指南
- [`guides/debugging.md`](../guides/debugging.md) — `--features debug` 调试面板与排障手册
