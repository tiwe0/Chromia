# Chromia Architecture (`0.3.4`)

> **Language**: English | [简体中文](../zh-CN/architecture/overview.md)

Chromia is a from-scratch headless browser engine written in **Rust 2024 Edition** (MSRV `1.91`) with V8 `158.1.0` (`deno_core 0.415`), an in-house BoringSSL TLS + HTTP/1.1/2/3 stack, and a 100% native Zero-JS WebIDL surface (`0` `.js` bootstrap files under `crates/chromia/src/`).

- **Repository**: `https://github.com/tiwe0/Chromia`
- **License**: Dual-licensed under **GNU AGPL v3.0 or later** (`AGPL-3.0-or-later`, root [`LICENSE`](../../LICENSE)) and a **Commercial / OEM License** ([`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md)); upstream `browser_oxide` MIT / Apache-2.0 notices are preserved verbatim in [`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md). Third-party dependencies remain strictly permissive (mechanically enforced by [`deny.toml`](../../deny.toml)).
- **Packages**: Rust engine `chromia`, REST/WS control plane `chromia-manager`, MCP server `chromia-mcp`, Python SDK (`pip install chromia`, PyPI `0.3.4`), and Node.js N-API SDK (`npm install chromia-browser`, npm `0.3.4`).

Chromia renders through modern anti-bot stacks from a clean-room TLS + fingerprint + V8 engine with **no per-vendor bypass code** in the tree (see [`SCOPE.md`](../../SCOPE.md) and [`reference/benchmark.md`](../reference/benchmark.md) for measured corpus pass rates and standing gaps such as Kasada).

---

## Design Principles

1. **Zero-footprint stealth by default** — No Chromium process, no CDP automation markers, and zero non-standard globals or `Symbol.for` entries on `window` / `globalThis`. Internal runtime bookkeeping lives in pure-Rust `OpState` (`InternalPageState`) and V8-private `v8::Private` slots.
2. **One cohesive engine crate (`chromia`)** — All browser subsystems (`dom`, `html_parser`, `css_*`, `layout`, `canvas`, `js_runtime`, `event_loop`, `workers`, `net`, `stealth`, `profile_store`, `tab_context`, `protocol`, `host`) live as focused modules inside `crates/chromia`, avoiding cross-crate glue overhead.
3. **100% Native WebIDL (`Zero-JS`)** — Standard browser interfaces are installed as genuine `v8::FunctionTemplate` + `v8::Signature` native functions (`[native code]`) across `Window`, same-origin `v8::Context` iframes, cross-origin `ChildIframe`s, and `DedicatedWorkerGlobalScope`.
4. **Permissive dependency tree** — CSS parsing, selectors, values, and cascade are written in-house without Servo's MPL crates. `deny.toml` enforces permissive third-party licensing with only two cited exceptions (`cooked-waker` transitive via `deno_core`, and optional `adblock` behind the default-off `blocker` feature).
5. **Bounded memory & preemptible execution** — Every capture buffer, subresource cache, download ring, layout pass, and JS evaluation enforces explicit hard bounds and wall-clock guards (`V8DeadlineWatcher` / `V8ActionGuard`).

---

## Workspace & Package Layout

```text
Chromia/
├── Cargo.toml                     # Root workspace (chromia, chromia_manager, chromia_mcp)
├── deny.toml                      # License, advisory, and source enforcement
├── crates/
│   ├── chromia/                   # Core browser engine crate
│   │   └── src/
│   │       ├── page.rs            # Page lifecycle & navigation entrypoints
│   │       ├── page_spa.rs        # SpaWaitOptions: waiting after a navigation
│   │       ├── page_wait.rs       # Waiting for a selector, a function or a quiet network
│   │       ├── v8_deadline.rs     # V8DeadlineWatcher, V8ActionGuard: ends scripts that run too long
│   │       ├── page_eval.rs       # Promise-awaiting JS & native V8 JSON evaluation
│   │       ├── page_locator/      # Stateless Locator, ABA-proof ElementHandle & Σ-Λ actions
│   │       ├── page_extract/      # Zero-eval single-shot batch structured DOM extraction
│   │       ├── page_interact*.rs  # Σ-Λ click/type/scroll/wait_for/hover/press/select_option
│   │       ├── page_files.rs      # Native <input type="file"> FileList injection
│   │       ├── page_frames*.rs    # Unified same-origin & cross-origin iframe targeting
│   │       ├── page_persistence.rs# Persistent profile state + NavBudget
│   │       ├── page_diagnostics.rs# Optional `--features debug` diagnostics & preview
│   │       ├── host/              # Multi-tab EngineHandle / InstanceHandle / InstanceManager
│   │       ├── tab_context/       # Multi-tab BrowserContext (shared cookies/storage/cache)
│   │       ├── profile_store/     # On-disk ProfileConfig + cookies/storage/IndexedDB store
│   │       ├── net/               # BoringSSL TLS, H1/H2/H3, proxy, interceptor, cache, WS, downloads
│   │       ├── js_runtime/        # V8 158 (deno_core 0.415), snapshot, extensions, native webidl/
│   │       ├── event_loop/        # BrowserEventLoop + idle detection + profiling
│   │       ├── workers/           # WebWorker isolate wrapper (plus worker_ext thread isolates)
│   │       ├── dom/               # Arena DOM (NodeId), Shadow DOM, forms, transient :hover state
│   │       ├── html_parser/       # html5ever TreeSink → Arena DOM
│   │       ├── css_{parser,selectors,values,cascade}/ # From-scratch CSS engine
│   │       ├── layout/            # Taffy + BudgetedLayoutTree (64-entry cache & step/time caps)
│   │       ├── canvas/            # Skia-backed Canvas 2D + audio/WebGL fingerprint surfaces
│   │       ├── stealth/           # Chrome 160 primary presets, Bayesian generator, Σ-Λ behavior
│   │       ├── protocol/          # CDP protocol adapter
│   │       └── pool.rs            # Warm single-thread PagePool (`reset_for_reuse`)
│   ├── chromia_manager/           # HTTP REST + WebSocket JSON-RPC control plane (`chromia-manager`)
│   ├── chromia_mcp/               # Model Context Protocol server (`chromia-mcp`, 16 tools)
│   ├── chromia_py/                # Standalone PyO3 abi3-py38 native extension workspace
│   └── chromia_node/              # Standalone napi-rs native addon workspace
├── python/                        # Pure-Python package (`chromia` 0.3.4): sync/async/locator/sugar/Scrapy
├── node/                          # Node.js/TypeScript package (`chromia-browser` 0.3.4) + npm/
└── docs/
    ├── api/openapi.yaml           # Formal OpenAPI 3.1.0 spec (85 paths / 95 operations)
    ├── api/ws-schema.json         # Formal WebSocket JSON-RPC Draft 2020-12 schema (68 methods)
    └── getting-started/, guides/, architecture/, reference/, zh-CN/
```

`crates/chromia_py` and `crates/chromia_node` are excluded from the root Cargo workspace because they compile V8 into standalone `cdylib` artifacts (linking prebuilt V8 158 across macOS, Windows, and Linux `x86_64`/`aarch64`) on their own CI/release workflows.

---

## High-Level Data Flow

```text
  Caller (Rust API / Python SDK / Node.js SDK / chromia-manager REST & WS / chromia-mcp)
                                      │
                                      ▼
                host::InstanceManager / InstanceHandle / TabHandle
                   (per-instance BrowserContext + isolated HttpClient)
                                      │
                                      ▼
                          Page (dedicated V8 Isolate)
          ┌───────────────────────────┼───────────────────────────┐
          ▼                           ▼                           ▼
   net::HttpClient             js_runtime (V8 158)        dom + css_* + layout
   - BoringSSL TLS (JA4)       - Zero-JS native webidl/   - Arena DOM + Shadow DOM
   - H1 / H2 (single-flight)   - Snapshot restore (ON)    - From-scratch CSS 1–4
   - H3 (quinn + h3)           - Same/cross-origin frames - BudgetedLayoutTree
   - Policy → Cache → Net      - Thread-isolated Workers  - Skia Canvas 2D
   - Capture / WS / Downloads  - V8DeadlineWatcher guards
```

---

## External Dependencies (`crates/chromia/Cargo.toml`)

Every crate below is verified directly against `crates/chromia/Cargo.toml` (`0.3.4`):

| Crate | Version | License | Role |
|---|---:|---|---|
| `deno_core` / `deno_error` | `0.415` / `0.7` | MIT | V8 `158.1.0` runtime, `#[op2]` ops, event loop, snapshots |
| `tokio` / `futures-util` | `1.55+` / `0.3` | MIT / Apache-2.0 | Async executor & stream combinators |
| `boring2` / `tokio-boring2` / `boring-sys2` | `4.15` | Apache-2.0 | BoringSSL TLS (`pq-experimental`, `cert-compression`) |
| `http` / `http2` / `httparse` / `bytes` | `1` / `0.5` / `1` / `1` | MIT / Apache-2.0 | HTTP/1.1 & fingerprinted HTTP/2 client stack |
| `quinn` / `h3` / `h3-quinn` / `rustls` | `0.11` / `0.0.8` / `0.0.10` / `0.23` | MIT / Apache-2.0 | QUIC & HTTP/3 transport |
| `tokio-tungstenite` | `0.30` | MIT | WebSocket client (`ws://` / `wss://`) & server support |
| `flate2` (`zlib-rs`) / `brotli` / `zstd` | `1` / `8` / `0.13` | MIT / Apache-2.0 / BSD | Content decoding & byte-pinned PNG compression |
| `html5ever` / `markup5ever` | `0.39` | MIT / Apache-2.0 | WHATWG HTML5 parser |
| `skia-safe` / `png` / `image` | `0.99` / `0.17` / `0.25` | MIT / Apache-2.0 | Canvas 2D rasterization & PNG/JPEG codecs |
| `fontdb` / `rustybuzz` / `swash` | `0.23` / `0.20` / `0.2` | MIT / Apache-2.0 | Font discovery, OpenType shaping, glyph metrics |
| `taffy` | `0.12` | MIT | Flexbox/Grid/Block layout engine (`BudgetedLayoutTree`) |
| `rustfft` | `6` | MIT / Apache-2.0 | Web Audio FFT & deterministic audio fingerprinting |
| `sha1` / `sha2` / `rand` / `rand_chacha` / `rand_distr` | `0.11` / `0.10` / `0.6` | MIT / Apache-2.0 | WebCrypto, deterministic seeds, Σ-Λ motor distributions |
| `serde` / `serde_json` / `serde_yaml_ng` / `url` / `chrono` | `1` / `0.10` / `2` / `0.4` | MIT / Apache-2.0 | Serialization, profiles, URL parsing, timestamps |
| `glow` *(optional `webgl-render`)* | `0.18` | MIT / Apache-2.0 | Optional OSMesa software-GL backend (off by default) |
| `adblock` *(optional `blocker`)* | `0.13` | MPL-2.0 | Optional ad/tracker filter engine (off by default) |

**License hygiene**: Zero GPL/LGPL/AGPL dependencies. The only MPL-2.0 crates permitted in `deny.toml` are `cooked-waker` (unmodified transitive dependency of `deno_core`) and optional `adblock` (`blocker` feature, off by default).

---

## Optional Cargo Features (`crates/chromia`)

- `pointer-compression` (on by default, also in `chromia_manager` and `chromia_mcp`): V8 heaps take about a third less memory, but those of a process share 4 GB (macOS, Linux x64 with glibc). See [configuration](../reference/configuration.md#v8-heap-limits).
- `debug` (off by default): Enables `Page::diagnostics`, bounded console/error history, and in `chromia_manager` unlocks the embedded Debug Web Inspector (`/ui`) and diagnostic/preview routes.
- `blocker` (off by default): Enables the `adblock` filter engine (`net/blocker.rs`).
- `webgl-render` (off by default): Links the `glow` software-GL backend for full WebGL pixel readback.

---

## See Also

- [architecture/networking.md](networking.md) — BoringSSL TLS, HTTP/1.1/2/3, pool coalescing, interception, cache, WebSocket capture, downloads
- [architecture/js-runtime.md](js-runtime.md) — V8 158, Zero-JS native WebIDL, snapshots, weak-slot safety, iframes, MSE
- [architecture/event-loop.md](event-loop.md) — Timers, macrotasks, dynamic SPA script loader, SSE-tolerant `networkidle`, deadline guards
- [architecture/workers.md](workers.md) — Thread-isolated `Worker`/`SharedWorker`, `ServiceWorker`, `BroadcastChannel`, `BlobRegistry`
- [architecture/memory.md](memory.md) — RSS benchmarks, `PagePool`, bounded rings, `SubresourceCache`, `BudgetedLayoutTree`
- [api/openapi.yaml](../api/openapi.yaml) & [api/ws-schema.json](../api/ws-schema.json) — Control-plane REST & WebSocket JSON-RPC specifications
