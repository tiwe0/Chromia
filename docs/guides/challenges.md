# Guide: Challenge Verdicts & Pluggable Solvers

> **Language**: English | [简体中文](../zh-CN/guides/challenges.md)

Anti-bot endpoints frequently return HTTP `200 OK` with an interstitial or
challenge body, so HTTP status codes do not tell you whether a page rendered
real content. Chromia classifies every render honestly and exposes a pluggable
`ChallengeSolver` trait for embedders.

## 1. Honest Verdicts (`ChallengeVerdict`)

```rust
use chromia::{ChallengeVerdict, Page, stealth::presets};

let mut page = Page::navigate("https://example.com", presets::chrome_160_macos(), 5).await?;
let verdict = page.challenge_verdict();
println!("{} (challenge={})", verdict.as_str(), verdict.is_challenge());
```

| Verdict | `as_str()` | `is_challenge()` | Meaning |
|---|---|:--:|---|
| `Pass` | `"pass"` | no | Real content rendered, no challenge markers |
| `ThinShell` | `"thin-shell"` | no | Rendered, but body is below real-content floor (SPA pre-hydration stub) |
| `RenderIncomplete` | `"render-incomplete"` | no | No challenge markers, thin or empty body (redirect/blank shell) |
| `EdgeBlock` | `"edge-block"` | **yes** | Challenge marker + small body — edge deny/interstitial before JS ran |
| `SensorFail` | `"sensor-fail"` | **yes** | Challenge marker + large body — vendor telemetry scored the run as bot |
| `ChallengeIncomplete` | `"challenge-incomplete"` | **yes** | Challenge structurally present but never cleared |

### Thin-Shell Calibration (`crates/chromia/src/page_verdict.rs`)

Raw HTML classification (`chromia::engine_classify(&html)`) uses static body
length and marker heuristics, which would misclassify genuine short static pages
like `https://example.com` as `ThinShell` or `RenderIncomplete`.

`Page::challenge_verdict()` refines `ThinShell` / `RenderIncomplete` using live
DOM arena structure and runtime health signals before returning:

- **Requires clean runtime state:** `pending_scripts == 0`, zero recorded script
  errors (`script_errors_snapshot().is_empty()`), and JS isolate not terminated.
- **Rejects SPA stubs and JS gates:** refuses promotion if any `<noscript>`
  contains JS-required copy, if an empty SPA mount (`#root`, `#app`, `#__next`,
  `#__nuxt`, `#svelte`, `data-reactroot`, `data-v-app`, `ng-app`) is present, or
  if visible text contains stub copy (`"loading..."`, `"unsupported browser"`).
- **Requires visible semantic content:** visible text (excluding `<script>`,
  `<style>`, `<noscript>`, `<template>`, and `display: none` / `hidden` nodes)
  inside semantic tags (`h1`–`h6`, `p`, `article`, `main`, `section`, `pre`,
  `table`, `ul`/`ol`, `blockquote`, `dl`, `form`) with `≥ 15` non-whitespace
  chars when `script_count == 0` (or `≥ 40` chars with prose body + heading /
  `≥ 80` chars when scripts exist).

Anti-bot verdicts (`EdgeBlock`, `SensorFail`, `ChallengeIncomplete`) are **never**
promoted by thin-shell calibration.

## 2. Honest Scope (No Per-Vendor Bypass Code)

Chromia renders through many protected sites purely from its from-scratch
BoringSSL TLS, coherent fingerprint, and V8 158 stack. The public repository
ships **zero per-vendor bypass code**: `Page::navigate` registers an empty
solver slice, so hard interactive or proof-of-work challenges that do not
self-clear surface as `ChallengeIncomplete` (see [../../SCOPE.md](../../SCOPE.md)
and [reference/benchmark.md](../reference/benchmark.md)).

## 3. Extension Point: `ChallengeSolver`

Embedders can register custom solvers in their own crate without forking the
engine (`crates/chromia/src/challenge.rs`):

```rust
use std::sync::Arc;
use chromia::{ChallengeKind, ChallengeSolver, Page, SolveOutcome, net};

struct MySolver;

#[async_trait::async_trait(?Send)]
impl ChallengeSolver for MySolver {
    fn name(&self) -> &'static str { "my-vendor" }

    // Optional: observe every response / inject headers on outgoing requests.
    async fn observe_response(&self, _host: &str, _resp: &net::Response) {}
    fn prepare_request(&self, _host: &str, _headers: &mut Vec<(String, String)>) {}

    // Pure detection over (response, html); cheap, no I/O.
    fn detect(&self, _resp: &net::Response, html: &str) -> Option<ChallengeKind> {
        html.contains("my_marker").then(|| ChallengeKind::new("my-vendor", "type-a"))
    }

    // Drive resolution using live Page + HttpClient; return SolveOutcome.
    async fn solve(
        &self,
        _page: &mut Page,
        _client: &net::HttpClient,
        _kind: ChallengeKind,
    ) -> SolveOutcome {
        SolveOutcome::Solved
    }
}

let solvers: Arc<[Arc<dyn ChallengeSolver>]> = Arc::from(vec![Arc::new(MySolver) as _]);
let mut page = Page::navigate_with_solvers(url, profile, 5, solvers).await?;
```

`ChallengeSolver` must be `Send + Sync` (shared via `Arc` across the runtime),
while its async methods are `?Send` because they run on the engine's
single-threaded `LocalSet`.

`SolveOutcome` variants:
- `NotApplicable` — not this vendor; engine tries the next registered solver.
- `InProgress` — side effects applied; continue outer navigation retry loop.
- `Solved` — clearance acquired; engine refetches the target URL.
- `Unsolvable` — stop retrying and surface `ChallengeIncomplete`.
