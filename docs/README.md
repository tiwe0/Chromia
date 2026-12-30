# Chromia Documentation (`0.2.1`)

> **Language**: English | [简体中文](zh-CN/README.md)

Welcome to the Chromia documentation hub — a Rust-native stealth headless
browser engine (Rust 2024, MSRV 1.91, V8 158 / `deno_core` 0.415, BoringSSL 4.15,
Zero-JS 100% native WebIDL) with Python, Node.js, REST/WebSocket, MCP, and CDP
interfaces.

> **Repository:** [`tiwe0/Chromia`](https://github.com/tiwe0/Chromia) ·
> **License:** [MITNC-1.1](../LICENSE) (`LicenseRef-MITNC-1.1`, source-available;
> upstream notices in [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md))

---

## Getting Started (SDKs & Control Planes)

| Target | Install / Entry | Guide |
|---|---|---|
| **Python (`chromia`)** | `pip install chromia` (`0.2.1` on PyPI, Python 3.8+) | [getting-started-python.md](getting-started-python.md) · [python/README.md](../python/README.md) |
| **Node.js (`chromia-browser`)** | `npm install chromia-browser` (`0.2.1` on npm, Node ≥ 18) | [getting-started-node.md](getting-started-node.md) · [node/README.md](../node/README.md) |
| **Rust (`chromia`)** | Single engine crate (`crates/chromia`) | [getting-started-rust.md](getting-started-rust.md) |
| **Control Plane (`chromia-server`)** | Multi-tenant REST + WebSocket JSON-RPC + `--features debug` `/ui` | [crates/chromia_server/README.md](../crates/chromia_server/README.md) |
| **MCP Server (`chromia-mcp`)** | AI agent / LLM tool server | [crates/chromia_mcp/README.md](../crates/chromia_mcp/README.md) |
| **LLM Context Index** | Concise machine-readable project index | [llms.txt](../llms.txt) |

---

## Practical Guides

| Guide | Topics Covered |
|---|---|
| [guides/PROFILES.md](guides/PROFILES.md) | Chrome 160 / Firefox 135 / Safari 18 presets, Bayesian generator, `FsProfileStore`, multi-tab browser contexts, proxies & `NO_PROXY`, GeoIP alignment |
| [guides/INTERACTIONS_AND_IFRAMES.md](guides/INTERACTIONS_AND_IFRAMES.md) | Multi-tab `BrowserContext`, Σ-Λ humanized `click`/`type`/`scroll`/`wait_for`/`hover`/`press`/`select_option`, unified same-origin & cross-origin `<iframe>` targeting |
| [guides/NETWORK_AND_FILES.md](guides/NETWORK_AND_FILES.md) | HTTP capture/blocking/mocking/`APIRequestContext`, per-instance cross-tab `SubresourceCache`, WebSocket bypass capture, `<input type="file">` uploads & `DownloadInterceptor` |
| [guides/CHALLENGES.md](guides/CHALLENGES.md) | `ChallengeVerdict`, live-DOM thin-shell calibration, honest scope, pluggable `ChallengeSolver` trait |
| [guides/CDP.md](guides/CDP.md) | Drop-in `CdpServer` for Puppeteer/Playwright and choosing between CDP, native SDKs, and `chromia-server` |
| [guides/DEBUGGING.md](guides/DEBUGGING.md) | `--features debug` Web Inspector `/ui`, `/diagnostics` & `/preview`, `CHROMIA_DEBUG_NAV`, CLI probes, typed error codes |
| [guides/STEALTH_FAQ.md](guides/STEALTH_FAQ.md) | Zero-JS native WebIDL vs patched Chromium, honest capabilities & boundaries |

---

## Configuration, Stealth & Benchmarks

- [CONFIGURATION.md](CONFIGURATION.md) — Environment variables (`CHROMIA_NAV_BUDGET_MS`, `CHROMIA_HOST_BUDGET_MS`, `CHROMIA_HEAP_MAX_MB`, `CHROMIA_PROXY`, trace/profiling flags)
- [STEALTH.md](STEALTH.md) — Full `StealthProfile` field reference, Bayesian generator, proxy isolation, Σ-Λ behavior model, and `validate()` rules
- [BENCHMARK.md](BENCHMARK.md) — 126-site anti-bot corpus methodology & historical cleanroom results, per-instance cross-tab `SubresourceCache` specs, reproducibility

---

## Machine-Readable API Specifications

- **OpenAPI 3.1.0 (REST Control Plane):**
  - Entrypoint: [openapi.yaml](openapi.yaml)
  - Split path & schema files: [openapi-paths-tabs.yaml](openapi-paths-tabs.yaml), [openapi-schemas.yaml](openapi-schemas.yaml), [openapi-schemas-extended.yaml](openapi-schemas-extended.yaml)
- **WebSocket JSON-RPC 2.0 Schema (Draft 2020-12):**
  - Entrypoint: [ws-schema.json](ws-schema.json)
  - Shared definitions: [ws-schema-defs.json](ws-schema-defs.json)
- **Protocol Reference:** [PROTOCOL.md](PROTOCOL.md) (CDP + Chromia Control Plane)

---

## Engine Architecture & Subsystem Internals

| Subsystem | Reference |
|---|---|
| **Overview & Workspace** | [ARCHITECTURE.md](ARCHITECTURE.md) |
| **Networking & TLS** | [NETWORKING.md](NETWORKING.md) |
| **JS Runtime & Native WebIDL** | [JS_RUNTIME.md](JS_RUNTIME.md) |
| **Event Loop & SPA Loader** | [EVENT_LOOP.md](EVENT_LOOP.md) |
| **Workers & Channels** | [WORKERS.md](WORKERS.md) |
| **Memory, Pools & Rings** | [MEMORY.md](MEMORY.md) |
| **DOM Arena & Forms** | [DOM.md](DOM.md) |
| **CSS Pipeline** | [CSS_PARSER.md](CSS_PARSER.md) · [CSS_SELECTORS.md](CSS_SELECTORS.md) · [CSS_VALUES.md](CSS_VALUES.md) · [CSS_CASCADE.md](CSS_CASCADE.md) |
| **Layout (`BudgetedLayoutTree`)** | [LAYOUT.md](LAYOUT.md) |
| **Canvas 2D & WebGL** | [CANVAS.md](CANVAS.md) |

---

## Project Governance & Releases

- [README.md](../README.md) · [README.zh-CN.md](../README.zh-CN.md) — Project overview (English & Simplified Chinese)
- [CHANGELOG.md](../CHANGELOG.md) — Release history (`0.2.1`, `0.2.0`, `0.1.x`)
- [SCOPE.md](../SCOPE.md) — Intended use and explicit non-goals
- [CONTRIBUTING.md](../CONTRIBUTING.md) — Contributor workflow, DCO sign-off, and local verification
- [SECURITY.md](../SECURITY.md) — Vulnerability reporting policy
