# Guide: Stealth FAQ — What's Native, What's Not

> **Language**: English | [简体中文](../zh-CN/guides/stealth-faq.md)

Chromia's core thesis is that a browser identity is most convincing when it is
**native** to a purpose-built Rust engine rather than patched onto Chromium or
Firefox. This FAQ states the honest technical boundary of `0.2.1`.

## Why native Rust/V8 instead of patched Chrome or Firefox?

- **Chrome + CDP (Puppeteer / Playwright / stealth plugins):** You are constantly
  hiding automation hooks built into a controllable browser (`navigator.webdriver`,
  `cdc_*` properties, `Runtime.enable` side effects, CDP WebSocket timing).
  Chromia does not embed Chromium and requires no CDP driver.
- **Zero-JS 100% native WebIDL (`0` `.js` files under `crates/chromia/src/`):**
  Every browser API is bound directly in Rust/V8 with native `Function.prototype.toString`
  formatting and **zero leaked globals** (no `window.__scriptErrors`, no
  `window.__cookieWrites`, no `Symbol.for(...)` hooks). Internal telemetry lives
  exclusively in pure-Rust `OpState`.
- **Single-source coherence:** BoringSSL TLS/JA4, HTTP/2 `SETTINGS`/pseudo-headers,
  `Sec-CH-UA` Client Hints, `navigator`, WebGL, Canvas 2D, and Σ-Λ behavioral
  events all derive from one validated `StealthProfile`.

## What is real in `0.2.1`?

- **TLS & HTTP/2:** Custom BoringSSL (`boring2` 4.15, including `pq-experimental`
  X25519+MLKEM768 and certificate compression) + wire-exact HTTP/2 (`http2` 0.5)
  matching Chrome 147–160, Firefox 135, and iOS Safari 18, with single-flight H2
  coalescing.
- **JavaScript & WASM:** Full V8 158 (`deno_core` 0.415) with JIT, ES2024+,
  WebAssembly, `Worker`/`SharedWorker`/`ServiceWorker`/`BroadcastChannel`,
  W3C MSE (`MediaSource`/`SourceBuffer`), and unified same/cross-origin `<iframe>` realms.
- **HTML, CSS & Layout:** `html5ever`, from-scratch CSS parser/selectors/values/cascade,
  and `BudgetedLayoutTree` over `taffy` 0.12 (with real `:hover` state).
- **Canvas 2D:** Real rasterization via **`skia-safe` 0.99** (with `rustybuzz` /
  `fontdb` text shaping and deterministic per-profile noise seeds) — not a stub.
- **Behavioral inputs:** Native Rust Σ-Λ mouse kinematics, CMU+Buffalo bigram
  keystroke timings, and `isTrusted === true` events (`click`, `type_text`,
  `scroll`, `hover`, `press`, `select_option`).

## What is *not* implemented (honest boundaries)

- **WebGL rendering is off by default:** By default WebGL answers parameter,
  extension, and shader-precision queries from the profile's `GpuProfile` catalog
  without a GPU raster pipeline. An optional `webgl-render` Cargo feature (`glow`,
  `crates/chromia/src/canvas/webgl_render.rs`) exists for offscreen rendering,
  but sites gating on complex real-GPU shaders remain a known boundary.
- **HTTP/3 is off by default on presets (`allow_http3: false`):** `quinn` + `h3`
  are wired in, but vanilla `quinn-proto` emits randomized QUIC transport
  parameters that stand out more than falling back cleanly to HTTP/2.
- **No audio output playback:** `AudioContext` / `OfflineAudioContext` implement
  deterministic fingerprint processing, not real speaker output.
- **No per-vendor bypass code:** Hard interactive challenges (Kasada; DataDome
  interactive Device-Check) are intentionally out of scope — see
  [guides/challenges.md](challenges.md) and [../../SCOPE.md](../../SCOPE.md).
- **No full pixel screenshot compositor:** Chromia is designed for DOM/text,
  network capture, structured APIs, and Canvas 2D extraction rather than full
  composited browser screenshots (use `--features debug` `/preview` for HTML
  inspection).
- **Service Workers** are in-memory per session (not persisted to disk).

## Why coherence matters more than any single tweak

Improving one axis in isolation can *hurt*. When an earlier Firefox profile
combined a Firefox UA with a Chrome TLS handshake, one Akamai tenant waved it
through due to low classifier confidence; aligning it to a genuine Firefox NSS
ClientHello made that single site stricter while improving global consistency.
Optimize the **whole identity** and route across presets ([guides/profiles.md](profiles.md)).

## Licensing note (`AGPL-3.0-or-later` / Commercial OEM)

Chromia is dual-licensed under **GNU AGPL v3.0 or later** (`AGPL-3.0-or-later`,
see [../../LICENSE](../../LICENSE)) and a **Commercial / OEM License** (see
[../../COMMERCIAL_LICENSE.md](../../COMMERCIAL_LICENSE.md)), with upstream
`browser_oxide` MIT/Apache-2.0 notices preserved verbatim in
[../../THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md). Third-party crate
dependencies remain strictly permissive (enforced in CI via `deny.toml`).

## Practical tips

- **Space same-IP, same-vendor requests** to avoid token-clustering false blocks.
- **Use cold `Page::navigate` for protected sites**; warm `PagePool` skips the
  challenge-follow loop (ideal for benign high-throughput pages, wrong for WAF walls).
- **Trust `challenge_verdict()`, not HTTP `200`** — see [guides/challenges.md](challenges.md).
