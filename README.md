<p align="center">
  <img src="assets/logo.png" alt="Chromia" width="140" />
</p>

<h1 align="center">Chromia</h1>

<p align="center">
  <strong>A Rust-Native Stealth Headless Browser Engine with Native V8 WebIDL, Persistent Fingerprint Profiles, and Control Plane</strong>
</p>

<p align="center">
  <a href="README.md"><strong>English</strong></a> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg" alt="License: MIT OR Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/built%20with-Rust%202024%20(1.91+)-orange.svg" alt="Rust 2024 (1.91+)" />
  <img src="https://img.shields.io/badge/V8-158%20(deno__core%200.415)-blue.svg" alt="V8 158" />
  <img src="https://img.shields.io/badge/identity-Chrome%20160-4285F4.svg" alt="Chrome 160" />
  <img src="https://img.shields.io/badge/JS%20bootstrap-0%20files%20(100%25%20Rust%2FV8)-brightgreen.svg" alt="Zero JS Bootstrap" />
  <img src="https://img.shields.io/badge/Chrome%20148%20WebIDL-100%25%20(960%2F960)-brightgreen.svg" alt="Chrome 148 WebIDL: 100%" />
  <img src="https://img.shields.io/badge/bindings-Rust%20%C2%B7%20Python%20%C2%B7%20MCP%20%C2%B7%20REST%2FWS-informational.svg" alt="Bindings: Rust · Python · MCP · REST/WS" />
</p>

---

**Chromia** is a zero-JS stealth headless browser engine written from scratch in Rust — combining an arena-allocated DOM/CSS/Layout engine, BoringSSL TLS/JA4 impersonation with single-flight HTTP/2 connection coalescing, V8 158.1.0 with **100% native Rust/V8 WebIDL (`0` `.js` bootstrap/humanize files in `crates/chromia/src/`)**, a full multi-tab `BrowserContext`, persistent fingerprint profiles, and a multi-instance HTTP REST / WebSocket control plane — with **no Chromium process and no Chrome DevTools Protocol (CDP) driver underneath**.

> **Status: pre-1.0, build from source.** Crates and Python wheels are not yet published to crates.io or PyPI; build directly from source via Cargo and `maturin develop`. Dual-licensed under **MIT OR Apache-2.0**.

## Core Capabilities

- **Rust 2024 Edition & V8 158.1.0 (`deno_core` 0.415)**: Workspace built on `edition = "2024"` / `resolver = "3"` (MSRV **1.91+**); full ES2025/2026 JavaScript (including native `Temporal`), WebAssembly, JIT, and **V8 158 startup snapshots enabled by default** with unified heap limits and disk caching (`CHROMIA_NO_SNAPSHOT=1` or `CHROMIA_USE_SNAPSHOT=0` to disable).
- **Zero-JS 100% Native Rust/V8 WebIDL Engine (`0` `.js` files in `crates/chromia/src/`)**: All 19 legacy JS bootstrap/humanizer files (12,979 lines) have been retired into genuine `v8::FunctionTemplate` + `v8::Signature` Rust implementations (`[native code]`, strict brand checks, cycle-free `v8::Private` slots, zero JS closures, zero `BOOTSTRAP_JS` snapshots) covering **509 full native interfaces + 401 table-driven native surface constructors + 7 legacy aliases + `NodeFilter`**: DOM/HTML/Forms/SVG/MathML/XML/CustomElements, Canvas 2D (`skia-safe` 0.99), WebGL 1/2, WebGPU, Fonts/Media/WebRTC, WebCrypto, Streams, Fetch/XHR/WebSocket/SSE/BroadcastChannel, native Rust `OpState` `IndexedDB`, `CacheStorage`, `Window`/`WindowProxy`/`Screen`/`VisualViewport`/TrustedTypes/PaymentRequest, full `Navigator`/`WorkerNavigator` ecosystem, native per-realm `Intl`/`Date` timezone/locale/setter wrappers, `Worker`/`SharedWorker`/`ServiceWorker*`, native Σ-Λ behavioral humanizer, and cycle-free native V8 `v8::Context` iframe realms (preserving parent `HttpClient` CookieJar & proxy).
  - Measured against live `/usr/bin/google-chrome` 148: **100.0% Secure Window parity (960/960)**, **100.0% Secure Worker parity (298/298)**, and **100.0% Insecure Window parity (735/735)** with **0 `[SecureContext]` leaks and 0 shape/prototype diffs**.
- **Zero-Footprint Stealth, Event-Loop Parity & Bounded Flex Layout**:
  - **Zero JS-visible footprint** in both default and `--features debug` builds: zero internal globals or `Symbol.for` leaks on `window`/`globalThis`; all diagnostics and telemetry live strictly in Rust `OpState` (`InternalPageState`) and `v8::Private`, leaving `Document.prototype.cookie`, `fetch`, `XMLHttpRequest`, and `window.onerror` completely unpatched (`[native code]`).
  - **Chrome-aligned macrotask scheduling**: `ResizeObserver`, `IntersectionObserver`, `window.postMessage`, `MessageChannel`, and deferred `<script>` events dispatch on macrotask boundaries with negative internal timer IDs immune to page `clearTimeout()` plus `focus`/`blur` deduplication, eliminating React hydration error `#327`.
  - **`BudgetedLayoutTree` (`taffy`)**: 64-entry associative per-node measurement cache with hard step/time/depth guards eliminates exponential nested-flexbox layout stalls on deep SPA DOM trees.
- **Parallel Async HTTP/2 Dynamic Script Loading & Single-Flight H2 Pool Resilience**:
  - Dynamically inserted `<script>` and `<link rel="stylesheet">` elements fetch concurrently over the shared HTTP/2 connection pool (**32** concurrent fetches, **512** resources/page cap), implementing WHATWG HTML §4.12.1.1 `"force async"` semantics and an insertion-order execution queue for non-async dynamic scripts under strict CSP + `nonce` enforcement.
  - Per-`(host, port)` **single-flight HTTP/2 connect coalescing** (`net/pool.rs`) collapses concurrent cold-host subresource bursts into a single TCP+TLS+H2 handshake with cancel-safe RAII leader wakeup, plus **generation-guarded connection eviction** on `connection reset`/`GOAWAY`/`unexpected EOF` and driver-exit auto-eviction so dead sockets never poison the pool.
- **High-Level Native Σ-Λ Interaction API (`click`, `type`, `scroll`, `wait_for`)**:
  - Pure-Rust V8 action drivers (`Page::{click, type_text, scroll, wait_for}`, `InstanceManager`/`InstanceHandle`/`TabHandle`, REST, WebSocket, Python SDK, and MCP) emitting `isTrusted === true` events with Sigma-Lognormal mouse trajectories, CMU+Buffalo bigram keystroke pacing (`MAX_TYPE_TEXT_LEN = 65_536`), React controlled-input native value setter, inertia-curved wheel/scroll steps, cyclic-label/disabled-control/runaway-listener guards, and zero JS-visible leaks.
- **Wave A — Zero-Footprint Network Capture, `wait_for_response`, V8-Free `APIRequestContext`, Resource Blocking/Mock & `BandwidthMeter`**:
  - Pure-Rust `NetworkInterceptor` + lock-free `BandwidthMeter` running strictly inside `HttpClient` / `SharedBrowserContext` / `fetch_ext` (**0 JS globals, 0 JS monkey-patches, 0 sensitive header/body logging**):
    - **Response Capture & Race-Free `wait_for_response`**: bounded FIFO `CaptureRing` (`128` entries / `32 MiB`, `16 MiB` body ceiling), linear-time Thompson NFA `url_regex.rs` (`Substring`/`Glob`/`Regex`), RAII ephemeral waiters, and prompt cancellation on `destroy_instance`.
    - **Resource Blocking & Synthetic Mocks (`NetworkPolicy`)**: `block_resource_types` (`document`/`script`/`stylesheet`/`image`/`media`/`font`/`fetch`/`xhr`/`other`), `block_url_patterns`, `allow_url_patterns` (always overrides blocks), and `mock_responses` (pre-decode base64 bounds).
    - **V8-Free `APIRequestContext` (`POST /api/v1/instances/{id}/request`, WS `http.request`, Python `browser.request()`)**: reuses the instance's BoringSSL TLS/H2 pool, proxy + bypass rules, and shared `CookieJar` (syncing non-HttpOnly `Set-Cookie` to open tabs while isolating `HttpOnly`, sanitizing `Authorization`/`Proxy-Authorization`/`Cookie` cross-origin and `Referer`/`Origin` on HTTPS→HTTP downgrades).
- **C1 — Per-Instance Cross-Tab Immutable `SubresourceCache`**:
  - Pure-Rust O(1) intrusive LRU cache (`64 MiB` total / `4 MiB` entry / `4,096` entries, enabled by default per instance with `disable_subresource_cache: true` opt-out; strictly isolated per `SharedBrowserContext`, never shared across instances/profiles).
  - Strict RFC 9111 cacheability (`GET` + `200` + `{Script, Stylesheet, Font, Image}` only; quote-aware `immutable`/`max-age` capped at 24h; rejects `no-store`/`no-cache`/`max-age=0`/`Set-Cookie`/`Vary: *|Cookie|Authorization`) and strict `NetworkPolicy → SubresourceCache → Network` precedence (`DELETE /api/v1/instances/{id}/network/cache`, WS `network.clear_cache`, `subresource_cache` in `GET /network/stats`).
  - Measured on live 2-tab authenticated `x.com/home`: **`−80.7%` bandwidth** (`14.92 MiB → 2.89 MiB`), **`94.8%` subresource hit rate** (`164` hits), and **`−49.9%` latency** (`9.01s → 4.52s`, **2.0× faster**).
- **Resilient SPA Wait, Clean Text/Verdict, Timeout State Preservation & Promise-Awaiting Eval**:
  - Explicit caller navigation timeouts unclamp build-phase deadlines above the 25 s default (while still honoring explicit `CHROMIA_BUILD_BUDGET_MS`).
  - **Pre-commit** navigation errors/timeouts preserve any previously loaded `Page` and tab metadata; **post-commit** timeouts preserve the partially rendered `Page` so `/evaluate`, `/query`, `/diagnostics`, `/preview`, and `GET /tabs` remain immediately inspectable.
  - **SSE/heartbeat-tolerant `wait_for_network_idle_ms`** exempts `Accept: text/event-stream` and ≥5 s long-polls from deadlocking `networkidle`, with optional `network_idle_max_inflight` (`None` → `0`, e.g. `2` for `networkidle2`) on navigate/create-tab calls.
  - **Clean visible text, live-DOM verdicts & typed errors**: pure-Rust `dom_text` strips `<script>`/`<style>`/`<noscript>`/`<template>`/`hidden`/inline `display: none` from `Page::text_content()`, REST `text`, and MCP `fetch_page`; live-DOM verdict refinement cleanly passes valid static pages (e.g. `example.com`) while keeping unhydrated SPA shells flagged; distinct HTTP/WS error codes (`404 element_not_found`, `504 navigation_timeout`, `504 evaluate_timeout`, `504 wait_timeout`) with single-layer timeout messages and zero ungated production `stderr` output.
  - **Full-stack `await_promise` (`awaitPromise` alias) + `timeout_ms`** (`1..=120_000`, default `30_000`) across `Page::evaluate_with_options`, `InstanceManager`, REST `/evaluate` & `/tabs/{tab_id}/evaluate`, WebSocket `page.evaluate` & `tab.evaluate`, CDP `Runtime.evaluate`, MCP `evaluate`, and the Debug UI `/ui` REPL `Await Promise` toggle.
- **Full Multi-Tab `BrowserContext` (`SharedBrowserContext`)**:
  - Concurrent per-tab V8 threads inside each isolated browser instance (`max_tabs` default **32**, ceiling **64**; auto-created `tab-1` for 100% backward compatibility; zero-CPU-idle `TabInbox` event wake).
  - Shared `HttpClient`/CookieJar/proxy/TLS fingerprint, origin-keyed shared `localStorage` with live cross-tab `StorageEvent` fan-out, strictly per-tab `sessionStorage`, origin-keyed shared native `IndexedDB`, and unified multi-origin state export/import.
  - Same-origin cross-tab `BroadcastChannel` and native `window.open()` / `window.opener` / `WindowProxy` (`closed`, `close()`, `focus()`, `blur()`, bidirectional `postMessage()` with `event.source` identity, `targetOrigin`, `ArrayBuffer` transfer, `noopener`/`noreferrer` isolation, and named-target reuse).
- **Chrome 160 Full-Stack Alignment**: Custom BoringSSL (`boring2`) TLS/JA4 ClientHello, HTTP/1.1 + HTTP/2 (HTTP/3 wired but disabled by default while upstream `quinn-proto` randomizes transport parameters), deterministic Chromium GREASE Client Hints (`Sec-CH-UA*`) with byte-for-byte **3-layer HTTP ↔ Window ↔ Worker parity**, plus built-in `chrome_160_{macos,windows,linux}`, `firefox_135_{macos,windows,linux}`, `pixel_9_pro_chrome_160`, and `iphone_15_pro_safari_18` presets (YAML/JSON loadable).
- **Persistent Fingerprint Profiles & Bayesian Generator**: `ProfileConfig` and `FsProfileStore` persist cookies, `localStorage`, and native Rust `OpState` `IndexedDB` across sessions; `FingerprintGenerator` synthesizes coherent cross-layer OS, browser, GPU/WebGL, screen geometry, locale, and deterministic canvas/audio seeds.
- **Multi-Instance Isolation, System/Default Proxy & GeoIP Auto-Alignment**: `chromia::host::InstanceManager` and `EngineHandle` provide a `Send + Sync` bridge over dedicated per-tab `!Send` V8 isolates (strictly isolated by default with zero implicit proxy inheritance), per-instance SOCKS5/HTTP proxy routing with credential redaction, ambient `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`/`NO_PROXY` + OS system proxy detection (macOS `scutil --proxy` `ExceptionsList`, Windows `ProxyOverride`), and pre-launch GeoIP timezone/locale auto-calibration.
- **`chromia-server` Control Plane & Opt-In Debug Web Inspector**: Versioned `/api/v1` REST API (including full `/tabs` lifecycle, per-tab page control, `await_promise`/`awaitPromise`, `network_idle_max_inflight`, and per-instance `"direct": true` proxy opt-out) and `/ws` / `/ws/instances/{id}` JSON-RPC WebSocket protocol (`tab.*` + `page.*`) built on `axum` with optional Bearer authentication (`CHROMIA_API_TOKEN`), server-wide `--default-proxy` (`CHROMIA_DEFAULT_PROXY`) / `--no-system-proxy` (`CHROMIA_NO_SYSTEM_PROXY=1`), redacted `default_proxy` in `GET /health`, and an opt-in `--features debug` embedded zero-CDN Web Inspector (`/ui`) featuring a multi-tab bar, JS REPL with `Await Promise` toggle, console logs, JS errors, fetch waterfalls, storage, layout boxes, and sanitized DOM previews.
- **CDP Compatibility & MCP Server**: Drop-in CDP WebSocket server (`chromia::protocol::CdpServer`, with `Runtime.evaluate` `awaitPromise` + `timeout` support) for Puppeteer/Playwright clients and a Model Context Protocol server (`chromia-mcp`) for AI agents.

## Workspace Architecture

Chromia is organized into **4 crates** (3 in the primary Cargo workspace + 1 standalone PyO3 workspace):

| Crate / Path | Binary / Package | Purpose |
|---|---|---|
| [`crates/chromia`](crates/chromia) | `chromia` (lib) | Core headless engine: HTML5 parser (`html5ever`), arena DOM + Shadow DOM + native iframe realms, CSS Syntax L3 / Selectors L4 / Cascade, `BudgetedLayoutTree` (`taffy`) layout, Canvas 2D (`skia-safe` 0.99), V8 158.1.0 (default startup snapshots) + zero-JS 100%-native WebIDL (509 full interfaces + 401 surface constructors) with zero-footprint Rust `OpState` diagnostics, BoringSSL stealth HTTP/2 with single-flight coalescing & generation-guarded pool eviction + parallel async dynamic script loading, multi-tab `SharedBrowserContext` (`localStorage`/`StorageEvent`, `IndexedDB`, `BroadcastChannel`, `window.open`/`WindowProxy`), `FsProfileStore`, Bayesian `FingerprintGenerator`, `EngineHandle`/`InstanceManager`/`TabHandle` (timeout state preservation & `evaluate_with_options`), `PagePool`, and `CdpServer`. |
| [`crates/chromia_server`](crates/chromia_server) | `chromia-server` | `axum` HTTP REST (`/api/v1/*`, incl. `/instances/{id}/tabs*`) + WebSocket (`/ws`, `/ws/instances/{id}` with `tab.*`) multi-instance & multi-tab control plane, plus opt-in `--features debug` embedded Web Inspector (`/ui`) with multi-tab bar. See [`crates/chromia_server/README.md`](crates/chromia_server/README.md). |
| [`crates/chromia_mcp`](crates/chromia_mcp) | `chromia-mcp` | Model Context Protocol server exposing 7 stateful tools (`fetch_page`, `evaluate`, `check_protection`, `click`, `type`, `scroll`, `wait_for`) on a persistent `EngineHandle` for AI agents. |
| [`crates/chromia_py`](crates/chromia_py) + [`python/chromia`](python/chromia) | `chromia` (Python) | Standalone PyO3 workspace (`abi3-py38`, `maturin develop`) providing sync `Browser`/`Tab`/`TabInfo`/`Page`/`Profile`/`Verdict`, Python 3.8+ `AsyncBrowser`/`AsyncTab`/`AsyncPage`, PEP 561 `_native.pyi` stubs, typed exceptions, Wave A network capture/blocking/mock/`request()`, C1 `SubresourceCache`, and Scrapy middleware example with GIL release (`py.detach`). |

## Quick Start

### 1. Rust Library (`chromia`)

V8 isolates are per-thread (`!Send`), so use `Page` inside a current-thread Tokio runtime + `LocalSet` (or use `chromia::host::EngineHandle` / `InstanceManager` when you need a `Send + Sync` handle across threads):

```rust
use chromia::{ChallengeVerdict, Page};

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        let profile = chromia::stealth::presets::chrome_160_macos();
        let mut page = Page::navigate("https://example.com", profile, 5)
            .await
            .expect("navigation failed");

        println!("title   : {}", page.title());
        println!("ua      : {}", page.evaluate("navigator.userAgent").unwrap());
        println!("verdict : {}", page.challenge_verdict().as_str());

        if page.challenge_verdict() == ChallengeVerdict::Pass {
            println!("rendered {} bytes", page.content().len());
        }
    });
}
```

Run the bundled example from source:

```bash
cargo run --release -p chromia --example getting_started -- https://example.com
```

Load a custom profile from YAML/JSON, persist cookies/`localStorage`/`IndexedDB`, or pool warm isolates:

```rust
use chromia::stealth::StealthProfile;
use chromia::{FsProfileStore, ProfileConfig, ProfileStorageBackend};

let profile = StealthProfile::load_from_file("crates/chromia/profiles/chrome_160_macos.yaml")?;
profile.validate().map_err(|errs| errs.join("; "))?;

let store = FsProfileStore::open("./.chromia_data")?;
let cfg = ProfileConfig::from_stealth_profile("macOS Chrome 160", profile);
store.create(&cfg)?;
```

### 2. Multi-Instance Control Plane & Debug Web Inspector (`chromia-server`)

```bash
# Production build (debug endpoints & UI compiled out; /health reports debug_enabled: false)
cargo run --release -p chromia_server --bin chromia-server -- \
  --bind 127.0.0.1:8787 \
  --data-dir ./.chromia_data \
  --default-proxy http://127.0.0.1:7890   # optional (or --no-system-proxy / CHROMIA_NO_SYSTEM_PROXY=1)

# Developer build with embedded Debug Web Inspector (incl. Multi-Tab Bar & Await Promise REPL) at http://127.0.0.1:8787/ui
cargo run --release -p chromia_server --features debug --bin chromia-server -- \
  --bind 127.0.0.1:8787 \
  --data-dir ./.chromia_data
```

**Multi-Tab Control Plane API (`chromia-server`):**

- **Instance creation, proxy & metadata**: `POST /api/v1/instances` accepts optional `max_tabs` (default `32`, max `64`), `"direct": true`, `network_rules`, `block_resource_types`, and `disable_subresource_cache`; `GET /health` exposes redacted `default_proxy`; instance views expose `active_tab_id`, `tab_count`, and live `bandwidth`. Every instance auto-creates `tab-1`, keeping all legacy `/api/v1/instances/{id}/{navigate,evaluate,query,diagnostics,preview}` routes 100% backward compatible.
- **REST `/tabs`, interaction, Wave A network, C1 cache & async eval endpoints**:
  - `GET /api/v1/instances/{id}/tabs` & `POST /api/v1/instances/{id}/tabs` (`url`, `name`, `activate`, `timeout_ms`, SPA wait options incl. `network_idle_max_inflight`; returns `429 too_many_tabs` on cap)
  - `GET /api/v1/instances/{id}/tabs/{tab_id}` & `DELETE /api/v1/instances/{id}/tabs/{tab_id}`
  - `POST /api/v1/instances/{id}/{click,type,scroll,wait_for}` & `POST /api/v1/instances/{id}/tabs/{tab_id}/{activate,navigate,evaluate,query,click,type,scroll,wait_for}` (`evaluate` accepts `await_promise` / `awaitPromise` + `timeout_ms` in `1..=120_000`, default `30_000`; `click_count` `1..=3`, `type` max `65_536` bytes; typed errors `404 element_not_found`, `504 navigation_timeout`, `504 evaluate_timeout`, `504 wait_timeout`; navigation timeouts preserve prior or partially rendered tab state)
  - `GET`/`PUT /api/v1/instances/{id}/network/rules`, `GET /api/v1/instances/{id}/network/captured`, `POST /api/v1/instances/{id}/wait_for_response`, `POST /api/v1/instances/{id}/request`, `GET /api/v1/instances/{id}/network/stats`, and `DELETE /api/v1/instances/{id}/network/cache`
  - `GET /api/v1/instances/{id}/tabs/{tab_id}/{diagnostics,preview}` (`--features debug`)
- **WebSocket JSON-RPC (`/ws` & `/ws/instances/{id}`)**: `page.navigate`, `page.evaluate` (with `await_promise`/`awaitPromise` + `timeout_ms`), `page.query`, `page.{click,type,scroll,wait_for}`, `tab.list`, `tab.create`, `tab.info`, `tab.activate`, `tab.close`, `tab.navigate`, `tab.evaluate`, `tab.query`, `tab.{click,type,scroll,wait_for}`, `network.{set_rules,get_rules,captured,wait_for_response,stats,clear_cache}`, `http.request`, plus `--features debug` `tab.diagnostics` (and optional `tab_id` on `debug.diagnostics`).
- **Debug Web Inspector `/ui` Tab Bar (`--features debug`)**: Top tab strip (`+ New Tab`, switch, close, `popup ← opener_tab_id` badge) with tab-scoped Navigate, JS REPL (`Await Promise` toggle), Console & Errors, Network, and DOM Preview & Wireframe panels alongside unified `BrowserContext` Storage & State.

See [`crates/chromia_server/README.md`](crates/chromia_server/README.md) for the complete REST, WebSocket, and Debug Inspector reference.

### 3. Python Bindings (`chromia` — Sync, Asyncio & Scrapy, Build from Source)

Full feature parity with the Rust engine (`Browser`, `Tab`, `TabInfo`, `Page`, `AsyncBrowser`, `AsyncTab`, `AsyncPage`, PEP 561 `_native.pyi` stubs, typed exceptions, multi-tab `BrowserContext`, native Σ-Λ actions, Wave A capture/blocking/mock/`request()`, and C1 `SubresourceCache`, Python 3.8+ `abi3-py38`):

```bash
# Build & install into your active virtualenv via maturin
maturin develop --release -m crates/chromia_py/Cargo.toml
```

```python
import asyncio
from chromia import AsyncBrowser, Profile, Verdict

async def main():
    async with AsyncBrowser(
        profile=Profile.chrome_160_windows(),
        block_resource_types=["image", "media", "font"],
    ) as browser:
        page = await browser.navigate("https://example.com", timeout_ms=30_000)
        if page.verdict == Verdict.PASS:
            print(page.title, await page.evaluate("navigator.userAgent"))
        api = await browser.request("https://crates.io/api/v1/crates/tokio")
        print(api["status"], await browser.bandwidth_stats())

asyncio.run(main())
```

See [`python/README.md`](python/README.md), [`python/examples/async_crawler.py`](python/examples/async_crawler.py), and [`python/examples/scrapy_middleware.py`](python/examples/scrapy_middleware.py).

### 4. MCP Server for AI Agents (`chromia-mcp`)

Exposes 7 stateful stdio JSON-RPC tools (`fetch_page`, `evaluate` [with optional `url`, `await_promise`, `timeout_ms`], `check_protection`, `click`, `type`, `scroll`, `wait_for`) backed by a persistent `EngineHandle` so agents can chain `fetch_page` → `type` → `click` → `scroll` → `wait_for` → `evaluate` with zero `stderr` chatter:

```bash
cargo build --release -p chromia_mcp --bin chromia-mcp
```

```json
{
  "mcpServers": {
    "chromia": {
      "command": "/path/to/target/release/chromia-mcp"
    }
  }
}
```

### 5. CDP-Compatible Server (Puppeteer / Playwright Drop-In)

```rust
use chromia::protocol::CdpServer;

let server = CdpServer::start_navigable(9222)?;
// Connect Puppeteer or Playwright to ws://127.0.0.1:9222
```

## Live Verification & Benchmarks

### Verified Live Sites (Zero-JS `--release --features debug` Verification — 8/8 Pass)

Verified on live endpoints with `chrome_160_windows` on zero-JS release binaries (`0` `.js` files in `crates/chromia/src/`; `x.com/home`, `crates.io/crates/tokio`, and `x.com/rustlang` re-verified after Waves 1–3):

| Target | Live Verification Result |
|---|---|
| `x.com/home` (authenticated) | **PASS** (200, `7.49s` w/ `wait_for_selector="article"` / `15.18s` default, up to `3,334` elems & `12` live `<article>` tweets): `HomeTimeline 200`, `0` React `#327` errors, `0` `[INSTRUMENT]` logs, `0` leaked globals/symbols, `await_promise` `0.27–0.51s`, `0` H2 pool resets |
| `crates.io/crates/tokio` | **PASS** (200, `9.34s`, `947` elems, `0` errors): full Ember SPA hydration (`<h1>tokio v1.55.1</h1>`), Chart.js `<canvas>` `960×404`, `21/21` fetches `200`; post-commit timeout preserves live tab for `/evaluate` & `/diagnostics` |
| `x.com/rustlang` | **PASS** (200, `8.74s`, `875` elems, `0` `script_errors`): full SPA bootstrap & timeline hydration (`5` `<article>` tweets, `UserByScreenName` GraphQL `200`) |
| **CreepJS** | **PASS** (200, 7.4s, **22/22** timed modules, `FP ID` settled): isolated per-realm `America/New_York (300)` timezone parity across Window & `SharedWorkerGlobalScope` (year-1113 LMT `-27028667038000`, zero host offset leak) |
| **Pixelscan** | **PASS** (200, 1,456 elems, 0 errors): full landing & checkers hydrated, consistent Chrome 160 browser/TLS/timezone/hardware profile |
| **Sannysoft** | **PASS** (**10/10** passed / 0 failed / 0 warned): Chrome 160, WebDriver & WebDriver Advanced, `window.chrome`, Permissions, 5 `PluginArray` entries, NVIDIA RTX 3060 |
| **BrowserLeaks** | **PASS** (200, 814 elems): `Chrome/160.0.0.0`, `userAgentData`, `crypto.subtle`, V8 158 `Temporal`, `America/New_York` `GMT-0500`, live `iframe.contentWindow` |
| **`tls.peet.ws/api/all`** | **PASS** (200, 2.6s, 0 errors): HTTP/2 (`h2`), TLS 1.3 (`772`), Chrome 160 JA4 (`t13d1516h2_8daaf6152771_d8a2da3f94cd`), Akamai H2, and `Sec-CH-UA*` alignment |

### Historical Upstream Corpus & Memory Benchmarks

The repository also retains upstream's historical 126-site anti-bot corpus and memory footprint measurements (single-process Rust vs. multi-process headless Chrome, ~13×–21× lower peak RSS across pages and 118/126 routed corpus render rate with zero per-vendor bypass code; Kasada remains an open gap). See [`docs/BENCHMARK.md`](docs/BENCHMARK.md) and [`docs/MEMORY.md`](docs/MEMORY.md) for the exact historical methodology and caveats.

## Build & Test

Dual-feature verification (default + `--features debug`, Rust 2024 Edition, V8 158 startup snapshots enabled by default) passes across the offline workspace test matrix (`1,341+` passing checks, `0` clippy/rustdoc warnings, `0` `.js` files under `crates/chromia/src/`):

```bash
# V8 isolates are per-thread — always run Cargo tests with --test-threads=1
cargo test --workspace -- --test-threads=1
cargo test -p chromia -p chromia_server --features debug -- --test-threads=1
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p chromia -p chromia_server --all-targets --features debug -- -D warnings
cargo fmt --all -- --check
```

## Documentation

| Guide / Reference | Description |
|---|---|
| [`docs/getting-started-rust.md`](docs/getting-started-rust.md) | Rust installation, navigation, verdicts, and `PagePool` |
| [`docs/getting-started-python.md`](docs/getting-started-python.md) | Python bindings (`Browser`/`Page`/`Profile`/`Verdict`) |
| [`crates/chromia_server/README.md`](crates/chromia_server/README.md) | REST API, WebSocket JSON-RPC, and `--features debug` Web Inspector |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Engine internals and module architecture |
| [`docs/STEALTH.md`](docs/STEALTH.md) | `StealthProfile` fields, YAML/JSON loading, consistency rules |
| [`docs/CONFIGURATION.md`](docs/CONFIGURATION.md) | Environment variables, timeouts, CSP, and tuning |
| [`docs/guides/PROFILES.md`](docs/guides/PROFILES.md) | Built-in presets and custom identity routing |
| [`docs/guides/CHALLENGES.md`](docs/guides/CHALLENGES.md) | `ChallengeVerdict` semantics & `ChallengeSolver` trait |
| [`docs/guides/CDP.md`](docs/guides/CDP.md) | Puppeteer / Playwright drop-in CDP server |
| [`docs/BENCHMARK.md`](docs/BENCHMARK.md) & [`docs/MEMORY.md`](docs/MEMORY.md) | Historical upstream corpus pass rates & RSS footprint measurements |

## Origin, Attribution & Citation

Chromia builds upon and extends the upstream Rust browser engine [`yfedoseev/browser_oxide`](https://github.com/yfedoseev/browser_oxide) by Yury Fedoseev (dual-licensed under **MIT OR Apache-2.0**), expanding it into a zero-JS 100%-native Rust/V8 WebIDL engine (509 full interfaces + 401 table-driven surface constructors, 100% Chrome 148 differential parity), native V8 iframe realms, parallel async HTTP/2 dynamic script loading with single-flight H2 coalescing, a full multi-tab `BrowserContext` (shared `localStorage`/`StorageEvent`, `IndexedDB`, `BroadcastChannel`, `window.open`/`WindowProxy`), Chrome 160 full-stack alignment, persistent `FsProfileStore`, Bayesian fingerprint generation, multi-instance proxy/GeoIP isolation, and the `chromia-server` REST/WebSocket control plane + Debug Web Inspector.

If you use Chromia in research or software, please cite both projects:

```bibtex
@software{chromia,
  title  = {Chromia: A Rust-Native Stealth Headless Browser Engine with Native V8 WebIDL, Persistent Fingerprint Profiles, and Control Plane},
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

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option. Please respect target sites' terms of service, `robots.txt`, and rate limits.
