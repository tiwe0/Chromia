# Chromia Documentation (`0.3.4`)

> **Language**: English | [简体中文](zh-CN/README.md)

Welcome to the Chromia documentation hub — a Rust-native stealth headless
browser engine (Rust 2024, MSRV 1.91, V8 158 / `deno_core` 0.415, BoringSSL 4.15,
Zero-JS 100% native WebIDL) with Python, Node.js, REST/WebSocket, MCP, and CDP
interfaces.

> **Repository:** [`tiwe0/Chromia`](https://github.com/tiwe0/Chromia) ·
> **License:** [AGPL-3.0-or-later](../LICENSE) / [Commercial OEM License](../COMMERCIAL_LICENSE.md)
> (upstream notices in [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md))

## Directory Structure

```text
docs/
├── getting-started/    # Quickstart guides by SDK (python, node, rust)
├── guides/             # Practical workflows (profiles, interactions, network/files, challenges, cdp, debugging, stealth-faq)
├── architecture/       # Engine internals (overview, networking, js-runtime, event-loop, workers, memory, dom, layout, canvas, css/)
├── reference/          # Reference specs & benchmarks (configuration, stealth, protocol, performance, benchmark)
├── api/                # Machine-readable OpenAPI 3.1 & WebSocket JSON-RPC 2.0 schemas (shared)
└── zh-CN/              # Exact 1:1 Simplified Chinese mirror
```

---

## Getting Started (SDKs & Control Planes)

| Target | Install / Entry | Guide |
|---|---|---|
| **Python (`chromia`)** | `pip install chromia` (`0.3.4` on PyPI, Python 3.8+) | [getting-started/python.md](getting-started/python.md) · [python/README.md](../python/README.md) |
| **Node.js (`chromia-browser`)** | `npm install chromia-browser` (`0.3.4` on npm, Node ≥ 18) | [getting-started/node.md](getting-started/node.md) · [node/README.md](../node/README.md) |
| **Rust (`chromia`)** | Single engine crate (`crates/chromia`) | [getting-started/rust.md](getting-started/rust.md) |
| **Control Plane (`chromia-manager`)** | Multi-tenant REST + WebSocket JSON-RPC + `--features debug` `/ui` | [crates/chromia_manager/README.md](../crates/chromia_manager/README.md) |
| **MCP Server (`chromia-mcp`)** | AI agent / LLM tool server | [crates/chromia_mcp/README.md](../crates/chromia_mcp/README.md) |
| **LLM Context Index** | Concise machine-readable project index | [llms.txt](../llms.txt) |

---

## Practical Guides

| Guide | Topics Covered |
|---|---|
| [guides/profiles.md](guides/profiles.md) | Chrome 160 / Firefox 135 / Safari 18 presets, Bayesian generator, `FsProfileStore`, multi-tab browser contexts, proxies & `NO_PROXY`, GeoIP alignment |
| [guides/interactions-and-iframes.md](guides/interactions-and-iframes.md) | Multi-tab `BrowserContext`, native V8 `evaluate_json`, fluent `Locator` & ABA-proof `ElementHandle`, zero-eval batch `extract`, Σ-Λ interactions, and unified same-origin & cross-origin `<iframe>` targeting |
| [guides/network-and-files.md](guides/network-and-files.md) | HTTP capture/blocking/mocking/`APIRequestContext`, per-instance cross-tab `SubresourceCache`, WebSocket bypass capture, `<input type="file">` uploads & `DownloadInterceptor` |
| [guides/challenges.md](guides/challenges.md) | `ChallengeVerdict`, live-DOM thin-shell calibration, honest scope, pluggable `ChallengeSolver` trait |
| [guides/cdp.md](guides/cdp.md) | Drop-in `CdpServer` for Puppeteer/Playwright and choosing between CDP, native SDKs, and `chromia-manager` |
| [guides/debugging.md](guides/debugging.md) | `--features debug` Web Inspector `/ui`, `/diagnostics` & `/preview`, `CHROMIA_DEBUG_NAV`, CLI probes, typed error codes |
| [guides/stealth-faq.md](guides/stealth-faq.md) | Zero-JS native WebIDL vs patched Chromium, honest capabilities & boundaries |

---

## Configuration, Stealth & Benchmarks

- [reference/configuration.md](reference/configuration.md) — Environment variables (`CHROMIA_NAV_BUDGET_MS`, `CHROMIA_HOST_BUDGET_MS`, `CHROMIA_HEAP_MAX_MB`, `CHROMIA_PROXY`, trace/profiling flags)
- [reference/stealth.md](reference/stealth.md) — Full `StealthProfile` field reference, Bayesian generator, proxy isolation, Σ-Λ behavior model, and `validate()` rules
- [reference/performance.md](reference/performance.md) — Memory, CPU time and speed compared with Chrome, Lightpanda and Obscura
- [reference/benchmark.md](reference/benchmark.md) — 126-site anti-bot corpus methodology & historical cleanroom results, per-instance cross-tab `SubresourceCache` specs, reproducibility

---

## Machine-Readable API Specifications

- **OpenAPI 3.1.0 (REST Control Plane — 85 paths / 95 operations):**
  - Entrypoint: [api/openapi.yaml](api/openapi.yaml)
  - Split path & schema files: [api/openapi-paths-tabs.yaml](api/openapi-paths-tabs.yaml), [api/openapi-paths-locator.yaml](api/openapi-paths-locator.yaml), [api/openapi-schemas.yaml](api/openapi-schemas.yaml), [api/openapi-schemas-extended.yaml](api/openapi-schemas-extended.yaml), [api/openapi-schemas-locator.yaml](api/openapi-schemas-locator.yaml)
- **WebSocket JSON-RPC 2.0 Schema (Draft 2020-12 — 68 methods):**
  - Entrypoint: [api/ws-schema.json](api/ws-schema.json)
  - Shared definitions & locator/extract specs: [api/ws-schema-defs.json](api/ws-schema-defs.json), [api/ws-schema-locator.json](api/ws-schema-locator.json)
- **Protocol Reference:** [reference/protocol.md](reference/protocol.md) (CDP + Chromia Control Plane)

---

## Engine Architecture & Subsystem Internals

| Subsystem | Reference |
|---|---|
| **Overview & Workspace** | [architecture/overview.md](architecture/overview.md) |
| **Networking & TLS** | [architecture/networking.md](architecture/networking.md) |
| **JS Runtime & Native WebIDL** | [architecture/js-runtime.md](architecture/js-runtime.md) |
| **Event Loop & SPA Loader** | [architecture/event-loop.md](architecture/event-loop.md) |
| **Workers & Channels** | [architecture/workers.md](architecture/workers.md) |
| **Memory, Pools & Rings** | [architecture/memory.md](architecture/memory.md) |
| **DOM Arena & Forms** | [architecture/dom.md](architecture/dom.md) |
| **CSS Pipeline** | [architecture/css/parser.md](architecture/css/parser.md) · [architecture/css/selectors.md](architecture/css/selectors.md) · [architecture/css/values.md](architecture/css/values.md) · [architecture/css/cascade.md](architecture/css/cascade.md) |
| **Layout (`BudgetedLayoutTree`)** | [architecture/layout.md](architecture/layout.md) |
| **Canvas 2D & WebGL** | [architecture/canvas.md](architecture/canvas.md) |

---

## Project Governance & Releases

- [README.md](../README.md) · [README.zh-CN.md](../README.zh-CN.md) — Project overview (English & Simplified Chinese)
- [CHANGELOG.md](../CHANGELOG.md) — Release history (`0.3.4`, `0.3.3`, `0.3.2`, `0.3.1`, `0.3.0`, `0.2.2`, `0.2.1`, `0.2.0`, `0.1.x`)
- [SCOPE.md](../SCOPE.md) — Intended use and explicit non-goals
- [CONTRIBUTING.md](../CONTRIBUTING.md) — Contributor workflow, DCO sign-off, and local verification
- [SECURITY.md](../SECURITY.md) — Vulnerability reporting policy
