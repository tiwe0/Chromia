# 网络拦截、资源缓存、WebSocket 捕获与文件传输指南

> **语言**：[English](../../guides/NETWORK_AND_FILES.md) | 简体中文

Chromia 将 HTTP 响应捕获、请求拦截与 Mock、免 V8 `APIRequestContext`、跨标签页静态资源缓存、WebSocket 帧旁路捕获、原生 `<input type="file">` 注入以及下载流捕获 **100% 在纯 Rust 层实现**——零 JS 猴子补丁、零 `globalThis` 或 `Symbol.for` 指纹残留，且严禁在日志中打印捕获的请求头、响应体、Cookie 或文件字节。

下文所有上限常量均直接核验自 `v0.2.1` 源码（`crates/chromia/src/net/` 与 `crates/chromia/src/page_files.rs`）。

## 1. Wave A — HTTP 捕获、策略拦截与流量计量

每个浏览器实例拥有一个 `NetworkInterceptor` 与一个无锁 `BandwidthMeter`，绑定到该实例的隔离 `HttpClient` 并在其 `SharedBrowserContext` 的所有标签页之间共享。

### URL 模式匹配（`UrlPattern`）

Rust、Python、Node.js、REST 与 WebSocket 统一支持三种带标签模式：
- `{"substring": "/api/items"}` — 字面子串匹配
- `{"glob": "*/api/*.json"}` — `*` 通配符匹配
- `{"regex": "^https://example\\.com/v[0-9]+/"}` — Rust 正则匹配

在 **Python** SDK 中，包含 `*` 的普通字符串会自动归一化为 `{"glob": s}`，其余普通字符串归一化为 `{"substring": s}`；而在 **Node.js** SDK 中，所有普通字符串均按 `{ substring: s }` 匹配，如需通配符匹配请显式传入 `{ glob: '*/api/*' }` 对象。

### `NetworkRulesConfig` 与硬内存上限

| 子系统 | 上限 / 默认值 | 说明 |
| --- | --- | --- |
| HTTP 捕获规则（`capture_rules`） | 最多 `64` 条 | 支持按 `url_pattern`、`methods`、`content_types` 过滤；可选 `capture_request_headers` 与 `capture_request_body`。 |
| HTTP 捕获环形缓冲（`CapturedExchange`） | 最多 `128` 条 / `32 MiB` FIFO | 单体默认 `2 MiB`（`max_body_bytes` 上限 `16 MiB`）；二进制响应体以 `body_base64` 返回。 |
| `wait_for_response` | 默认 `15s`，上限 `120s` | 针对并发流量无竞态；无持久化规则时自动挂载临时匹配器；实例销毁时立即取消。 |
| 策略 URL 规则（`allow_url_patterns` / `block_url_patterns`） | 各最多 `256` 条 | 白名单优先于黑名单及 `block_resource_types`。 |
| `block_resource_types` | 9 种 `ResourceType` | `document`、`script`、`stylesheet`、`image`、`media`、`font`、`fetch`、`xhr`、`other`。 |
| Mock 响应（`mock_responses`） | 最多 `128` 条 / 单体 `4 MiB` | 零网络 I/O 合成状态码、`content_type`、自定义响应头及 UTF-8 `body` 或 `body_base64`。 |
| `BandwidthMeter`（`BandwidthSnapshot`） | 无锁原子计数器 | 统计 `bytes_tx`、`bytes_rx`、`requests_total`、`requests_blocked`、`requests_mocked`、`cache_hits`。 |

作用域封装会无损叠加临时捕获规则、保留已有规则与策略，并在退出时必定清理且不掩盖业务异常：
- **Python**：`with browser.capture("*/api/*") as cap:`（`cap.responses()`、`cap.json_responses()`、`cap.wait()`）及 `async with`。
- **Node.js**：`await browser.withCapture({ glob: '*/api/*' }, async () => { ... })`。
- **REST / WS**：`GET|PUT /api/v1/instances/{id}/network/rules`、`GET .../network/captured`、`POST .../wait_for_response`、`GET .../network/stats`，以及 WS `network.{set_rules,get_rules,captured,wait_for_response,stats}`。

## 2. 免 V8 `APIRequestContext`（`request`）

`HttpClient::send_api_request`（Python/Node 的 `browser.request(...)`、REST `POST /api/v1/instances/{id}/request`、WS `http.request`）直接复用实例的 BoringSSL TLS/H2 指纹、代理与绕过规则、共享 `CookieJar`（含 `HttpOnly` Cookie）、`NetworkPolicy` 与 `BandwidthMeter` 发起 HTTP(S) 请求，全程不唤醒 V8。服务端返回的非 `HttpOnly` `Set-Cookie` 会立即同步到所有已打开标签页的 `document.cookie`。

- **`header_mode`**：`fetch`（默认，模拟浏览器 `fetch()` 头）、`navigate`（顶级导航头与 Client Hints）或 `raw`（仅发送调用方头与 CookieJar）。
- **硬上限**：请求体上限 `16 MiB`（`body` 或 `body_base64`），响应体上限 `32 MiB`，最多跟随 `10` 次重定向（`follow_redirects: true`），默认超时 `30s` / 上限 `120s`。

## 3. C1 — 单实例跨标签页 `SubresourceCache`

默认开启（`disable_subresource_cache: false`）。每个实例在其 `SharedBrowserContext` 内维护独立的内存 LRU 缓存——同一实例内多个标签页可零网络 I/O 复用带 `Cache-Control: immutable` 或 `max-age` 的 `200 OK` 静态资源（`Script`、`Stylesheet`、`Font`、`Image`），而不同实例之间**严格零共享**（租户隔离）。

- **硬上限**：总容量 `64 MiB`（`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`）、最多 `4,096` 条（`MAX_SUBRESOURCE_CACHE_ENTRIES`）、单体上限 `4 MiB`（`MAX_SUBRESOURCE_CACHE_ENTRY_BYTES`）、最大 TTL `24h`（`86,400s`）。
- **控制接口**：通过 `subresource_cache_stats()` / `cacheStats()` / `GET .../network/stats` 查询指标；通过 `clear_subresource_cache()` / `clearCache()` / `DELETE .../network/cache` / WS `network.clear_cache` 清空缓存。

## 4. Wave II — WebSocket 旁路捕获与 URL 拦截

WebSocket 帧在 Rust 的 `websocket_ext` 传输层内原生旁路拦截，页面看到的是完全标准的原生 `WebSocket` 对象，无任何原型链钩子。

- **拦截策略**：`policy.block_url_patterns`（与 `allow_url_patterns`）同时作用于 WebSocket 握手与 HTTP 请求。
- **捕获规则（`ws_capture_rules`）**：最多 `64` 条；支持 `url_pattern`、`direction`（`both` | `inbound` | `outbound`）、`payload_pattern`、`include_binary`（默认 `false`）及 `max_payload_bytes`（默认 `1 MiB`，上限 `8 MiB`）。
- **环形缓冲（`CapturedWsFrame`）**：最多 `256` 帧 / `16 MiB` FIFO；记录 `seq`、`rule_id`、`tab_id`、`ws_id`、`url`、`direction`、`opcode`（`text` | `binary` | `close`）、`payload_text` / `payload_base64`、`is_binary`、`payload_truncated`、`captured_at_ms`。
- **无竞态等待与作用域封装**：`wait_for_ws_frame`（默认 `15s` / 上限 `120s`）；Python `with browser.capture_ws("*/ws/*") as ws:`；Node.js `await browser.withWsCapture({ glob: '*/ws/*' }, async () => { ... })`；REST `GET .../network/ws/captured` 与 `POST .../wait_for_ws_frame`；WS `network.ws_captured` 与 `network.wait_for_ws_frame`。

## 5. Wave III — 原生文件上传与下载流捕获

### `<input type="file">` 注入（`set_input_files`）

在 V8 中原生构造真实 WebIDL `File` / `FileList` 对象，自动更新 `C:\fakepath\<basename>`（剔除 `/` 与 `\` 路径分隔符）并派发受信任的 `input` 与 `change` 事件；传入空数组 `[]` 可清空已选文件。

- **载荷上限**：单次最多 `16` 个文件（`MAX_UPLOAD_FILES`）、单文件上限 `16 MiB`（`MAX_UPLOAD_FILE_BYTES`）、总解码上限 `32 MiB`（`MAX_UPLOAD_TOTAL_BYTES`）、净化后文件名 ≤ `255` 字节。
- **本地 SDK（Rust / Python / Node.js）**：支持客户端本地文件路径（通过 `spawn_blocking` / `py.detach` 在事件循环外读取）以及内存字节（`Buffer`/`Uint8Array`/`bytes`）或 base64 对象。
- **REST 与 WebSocket 严格安全契约**：远程接口（`POST .../set_input_files`、`POST .../tabs/{tab_id}/set_input_files`、WS `page.set_input_files` / `tab.set_input_files`）路由请求体上限 `48 MiB`，**仅允许**传入内存 `{ name, mime_type?, content_base64 }`。若传入 `path`、`file_path` 或 `filepath`，服务端将立即拒绝并返回 `400 Bad Request`（`code: "filesystem_path_forbidden"`）。

### 下载流捕获（`DownloadInterceptor`）

按实例自动捕获 `<a download>`、`Content-Disposition: attachment` 与 `data:` 下载流，不在服务端磁盘随意落盘：

- **硬上限**：最多 `32` 条（`MAX_DOWNLOADS`）、单文件上限 `16 MiB`（`MAX_DOWNLOAD_FILE_BYTES`）、环形缓冲总上限 `32 MiB`（`MAX_DOWNLOAD_TOTAL_BYTES`）。
- **数据结构（`CapturedDownload`）**：`seq`、`tab_id`、`url`、`suggested_filename`、`content_type`、`status`、`size_bytes`、`body_base64`、`truncated`、`captured_at_ms`。
- **操作接口**：查询/消费（`downloads`）、清空（`clear_downloads`）与无竞态等待（`wait_for_download`，默认 `15s` / 上限 `120s`，支持按 `tab_id`、`since_seq`、`filename_pattern`、`url_pattern` 过滤），覆盖 Rust、Python、Node.js、REST（`GET|DELETE .../downloads`、`POST .../wait_for_download`）与 WS（`downloads.{list,clear,wait}`）。

## 相关文档

- [docs/openapi.yaml](../../openapi.yaml) 与 [docs/ws-schema.json](../../ws-schema.json) — 形式化 REST 与 WebSocket 协议规范
- [INTERACTIONS_AND_IFRAMES.md](INTERACTIONS_AND_IFRAMES.md) — 多标签页、Σ-Λ 交互与统一 `iframe` 定位
- [getting-started-rust.md](../getting-started-rust.md) · [getting-started-python.md](../getting-started-python.md) · [getting-started-node.md](../getting-started-node.md)
