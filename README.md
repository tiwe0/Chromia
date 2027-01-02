<p align="center">
  <img src="assets/logo.png" alt="Chromia" width="128" />
</p>

<h1 align="center">Chromia</h1>

<p align="center">
  <strong>A from-scratch stealth headless browser engine in Rust — real HTML5, CSS, DOM, layout, V8, and BoringSSL TLS/JA4 with no Chromium binary and no mandatory CDP driver.</strong>
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0--or--later-blue.svg" alt="License: AGPL-3.0-or-later" /></a>
  <a href="COMMERCIAL_LICENSE.md"><img src="https://img.shields.io/badge/Commercial-OEM%20License-green.svg" alt="Commercial / OEM License" /></a>
</p>

<p align="center">
  Rust 2024 · MSRV 1.91 · V8 158 (<code>deno_core</code> 0.415) · BoringSSL (<code>boring2</code> 4.15) · AGPL-3.0-or-later / Commercial OEM Dual-License
</p>

---

Chromia implements a full headless browser pipeline directly in Rust for AI agents, archival, accessibility, security research, and automated web workflows. Instead of wrapping and patching Chromium or Firefox, Chromia builds its own HTML5/CSS/layout engine, embeds V8 through `deno_core` with a **Zero-JS native WebIDL** surface (`0` `.js` files under `crates/chromia/src`), and speaks wire-accurate BoringSSL TLS and HTTP/2 profiles per isolated instance.

> **Documentation**: Browse the full bilingual documentation hub in [**`docs/README.md`**](docs/README.md) (Getting Started for Rust / Python / Node.js, Practical Guides, Architecture, OpenAPI 3.1 & WS Schema).

## Architecture

```mermaid
flowchart TB
    subgraph Clients["Control Planes & SDKs"]
        RS["Rust Library (chromia)"]
        SRV["Control Plane Manager (chromia-manager: REST + WS + /ui)"]
        MCP["MCP Server (chromia-mcp: stdio JSON-RPC 2.0)"]
        PY["Python SDK (chromia: PyO3 Sync + AsyncBrowser)"]
        NODE["Node.js SDK (chromia-browser: napi-rs)"]
        CDP["CDP Server (CdpServer: Puppeteer / Playwright)"]
    end

    subgraph Host["Multi-Instance & Multi-Tab Host Layer"]
        MGR["InstanceManager + FsProfileStore (Persistent Profiles)"]
        CTX["SharedBrowserContext (localStorage, IndexedDB, BroadcastChannel, window.open)"]
        TAB["Per-Tab OS Threads (64 MiB Stack, Current-Thread Tokio + LocalSet)"]
    end

    subgraph Engine["Core Browser Engine (crates/chromia)"]
        DOM["html5ever DOM Arena + Custom CSS Engine + BudgetedLayoutTree (taffy)"]
        JS["V8 158 / deno_core 0.415 (Startup Snapshots, Zero-JS Native WebIDL, InternalPageState)"]
        GFX["Canvas 2D / WebGL / WebAudio (skia-safe, rustybuzz, swash, optional OSMesa)"]
        STL["Stealth Engine (Bayesian FingerprintGenerator, Chrome 160 Presets, Native Sigma-Lambda Humanize)"]
    end

    subgraph Net["Stealth Networking Stack"]
        POL["NetworkInterceptor (Capture Ring, Policy Blocking/Mocking, BandwidthMeter)"]
        CACHE["SubresourceCache (64 MiB Per-Instance LRU) + APIRequestContext (V8-Free)"]
        TRANS["BoringSSL TLS/JA4 + Single-Flight HTTP/2 Coalescing + HTTP/1.1 + Optional HTTP/3 (quinn/h3)"]
        PROXY["Proxy Layer (HTTP/HTTPS CONNECT, SOCKS5/SOCKS5h, GeoIP Calibration)"]
    end

    Clients --> Host
    Host --> Engine
    Engine --> Net
    POL --> CACHE --> TRANS --> PROXY
```

### Workspace Layout

| Crate | Path | Binary / Artifact | Role |
| --- | --- | --- | --- |
| `chromia` | `crates/chromia` | Library (`rlib`) | Core browser engine: DOM, CSS, layout, V8 WebIDL, BoringSSL networking, stealth, multi-tab host, and CDP server. |
| `chromia_manager` | `crates/chromia_manager` | `chromia-manager` | Versioned HTTP REST (`/api/v1`) + WebSocket (`/ws`) multi-instance control plane and opt-in Debug Web Inspector (`/ui`). |
| `chromia_mcp` | `crates/chromia_mcp` | `chromia-mcp` | Stdio JSON-RPC 2.0 Model Context Protocol server exposing 16 browser navigation, structured extraction, locator, and interaction tools for AI agents. |
| `chromia_py` | `crates/chromia_py` | `chromia._native` (`cdylib`) | Standalone PyO3 workspace (`abi3-py38`, excluded from root workspace) providing `Browser`, `AsyncBrowser`, `Tab`, `Page`, `Frame`, `Locator`, `ElementHandle`, `Profile`, `Verdict`, native V8 `eval_json` / `evaluate_json`, batch `extract`, and scoped `capture()` / `capture_ws()`. |
| `chromia_node` | `crates/chromia_node` | `chromia-browser` (`.node`) | Standalone `napi-rs` Node.js / TypeScript native addon (`node/`, excluded from root workspace) exposing async `Browser`, `Tab`, `Page`, `Frame`, `Locator`, `ElementHandle`, native V8 `evalJson` / `evaluateJson`, batch `extract`, `withCapture`, `withWsCapture`, file uploads & downloads. |

### Optional Cargo Features

| Feature | Crate(s) | Default | Description |
| --- | --- | --- | --- |
| `pointer-compression` | `chromia`, `chromia_manager`, `chromia_mcp` | On | V8 heaps take about a third less memory, but those of a process share 4 GB (macOS, Linux x64). |
| `debug` | `chromia`, `chromia_manager` | Off | Enables `Page::diagnostics`, bounded console/fetch/error telemetry, `/diagnostics` & `/preview` endpoints, and the embedded Web Inspector UI at `/ui`. |
| `webgl-render` | `chromia` | Off | Links `glow` + system `OSMesa` software OpenGL for full WebGL pixel rendering. |
| `blocker` | `chromia` | Off | Enables optional in-engine ad/tracker filtering via Brave's `adblock` crate (MPL-2.0). |

## Core Capabilities

### Rendering, V8 Runtime & Zero-JS Native WebIDL
- **V8 158 + Startup Snapshots**: Powered by `deno_core` 0.415 (`v8` 158.1) with startup snapshots enabled by default (`OnceLock` in-process plus atomic on-disk caching keyed by build and V8 version; disable with `CHROMIA_NO_SNAPSHOT=1` or `CHROMIA_NO_SNAPSHOT_CACHE=1`).
- **Zero-JS Native WebIDL**: All browser APIs (`DOM`, `CSSOM`, `Events`, `Fetch`, `Streams`, `WebCrypto`, `Canvas 2D`, `WebGL`, `WebGPU`, `AudioContext`, `IndexedDB`, `Storage`, `CacheStorage`, `Workers`, `Observers`, `Range/Selection`, `Intl`) are installed directly in Rust/V8 with **zero `.js` files** under `crates/chromia/src`.
- **Zero-Footprint Internal State**: Per-page telemetry, pending navigations, script error history, `document.cookie` writes, and CSP violations live in pure-Rust `InternalPageState` inside `OpState` (`0` non-standard globals on `globalThis`/`window`).
- **Budgeted Layout Engine**: Custom CSS parser/selector/value/cascade modules paired with `BudgetedLayoutTree` over `taffy` 0.12 — adds a 64-entry per-node associative measurement cache (preventing exponential nested-flex blowups) and hard guards (`120,000` cache-miss steps, `120 ms` duration, `96` recursion depth).
- **Visible Text, Honest Verdicts & SPA Readiness**: Native Rust DOM visible-text extraction (`dom_text`) strips `<script>`, `<style>`, `<noscript>`, `<template>`, and hidden nodes; `Page::challenge_verdict()` refines structural classification with live DOM signals into `Pass`, `ThinShell`, `RenderIncomplete`, `EdgeBlock`, `SensorFail`, or `ChallengeIncomplete`; `Page::evaluate_with_options()` awaits `Promise`s via a private `v8::Private` slot bounded by `V8DeadlineWatcher`; `Page::wait_for_spa()` supports `wait_for_selector`, `wait_for_function`, and `wait_for_network_idle_ms` (with configurable `network_idle_max_inflight`, exempting SSE and long-poll fetches ≥ 5 s).
- **Native V8 `evaluate_json`, Stateless `Locator` / `ElementHandle`, & Zero-Eval Batch `extract`**: `Page::evaluate_json_with_options()` / `evaluate_json_in_frame()` serializes completion values natively in V8 C++ (`v8::json::stringify`, zero JS IIFE wrapping, immune to page-side `window.JSON.stringify` tampering, with `await_promise` and iframe targeting); stateless Playwright-style `Locator` (`LocatorQuery`: chained CSS steps, negative `nth` / `.first` / `.last`, `has_text`, `visible_only`, `strict` mode, `count`/`inspect`/`text`/`get_attribute`/`bounding_box`/`is_visible`/`scroll_into_view`, native Σ-Λ actions, same-origin & cross-origin iframe targeting) pairs with short-lived ABA-proof & navigation-proof `ElementHandle` (`v8::Private` stamps, `is_valid`, `stale_element`); `Page::extract()` performs single-shot zero-eval structured DOM extraction (`base_selector`, `offset`/`limit`, 13 `ExtractFieldKind`s, contextual `nested`/`list`, `all: true`, hard depth/field/item caps `8`/`128`/`10,000`, iframe support).

### Stealth Networking, Interception & Hybrid HTTP
- **BoringSSL TLS/JA4 & HTTP/2 Fidelity**: Built on `boring2` 4.15 (with `pq-experimental` X25519+MLKEM768 and certificate compression) and `http2` 0.5 with wire-exact Chrome 147–160, Firefox 135, and Safari iOS 18 `SETTINGS`, connection window updates, pseudo-header ordering, and browser-specific HTTP header ordering. QUIC/HTTP/3 (`quinn` + `h3`) is compiled in and kept off by default on presets (`allow_http3: false`).
- **Single-Flight HTTP/2 Coalescing & Parallel SPA Loader**: `ConnectionPool` coalesces concurrent cold connects per `(host, port)` under one leader handshake and uses monotonic generation IDs (`evict_if_generation`) for safe single-retry stale-connection recovery (`h2_retry`). Dynamic `<script>` and `<link rel="stylesheet">` elements load asynchronously over the shared pool with up to `32` concurrent streams and a `512` resource/page safety cap.
- **Pure-Rust Interception, WebSocket Capture, Mocking & Metering**: `NetworkInterceptor` captures matching HTTP exchanges (`128` entries / `32 MiB`) and WebSocket frames (`256` entries / `16 MiB`, zero JS monkey-patching) with race-free `wait_for_response` & `wait_for_ws_frame`; `NetworkPolicy` blocks HTTP/WS URLs or `ResourceType`s and serves mock payloads (up to `4 MiB`); `BandwidthMeter` tracks counters lock-free via atomics.
- **Native File Uploads, Download Capture & Unified `iframe` Targeting**: `set_input_files` injects `FileList` payloads natively (local paths in SDKs; base64-only over REST/WS with `filesystem_path_forbidden`), `DownloadInterceptor` captures `<a download>` / attachment streams (`32` entries / `32 MiB`) with `wait_for_download`, and `frames()` / `frame(...)` unifies same-origin, `srcdoc`, nested, and cross-origin `<iframe>` realms.
- **V8-Free `APIRequestContext` & Cross-Tab Subresource Cache**: `HttpClient::send_api_request` executes direct HTTP(S) requests reusing an instance's exact BoringSSL TLS/H2 stack, proxy, `CookieJar`, policy, and meter without invoking V8. `SubresourceCache` shares immutable and `max-age` static assets (`64 MiB` / `4,096` entries LRU) across tabs inside one instance while strictly isolating separate instances.
- **Proxies & GeoIP Calibration**: Supports `http://`, `https://`, `socks5://`, and `socks5h://` proxies (remote DNS resolution on SOCKS5, automatic credential redaction in APIs/errors), ambient env (`HTTP(S)_PROXY` / `ALL_PROXY` / `NO_PROXY`) and OS system proxy detection (macOS `scutil`, Windows registry; opt out via `CHROMIA_NO_SYSTEM_PROXY=1`), and optional launch-time GeoIP timezone/locale alignment (`geo_probe`).

### Fingerprint Generation & Behavioral Humanization
- **Bayesian Fingerprint Generator & Presets**: `FingerprintGenerator::default_bayesian()` samples correlated OS, browser, GPU, screen, locale, and hardware traits and validates cross-layer coherence across TLS, HTTP/2, `Sec-CH-UA` GREASE, `navigator`, WebGL, and deterministic canvas/audio seeds. Built-in presets cover Chrome 160 (`chrome_160_{macos,windows,linux,ru,cn,de,jp}`, `pixel_9_pro_chrome_160`, plus Apple Silicon sampler `chrome_160_macos_sampled`), Firefox 135 (`firefox_135_{macos,windows,linux}`), iOS Safari 18 (`iphone_15_pro_safari_18`), and backwards-compatible Chrome 148 aliases.
- **Native Rust Σ-Λ Humanize & Trusted Interactions**: `Page::{click, type_text, scroll, wait_for, hover, press, select_option}` dispatch `isTrusted === true` pointer, mouse, keyboard (including shortcut chords & modifiers), input, select, and wheel events natively from Rust using Plamondon's Sigma-Lognormal mouse kinematics and CMU+Buffalo bigram keystroke timings (compatible with React controlled inputs and real DOM/CSS `:hover`).

### Multi-Instance, Multi-Tab & Persistence
- **Strict Per-Instance Isolation**: `InstanceManager` spawns dedicated per-tab OS threads (`64 MiB` stack) running single-threaded Tokio + `LocalSet` with isolated `HttpClient`, proxy, and `StealthProfile`.
- **Shared Multi-Tab Context**: `SharedBrowserContext` (default `32` tabs, ceiling `64`) coordinates live cross-tab `localStorage` + `StorageEvent`, shared `IndexedDB`, `BroadcastChannel`, and `window.open()` / `window.opener` / `postMessage()` under a strict lock-ordering contract (`L1 → L2 → L3 → L4`).
- **Persistent Profiles**: `FsProfileStore` implements the `1 profile = 1 fixed fingerprint + persistent cookies/localStorage/IndexedDB` model with atomic disk writes.
- **Drop-In CDP Compatibility**: `chromia::protocol::CdpServer` also exposes a Chrome DevTools Protocol WebSocket endpoint for existing Puppeteer/Playwright tooling.

## Quick Start

### 1. Rust (`chromia`)

`Page` is `!Send` (V8 isolates are thread-affine). Drive it on a current-thread Tokio runtime with `LocalSet`, or use the `Send + Sync` `chromia::host::{EngineHandle, InstanceManager}` handles from multi-threaded services.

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

Run the bundled example:

```bash
cargo run --release -p chromia --example getting_started -- https://example.com
```

### 2. Control Plane Manager (`chromia-manager`)

```bash
# Production build (default bind: 127.0.0.1:8787)
cargo run --release -p chromia_manager -- --bind 127.0.0.1:8787 --data-dir ./.chromia_data

# Optional: enable the embedded Debug Web Inspector UI at http://127.0.0.1:8787/ui
cargo run --release -p chromia_manager --features debug -- --bind 127.0.0.1:8787
```

```bash
# Create an isolated instance with a Chrome 160 preset & resource blocking
curl -s -X POST http://127.0.0.1:8787/api/v1/instances \
  -H 'Content-Type: application/json' \
  -d '{"instance_id":"demo","preset":"chrome_160_macos","block_resource_types":["image","font"]}'

# Navigate and wait for a selector
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/demo/navigate \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://example.com","wait_for_selector":"h1","timeout_ms":30000}'

# Evaluate JavaScript (awaiting Promises)
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/demo/evaluate \
  -H 'Content-Type: application/json' \
  -d '{"script":"Promise.resolve(document.title)","await_promise":true}'

# V8-free direct HTTP request reusing the instance's TLS, proxy, and CookieJar
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/demo/request \
  -H 'Content-Type: application/json' \
  -d '{"method":"GET","url":"https://example.com","header_mode":"fetch"}'
```

### 3. Python SDK (`chromia`)

Install prebuilt `cp38-abi3` wheels (`pip install chromia` — macOS arm64/x86_64, Windows x64, Linux x86_64/aarch64 glibc), or build the local PyO3 extension (`abi3-py38`, Python 3.8+) with `maturin`:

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

For `asyncio` workloads, use `AsyncBrowser` (`async with AsyncBrowser(...) as b:`) — every blocking engine call releases the Python GIL via `py.detach(...)`. See [`python/examples/async_crawler.py`](python/examples/async_crawler.py) and the zero-dependency Scrapy Downloader Middleware in [`python/examples/scrapy_middleware.py`](python/examples/scrapy_middleware.py).

### 4. MCP Server (`chromia-mcp`)

Build the stdio JSON-RPC 2.0 MCP binary (`protocolVersion: 2024-11-05`):

```bash
cargo build --release -p chromia_mcp
```

Register in any MCP client (Claude Desktop, Claude Code, Cursor):

```json
{
  "mcpServers": {
    "chromia": {
      "command": "chromia-mcp"
    }
  }
}
```

### Playwright → Chromia Cheatsheet

| Playwright (Python) | Chromia (Python) |
| --- | --- |
| `page.goto(url, wait_until="networkidle")` | `browser.navigate(url, wait_for_network_idle_ms=500)` |
| `page.evaluate(...)` / `eval_on_selector(...)` | `page.eval_json("({ title: document.title })")` *(native V8 `v8::json::stringify`, immune to tampered `JSON.stringify`, `await_promise=True`)* |
| `page.locator(".card").nth(-1).locator("a")` | `page.locator(".card").last.locator("a")` *(chainable `.nth()`, `.first`, `.filter(has_text=..., visible_only=True)`, `.strict()`)* |
| `loc.count()` / `loc.is_visible()` / `loc.bounding_box()` | `loc.count()` / `loc.is_visible()` / `loc.bounding_box()` / `loc.inspect()` / `loc.element_handle()` *(ABA/navigation-proof `ElementHandle`)* |
| Multi-card DOM scraping loops | `page.extract(base_selector=".card", fields={...})` *(single-shot zero-eval batch extraction with nested lists & pagination)* |
| `page.expect_response("**/api/*")` | `browser.wait_for_response(url_pattern="*/api/*")` or `with browser.capture("*/api/*") as cap:` |
| `context.request.get(url)` | `browser.request(url)` *(V8-free; shares TLS/H2, proxy & `HttpOnly` cookies)* |
| `click` / `fill` / `hover` / `press` / `select_option` | `loc.click` / `loc.type_text(..., clear=True)` / `loc.hover` / `loc.press` / `loc.select_option` *(or `page.*`)* |
| `page.set_input_files("#up", files)` | `page.set_input_files("#up", files)` *(paths/bytes in SDK; base64 over REST/WS)* |
| `page.expect_download()` | `browser.wait_for_download(filename_pattern="*.csv")` / `browser.downloads()` |
| `page.frame_locator("iframe#pay")` | `page.frame(selector="iframe#pay")` *(same-origin, `srcdoc`, nested & cross-origin)* |
| `page.on("websocket", ...)` | `with browser.capture_ws("*/ws*") as ws:` / `browser.wait_for_ws_frame(...)` |
| `context.new_page()` | `browser.new_tab(url)` *(shared `CookieJar`, `localStorage`, `IndexedDB`, `SubresourceCache`)* |

## API Reference

### `chromia-manager` CLI Flags & Environment Variables

| CLI Flag | Environment Variable | Default | Description |
| --- | --- | --- | --- |
| `--bind <ADDR>` | `CHROMIA_BIND` | `127.0.0.1:8787` | HTTP/WebSocket bind socket address. |
| `--data-dir <PATH>` | `CHROMIA_DATA_DIR` | `./.chromia_data` | Directory for persistent `FsProfileStore` data. |
| `--max-instances <N>` | `CHROMIA_MAX_INSTANCES` | `16` | Maximum concurrent browser instances. |
| `--api-token <TOKEN>` | `CHROMIA_API_TOKEN` | *(disabled)* | Optional Bearer auth secret (`Authorization: Bearer <token>`, or WS `?token=`). |
| `--geo-probe-url <URLS>` | `CHROMIA_GEO_PROBE_URL` | *(engine default)* | Comma-separated GeoIP probe endpoint(s) for `auto_calibrate_geo`. |
| `--nav-timeout-ms <MS>` | `CHROMIA_NAV_TIMEOUT_MS` | `30000` | Default per-navigation timeout in ms (`1..=86400000`). |
| `--default-proxy <URL>` | `CHROMIA_DEFAULT_PROXY` / `CHROMIA_PROXY` | *(auto-detect)* | Explicit server-wide default proxy unless overridden or `direct: true`. |
| `--no-system-proxy` | `CHROMIA_NO_SYSTEM_PROXY=1` | *(auto-detect)* | Disable ambient `HTTP(S)_PROXY` / `ALL_PROXY` and OS system proxy detection. |

### REST API Endpoints (`/api/v1`)

Formal machine-readable schemas ship in [`docs/api/openapi.yaml`](docs/api/openapi.yaml) (OpenAPI 3.1.0 — **85 paths / 95 operations**, modularized with `docs/api/openapi-paths-tabs.yaml`, `docs/api/openapi-paths-locator.yaml`, and `docs/api/openapi-schemas*.yaml`) and [`docs/api/ws-schema.json`](docs/api/ws-schema.json) (JSON Schema Draft 2020-12 — **68 methods**, modularized with `docs/api/ws-schema-defs.json` and `docs/api/ws-schema-locator.json`). When `--api-token` is set, all `/api/v1/*` and `/ws*` routes require constant-time verified Bearer auth (`GET /health` and static `/ui` assets remain public). Every error returns `{"error":{"code":"...","message":"..."}}` with credential redaction (codes include `unauthorized`, `not_found`, `already_exists`, `capacity_exceeded`, `too_many_tabs`, `profile_in_use`, `no_page`, `element_not_found`, `frame_not_found`, `strict_mode_violation` (`409`), `stale_element` (`409`), `filesystem_path_forbidden`, `navigation_timeout`, `evaluate_timeout`, `wait_timeout`, `invalid_proxy`).

| Area | Method & Path | Purpose |
| --- | --- | --- |
| Health | `GET /health` | Server version, active/max instance counts, `debug_enabled`, redacted default proxy. |
| Fingerprints | `POST /api/v1/fingerprints/generate` | Sample a validated Bayesian `StealthProfile` given constraints/seed. |
| Profiles | `POST\|GET /api/v1/profiles`, `GET\|PUT\|DELETE /api/v1/profiles/{id}` | Persistent profile CRUD (`FsProfileStore`). |
| Profile State | `GET\|PUT /api/v1/profiles/{id}/state` | Export or replace stored cookies, `localStorage`, and `IndexedDB`. |
| Instances | `POST\|GET /api/v1/instances`, `GET\|DELETE /api/v1/instances/{id}` | Launch, list, inspect, and destroy isolated browser instances. |
| Page & Frames | `GET .../frames`, `POST .../{navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files}` | Navigate, enumerate iframes, run JS/interactions (all supporting optional `frame` target), and inject base64 file uploads. |
| Structured Eval, Extract & Locators | `POST .../{evaluate_json,extract,locator/{count,inspect,scroll_into_view,click,hover,type,press,select_option,wait_for,handle},handle/{valid,inspect,scroll_into_view,click,hover}}` *(and `/tabs/{tab_id}/...`)* | Native V8 `v8::json::stringify` evaluation, zero-eval batch structured DOM extraction, stateless chained `LocatorQuery` inspection & Σ-Λ actions, and ABA-proof `ElementHandle` operations (`409 strict_mode_violation` / `stale_element`). |
| Multi-Tab | `GET\|POST .../tabs`, `GET\|DELETE .../tabs/{tab_id}`, `GET .../tabs/{tab_id}/frames`, `POST .../tabs/{tab_id}/{activate,navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files}` | Open, switch, close, and control individual tabs & iframes in a shared `SharedBrowserContext`. |
| Network, WS & Files | `GET\|PUT .../network/rules`, `GET .../network/{captured,ws/captured,stats}`, `POST .../{wait_for_response,wait_for_ws_frame,request,wait_for_download}`, `GET\|DELETE .../downloads`, `DELETE .../network/cache` | Configure HTTP/WS capture & policy rules, await responses/WS frames/downloads, read stats, and send V8-free HTTP requests. |
| Session State | `GET .../state`, `POST .../state/save`, `POST .../state/import` | Export, persist to bound profile, or import live cookies/storage/IndexedDB. |
| Debug (`--features debug`) | `GET /ui`, `GET .../instances/{id}/{diagnostics,preview}`, `GET .../tabs/{tab_id}/{diagnostics,preview}` | Embedded Web Inspector UI, console/fetch/layout diagnostics, and sanitized HTML preview. |

### WebSocket RPC (`/ws` & `/ws/instances/{id}`)

Frames use `{"id":"req-1","method":"...","params":{...}}` → `{"id":"req-1","ok":true,"result":{...}}` (or `"ok":false,"error":{...}`); formally defined in [`docs/api/ws-schema.json`](docs/api/ws-schema.json) (**68 methods**). Connecting to `/ws/instances/{id}` binds `instance_id` automatically.

| Namespace | Methods |
| --- | --- |
| System | `ping` |
| Instances | `instance.create`, `instance.list`, `instance.info`, `instance.destroy` |
| Active Page | `page.{navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files,frames}` |
| Structured Eval, Extract, Locators & Handles | `evaluate_json`, `extract`, `locator_{count,inspect,scroll_into_view,click,hover,type,press,select_option,wait_for,resolve_handle}`, `handle_{is_valid,inspect,scroll_into_view,click,hover}` *(each accepts optional `tab_id`)* |
| Tabs | `tab.{list,create,info,activate,close,navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files,frames}` |
| State & Downloads | `state.{export,save,import}`, `downloads.{list,clear,wait}` |
| Network & HTTP | `network.{set_rules,get_rules,captured,wait_for_response,ws_captured,wait_for_ws_frame,stats,clear_cache}`, `http.request` |
| Debug (`--features debug`) | `debug.diagnostics`, `tab.diagnostics` |

### MCP Tools (`chromia-mcp` — 16 Tools)

| Tool | Required Args | Key Optional Args | Summary |
| --- | --- | --- | --- |
| `fetch_page` | `url` | `profile`, `format` (`text` \| `html`) | Render URL and return visible text or HTML plus `ChallengeVerdict`. |
| `evaluate` | `js` | `url`, `profile`, `await_promise`, `timeout_ms`, `frame` | Evaluate JS in the active page or iframe (optionally navigating first and awaiting Promises). |
| `evaluate_json` | `script` | `url`, `profile`, `await_promise`, `timeout_ms`, `frame` | Native V8 C++ `v8::json::stringify` evaluation returning structured JSON (immune to tampered `window.JSON.stringify`). |
| `extract` | `fields` | `url`, `profile`, `base_selector`, `offset`, `limit`, `frame` | Single-shot zero-eval batch structured DOM extraction with nested objects/lists, attributes, and pagination. |
| `locator_query` | `query`, `op` | `url`, `profile`, `attribute`, `frame` | Run `count`, `inspect`, `text`, `attribute`, `bounding_box`, `is_visible`, or `resolve_handle` on a flat or chained `LocatorQuery` (supports `strict` mode). |
| `locator_action` | `query`, `action` | `url`, `profile`, `frame`, action params (`button`, `click_count`, `text`, `clear`, `press_enter`, `wpm`, `key`, `modifiers`, `repeat`, `values`, `labels`, `indices`, `state`, `humanize`, `timeout_ms`) | Execute native Σ-Λ `click`, `hover`, `type`, `press`, `select_option`, `scroll_into_view`, or `wait_for` on a locator. |
| `handle_op` | `handle`, `op` | `button`, `click_count`, `humanize`, `timeout_ms` | Validate (`is_valid`), `inspect`, `scroll_into_view`, `click`, or `hover` an ABA-proof `ElementHandle` (surfaces `stale_element` cleanly). |
| `list_frames` | *(none)* | `url`, `profile` | Enumerate all active iframes (same-origin, `srcdoc`, nested, cross-origin) with deterministic `frame_id`s. |
| `check_protection` | `url` | `profile` | Report `verdict`, `is_challenge`, `rendered_bytes`, and `title`. |
| `click` | `selector` | `url`, `profile`, `button`, `click_count`, `humanize`, `timeout_ms`, `frame` | Click element with native Σ-Λ mouse motion (`isTrusted === true`). |
| `type` | `selector`, `text` | `url`, `profile`, `clear`, `press_enter`, `humanize`, `wpm`, `timeout_ms`, `frame` | Type text with native keystroke timings (`≤ 64 KiB`). |
| `scroll` | *(none)* | `url`, `profile`, `selector`, `delta_x`, `delta_y`, `to_top`, `to_bottom`, `humanize`, `frame` | Scroll window or container with inertia-curved wheel/scroll events. |
| `wait_for` | *(at least one condition)* | `url`, `profile`, `selector`, `function`, `network_idle_ms`, `network_idle_max_inflight`, `timeout_ms`, `frame` | Wait for DOM selector, JS predicate, and/or network idle. |
| `hover` | `selector` | `url`, `profile`, `humanize`, `timeout_ms`, `frame` | Move pointer over element with Σ-Λ motion and update live CSS `:hover` state. |
| `press` | `key` | `url`, `profile`, `selector`, `modifiers`, `repeat`, `humanize`, `timeout_ms`, `frame` | Press a DOM key or shortcut chord (e.g. `Control+A`, `Enter`) with trusted `KeyboardEvent`s. |
| `select_option` | `selector` | `url`, `profile`, `values`, `labels`, `indices`, `timeout_ms`, `frame` | Select `<option>`(s) inside a `<select>` by value, visible label, or index. |

### Python & Node.js SDK Surface

- **Python (`chromia`)**: Sync facades `Browser`, `Tab`, `TabInfo`, `Page`, `Frame`, `FrameInfo`, `Locator`, `ElementHandle`, `Profile`, `Verdict`, async wrappers `AsyncBrowser`, `AsyncTab`, `AsyncPage`, `AsyncFrame`, `AsyncLocator`, `AsyncElementHandle`, native V8 `evaluate_json(...)` / `eval_json(...)`, batch `extract(...)`, and scoped `CaptureSession` (`with browser.capture(...)`) / `WsCaptureSession` (`with browser.capture_ws(...)`). Typed exceptions: `ChromiaError` (`NavigationTimeoutError`, `EvaluateTimeoutError`, `WaitTimeoutError`, `ElementNotFoundError`, `FrameNotFoundError`, `TabNotFoundError`, `StrictModeError`, `StaleElementError`).
- **Node.js (`chromia-browser`)**: Native `napi-rs` addon in `crates/chromia_node` / `node/` exposing async `Browser`, `Tab`, `Page`, `Frame`, fluent `Locator`, ABA-proof `ElementHandle`, native V8 `evaluateJson` / `evalJson`, batch `extract`, `withCapture`, `withWsCapture`, `setInputFiles`, `downloads`, typed `ChromiaError` codes (including `ERR_CHROMIA_STRICT_MODE_VIOLATION` & `ERR_CHROMIA_STALE_ELEMENT`), and full TypeScript definitions (`node/index.d.ts` & `node/locator.d.ts`, CJS + ESM).

## Build Prerequisites & Testing

- **Toolchain**: Rust **1.91+** (MSRV, Rust **2024** edition).
- **System Dependencies**:
  - C/C++ compiler (`clang` or `gcc`), `cmake`, and `libclang`/LLVM headers (required by `boring-sys2` / `bindgen`).
  - **Linux**: `libfontconfig1-dev` and `libfreetype6-dev` (for `skia-safe`; macOS uses CoreText and Windows uses DirectWrite).
  - **Optional (`--features webgl-render`)**: `OSMesa` (`libosmesa6-dev` on Debian/Ubuntu).
  - **Internet on first build**: `v8` downloads a prebuilt static library (~130 MB) unless building from source.
- **Thread Stack & Test Concurrency**: `.cargo/config.toml` sets `RUST_MIN_STACK=67108864` (64 MiB) to match Chrome's renderer stack headroom for V8. Because V8 isolates are per-thread, run tests single-threaded:

```bash
cargo build --workspace
cargo test --workspace -- --test-threads=1
cargo clippy --all-targets --workspace -- -D warnings
cargo fmt --all -- --check
```

- **Python & Node.js Native Bindings (`crates/chromia_py`, `crates/chromia_node`)**: Prebuilt `v8 158.1.0` links directly into `-shared` `cdylib` artifacts across macOS (`arm64`/`x86_64`), Windows (`x64`), and Linux (`x86_64`/`aarch64` glibc) without `V8_FROM_SOURCE=1` (see [`.github/workflows/python.yml`](.github/workflows/python.yml) and [`.github/workflows/node.yml`](.github/workflows/node.yml)).

## Scope & Intended Use

Please read [`SCOPE.md`](SCOPE.md) before filing issues or PRs. Chromia is built for archival, accessibility, AI agents, security research, and authorized defensive testing. **This repository ships no per-vendor anti-bot challenge solvers** — `Page::navigate` registers an empty solver set and exposes a `ChallengeSolver` trait (`Page::navigate_with_solvers`) for embedders.

## Citation & Acknowledgments

Chromia builds upon and extends the upstream [`browser_oxide`](https://github.com/yfedoseev/browser_oxide) engine. If you use Chromia in research or engineering publications, please cite both projects:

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

## License

Chromia is dual-licensed under the **GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`)** and a **Commercial / OEM License**:

- **Open Source (`AGPL-3.0-or-later`)**: [`LICENSE`](LICENSE) — free for open-source projects, research, personal use, and AGPL-compliant deployments.
- **Commercial / OEM License**: [`COMMERCIAL_LICENSE.md`](COMMERCIAL_LICENSE.md) — available for embedding Chromia into proprietary SaaS, cloud browser platforms (BaaS), AI agent / scraping platforms, or closed-source enterprise distributions without AGPL source-disclosure obligations.
- **Upstream `browser_oxide` notices (MIT / Apache-2.0)**: preserved verbatim in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

Enabling the optional `blocker` feature adds Brave's `adblock` crate (MPL-2.0, file-scope copyleft, disabled by default).
