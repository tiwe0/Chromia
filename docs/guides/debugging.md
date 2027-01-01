# Guide: Debugging Renders, Diagnostics & Error Codes

> **Language**: English | [简体中文](../zh-CN/guides/debugging.md)

When a page returns thin, empty, timed-out, or blocked, use Chromia's opt-in
debug tools and CLI probes to isolate whether the issue is transport/TLS, SPA
hydration, script exceptions, or anti-bot scoring.

## 1. Zero-Stderr Production Policy

Default production builds of `chromia` and `chromia-manager` are designed for
**zero noisy stderr output** and **zero leaked JS globals**:

- Script errors, `fetch()` / `XMLHttpRequest` traces, and `document.cookie`
  writes are recorded inside pure-Rust `InternalPageState` (`OpState`), never
  on `window` / `globalThis`.
- Verbose runtime diagnostics are **opt-in** via environment variables (see
  [reference/configuration.md](../reference/configuration.md)) or the compile-time `--features debug`
  feature flag.

## 2. Embedded Debug Web Inspector (`--features debug` `/ui`)

Compile `chromia-manager` with `--features debug` to enable the embedded Debug
Web Inspector UI and structured diagnostics endpoints (compiled out of default
production binaries with zero overhead):

```bash
cargo run --release -p chromia_manager --features debug -- --bind 127.0.0.1:8787
# Open http://127.0.0.1:8787/ui in your local browser
```

Debug-gated routes (`crates/chromia_manager/src/routes/debug.rs` and `debug_ui/`):

- `GET /ui` (and `/ui/assets/{file}`): embedded static Web Inspector UI (CSP-hardened, zero disk reads).
- `GET /api/v1/instances/{id}/diagnostics?max_boxes=250` (and `/tabs/{tab_id}/diagnostics`): returns `DiagnosticsSnapshot` containing `url`, `title`, `ready_state`, `verdict`, `is_challenge`, `console_logs`, `script_errors`, `fetch_log`, `cookie_writes`, `dom_stats`, `viewport`, and bounded `layout_boxes` (capped at `MAX_LAYOUT_BOXES = 500`; proxy credentials are scrubbed automatically).
- `GET /api/v1/instances/{id}/preview` (and `/tabs/{tab_id}/preview`): returns sanitized HTML (`sandbox_html`) plus `base_href` for live preview rendering.

In Rust, call `page.diagnostics(max_boxes)` (under `chromia`'s `debug` feature)
to collect the same `DiagnosticsSnapshot` directly from a `Page`.

## 3. Environment Trace Flags (`CHROMIA_DEBUG_NAV`, …)

Set trace env vars only during triage (full reference in
[reference/configuration.md](../reference/configuration.md)):

| Variable | What it logs |
|---|---|
| `CHROMIA_DEBUG_NAV=1` | Request dispatch, budget/watcher events, challenge-poll and cookie-delta retries, challenge detection |
| `CHROMIA_DEBUG_REDIRECTS=1` | Hop-by-hop HTTP redirect resolution |
| `CHROMIA_DEBUG_CHILD_REALM=1` | Same-origin / child `<iframe>` realm execution diagnostics |
| `CHROMIA_COOKIE_TRACE=1` | Cookie jar read/write trace |
| `CHROMIA_CHALLENGE_TRACE=1` / `CHROMIA_SECCPT_TRACE=1` | Interstitial and Akamai `sec-cpt` PoW loop tracing |
| `CHROMIA_BUILD_PROFILE=1` / `CHROMIA_WARM_PROFILE=1` / `CHROMIA_EVENT_LOOP_PROFILE=1` | Wall-clock timing breakdowns |

## 4. Bundled CLI Probe Examples (`crates/chromia/examples/`)

| Example | Purpose |
|---|---|
| `thin_probe` | Navigates via `Page::navigate` and dumps mount-point child counts, `document.readyState`, pending-resource hints, and `document.body` tail (`PROBE_JS`, `DUMP_BODY`) |
| `fetch_probe` | Raw BoringSSL TLS + HTTP/2 fetch without JS — separates transport/TLS issues from DOM/V8 render issues |
| `parse_probe` | Parse-only (no JS) — isolates HTML/DOM parsing behavior |
| `ja4_capture` | Prints the emitted BoringSSL TLS JA4 fingerprint |
| `canvas_fp_probe` | Measures deterministic Canvas 2D output length and FNV-1a hash |
| `nav_timed` | Per-phase navigation timing (fetch / bootstrap / event-loop drain) |
| `classify_stdin` | Pipes HTML into `chromia::engine_classify` and prints the verdict |
| `sweep_metrics` | Runs a JSON corpus and outputs per-site `(tag, len, ms, rss)` |

```bash
# Separate transport from rendering:
cargo run --release -p chromia --example fetch_probe -- https://example.com

# Inspect a thin SPA render:
CHROMIA_DEBUG_NAV=1 PROBE_JS='document.querySelectorAll("*").length' \
  cargo run --release -p chromia --example thin_probe -- https://example.com chrome_160_macos
```

## 5. In-Code Introspection (Rust)

```rust
let mut page = chromia::Page::navigate(url, profile, 5).await?;
page.consume_and_print_logs(); // print captured console.log/warn/error
println!("verdict : {}", page.challenge_verdict().as_str());
println!("ready   : {}", page.evaluate("document.readyState")?);
```

## 6. Typed Error Codes (`HostError`, REST, Python & Node SDKs)

| Rust `HostError` | REST Status & `code` | Python Exception | Node.js `err.code` | Meaning |
|---|---|---|---|---|
| `Timeout` | `504` `navigation_timeout` | `NavigationTimeoutError` | `ERR_CHROMIA_NAVIGATION_TIMEOUT` | Page navigation or SPA readiness wait exceeded deadline |
| `EvaluateTimeout` | `504` `evaluate_timeout` | `EvaluateTimeoutError` | `ERR_CHROMIA_EVALUATE_TIMEOUT` | `evaluate` / `evaluate_json` / `await_promise` exceeded deadline (`V8DeadlineWatcher`) |
| `WaitTimeout` | `504` `wait_timeout` | `WaitTimeoutError` | `ERR_CHROMIA_WAIT_TIMEOUT` | `wait_for`, `locator_wait_for`, `wait_for_response`, `wait_for_ws_frame`, or `wait_for_download` timed out |
| `ElementNotFound` / `Locator(NotFound)` | `404` `element_not_found` | `ElementNotFoundError` | `ERR_CHROMIA_ELEMENT_NOT_FOUND` | Selector or locator did not match any visible/targetable element |
| `Locator(StrictModeViolation)` | `409` `strict_mode_violation` | `StrictModeError` | `ERR_CHROMIA_STRICT_MODE_VIOLATION` | Strict-mode `LocatorQuery` matched more than one element |
| `Locator(StaleElement)` | `409` `stale_element` | `StaleElementError` | `ERR_CHROMIA_STALE_ELEMENT` | `ElementHandle` was detached, recycled (ABA), or invalidated by reload/navigation |
| `FrameNotFound` | `404` `frame_not_found` | `FrameNotFoundError` | `ERR_CHROMIA_FRAME_NOT_FOUND` | `FrameTarget` matched zero or ambiguous `<iframe>` targets |
| `TabNotFound` | `404` `tab_not_found` | `TabNotFoundError` | `ERR_CHROMIA_TAB_NOT_FOUND` | Tab ID does not exist or was closed |
| `InvalidConfig` / `Locator(Invalid*)` / `Extract(Invalid*\|LimitExceeded\|MissingAttribute)` | `400` `invalid_config` | `ValueError` (`Locator`/`Extract`) / `ChromiaError` (`InvalidConfig`) | `ERR_CHROMIA_INVALID_CONFIG` | Invalid selector, extract spec, locator query/options, or limit cap exceeded |
| `GeoProbe` | `502` `geo_probe_failed` | `ChromiaError` | `ERR_CHROMIA_ENGINE` | Exit-IP geolocation probe failed during launch calibration |

See [guides/challenges.md](challenges.md) for interpreting `ChallengeVerdict` tags
and [reference/benchmark.md](../reference/benchmark.md) for strict (`≥ 15 KB`) vs loose scoring.
