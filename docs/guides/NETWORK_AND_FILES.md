# Network Interception, Caching, WebSockets & File Transfers

> **Language**: English | [简体中文](../zh-CN/guides/NETWORK_AND_FILES.md)

Chromia implements HTTP response capture, request blocking/mocking, V8-free
`APIRequestContext`, cross-tab immutable subresource caching, WebSocket frame
capture, native `<input type="file">` injection, and download stream capture
**100% in Rust** — zero JS monkey-patching, zero `globalThis` or `Symbol.for`
footprint, and zero logging of captured headers, bodies, cookies, or file bytes.

All limits below are verified directly against `v0.2.1` constants in
`crates/chromia/src/net/` and `crates/chromia/src/page_files.rs`.

## 1. Wave A — HTTP Capture, Policy & Bandwidth Metering

Each browser instance owns one `NetworkInterceptor` and one lock-free
`BandwidthMeter` attached to its isolated `HttpClient` and shared across all
tabs in its `SharedBrowserContext`.

### URL Pattern Matching (`UrlPattern`)

Patterns accept three tagged shapes across Rust, Python, Node.js, REST, and WS:
- `{"substring": "/api/items"}` — literal substring match
- `{"glob": "*/api/*.json"}` — `*` wildcard glob match
- `{"regex": "^https://example\\.com/v[0-9]+/"}` — Rust regex

In the **Python** SDK, plain strings containing `*` automatically normalize to
`{"glob": s}` while other plain strings become `{"substring": s}`. In the
**Node.js** SDK, every plain string is treated as `{ substring: s }` — pass an
explicit `{ glob: '*/api/*' }` object for wildcard glob matching.

### `NetworkRulesConfig` & Hard Memory Bounds

| Subsystem | Limit / Default | Notes |
| --- | --- | --- |
| HTTP capture rules (`capture_rules`) | Max `64` rules | Filter by `url_pattern`, `methods`, `content_types`; optional `capture_request_headers` & `capture_request_body`. |
| HTTP capture ring (`CapturedExchange`) | Max `128` entries / `32 MiB` FIFO | Default `2 MiB`/body (`max_body_bytes` ceiling `16 MiB`); binary payloads returned in `body_base64`. |
| `wait_for_response` | Default `15s`, max `120s` | Race-free against concurrent traffic; installs an ephemeral matcher if no persistent rule matches; cancels on instance destroy. |
| Policy URL patterns (`allow_url_patterns` / `block_url_patterns`) | Max `256` each | Allowlist takes precedence over blocklist and `block_resource_types`. |
| `block_resource_types` | 9 `ResourceType` values | `document`, `script`, `stylesheet`, `image`, `media`, `font`, `fetch`, `xhr`, `other`. |
| Mock responses (`mock_responses`) | Max `128` rules / `4 MiB` body | Synthesize status, `content_type`, `headers`, and UTF-8 `body` or `body_base64` with zero wire I/O. |
| `BandwidthMeter` (`BandwidthSnapshot`) | Lock-free atomics | Tracks `bytes_tx`, `bytes_rx`, `requests_total`, `requests_blocked`, `requests_mocked`, `cache_hits`. |

Scoped helpers install a temporary capture rule, preserve existing HTTP/WS rules
and policies, and always clean up on exit without masking errors:
- **Python**: `with browser.capture("*/api/*") as cap:` (`cap.responses()`, `cap.json_responses()`, `cap.wait()`) and `async with`.
- **Node.js**: `await browser.withCapture({ glob: '*/api/*' }, async () => { ... })`.
- **REST / WS**: `GET|PUT /api/v1/instances/{id}/network/rules`, `GET .../network/captured`, `POST .../wait_for_response`, `GET .../network/stats`, plus WS `network.{set_rules,get_rules,captured,wait_for_response,stats}`.

## 2. V8-Free `APIRequestContext` (`request`)

`HttpClient::send_api_request` (`browser.request(...)` in Python/Node,
`POST /api/v1/instances/{id}/request`, WS `http.request`) sends HTTP(S) requests
directly through the instance's BoringSSL TLS/H2 stack, proxy + bypass rules,
shared `CookieJar` (including `HttpOnly` cookies), `NetworkPolicy`, and
`BandwidthMeter` — without waking V8. Any `!http_only` `Set-Cookie` returned by
the server is synced immediately back into all open tabs' `document.cookie`.

- **`header_mode`**: `fetch` (default — browser `fetch()` headers), `navigate`
  (top-level document headers + Client Hints), or `raw` (caller headers + jar).
- **Bounds**: `16 MiB` max request body (`body` or `body_base64`), `32 MiB` max
  response body, up to `10` redirects (`follow_redirects: true`), default `30s`
  / max `120s` timeout.

## 3. C1 — Per-Instance Cross-Tab `SubresourceCache`

Enabled by default (`disable_subresource_cache: false`), each instance maintains
an in-memory LRU cache strictly scoped to its own `SharedBrowserContext` —
tabs inside one instance reuse static `200 OK` `Script`, `Stylesheet`, `Font`,
and `Image` responses carrying `Cache-Control: immutable` or `max-age`, while
separate instances **never** share cached assets (strict tenant isolation).

- **Limits**: `64 MiB` total (`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`), `4,096`
  entries (`MAX_SUBRESOURCE_CACHE_ENTRIES`), `4 MiB` max single entry
  (`MAX_SUBRESOURCE_CACHE_ENTRY_BYTES`), `24h` max TTL (`86,400s`).
- **Controls**: Inspect via `subresource_cache_stats()` / `cacheStats()` /
  `GET .../network/stats`; purge via `clear_subresource_cache()` / `clearCache()`
  / `DELETE .../network/cache` / WS `network.clear_cache`.

## 4. Wave II — WebSocket Bypass Capture & URL Blocking

WebSocket traffic is intercepted inside Rust's `websocket_ext` transport layer
— pages see standard native `WebSocket` objects with zero prototype hooks.

- **Blocking**: `policy.block_url_patterns` (and `allow_url_patterns`) apply to
  WebSocket handshakes as well as HTTP requests.
- **Capture Rules (`ws_capture_rules`)**: Max `64` rules; filter by
  `url_pattern`, `direction` (`both` | `inbound` | `outbound`),
  `payload_pattern`, `include_binary` (default `false`), and `max_payload_bytes`
  (default `1 MiB`, hard ceiling `8 MiB`).
- **Ring Buffer (`CapturedWsFrame`)**: Max `256` frames / `16 MiB` FIFO; records
  `seq`, `rule_id`, `tab_id`, `ws_id`, `url`, `direction`, `opcode` (`text` |
  `binary` | `close`), `payload_text` / `payload_base64`, `is_binary`,
  `payload_truncated`, `captured_at_ms`.
- **Race-Free Waiting & Scoped Helpers**: `wait_for_ws_frame` (default `15s`,
  max `120s`); Python `with browser.capture_ws("*/ws/*") as ws:`; Node.js
  `await browser.withWsCapture({ glob: '*/ws/*' }, async () => { ... })`; REST
  `GET .../network/ws/captured` & `POST .../wait_for_ws_frame`; WS
  `network.ws_captured` & `network.wait_for_ws_frame`.

## 5. Wave III — Native File Uploads & Download Stream Capture

### `<input type="file">` Injection (`set_input_files`)

Constructs genuine WebIDL `File` / `FileList` objects natively in V8, updates
the input's `C:\fakepath\<basename>` value (stripping `/` and `\`), and fires
trusted `input` and `change` events. Passing an empty list `[]` clears the input.

- **Payload Limits**: Max `16` files (`MAX_UPLOAD_FILES`), `16 MiB` per file
  (`MAX_UPLOAD_FILE_BYTES`), `32 MiB` cumulative (`MAX_UPLOAD_TOTAL_BYTES`),
  sanitized basename ≤ `255` bytes.
- **Local SDKs (Rust / Python / Node.js)**: Accept local client-side file paths
  (read off the event loop via `spawn_blocking` / `py.detach`) as well as
  in-memory bytes (`Buffer`/`Uint8Array`/`bytes`) or base64 objects.
- **REST & WebSocket Security Contract**: Remote callers (`POST .../set_input_files`,
  `POST .../tabs/{tab_id}/set_input_files`, WS `page.set_input_files` /
  `tab.set_input_files`) **MUST ONLY** supply in-memory `{ name, mime_type?, content_base64 }`
  within the route's `48 MiB` HTTP body cap. Passing `path`, `file_path`, or
  `filepath` is rejected immediately with `400 Bad Request`
  (`code: "filesystem_path_forbidden"`).

### Download Stream Capture (`DownloadInterceptor`)

Automatically captures `<a download>`, `Content-Disposition: attachment`, and
`data:` download responses per instance without writing arbitrary files to disk:

- **Bounds**: `32` entries (`MAX_DOWNLOADS`), `16 MiB` per file
  (`MAX_DOWNLOAD_FILE_BYTES`), `32 MiB` cumulative (`MAX_DOWNLOAD_TOTAL_BYTES`).
- **DTO (`CapturedDownload`)**: `seq`, `tab_id`, `url`, `suggested_filename`,
  `content_type`, `status`, `size_bytes`, `body_base64`, `truncated`,
  `captured_at_ms`.
- **Operations**: Query/drain (`downloads`), clear (`clear_downloads`), and
  race-free await (`wait_for_download`, default `15s`, max `120s`, filterable by
  `tab_id`, `since_seq`, `filename_pattern`, `url_pattern`) across Rust, Python,
  Node.js, REST (`GET|DELETE .../downloads`, `POST .../wait_for_download`), and
  WS (`downloads.{list,clear,wait}`).

## See Also

- [docs/openapi.yaml](../openapi.yaml) & [docs/ws-schema.json](../ws-schema.json) — formal REST & WebSocket schemas
- [INTERACTIONS_AND_IFRAMES.md](INTERACTIONS_AND_IFRAMES.md) — multi-tab, Σ-Λ actions & `iframe` targeting
- [getting-started-rust.md](../getting-started-rust.md) · [getting-started-python.md](../getting-started-python.md) · [getting-started-node.md](../getting-started-node.md)
