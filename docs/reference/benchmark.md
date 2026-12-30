# Benchmark — Anti-Bot Corpus Rendering & Subresource Caching

> **Language**: English | [简体中文](../zh-CN/reference/benchmark.md)

Chromia is evaluated on two axes: (1) a **126-site anti-bot corpus** of
commercially-protected pages (Cloudflare, Akamai, DataDome, PerimeterX, Kasada,
Shape/F5, AWS WAF, …) scored by the engine's own `chromia::engine_classify`, and
(2) **per-instance cross-tab subresource caching** (`SubresourceCache`).

**All numbers below come from the vendor-stripped open-source engine — zero
per-vendor bypass code is shipped in this repository** (see [SCOPE.md](../../SCOPE.md)
and [guides/challenges.md](../guides/challenges.md)).

## 1. Anti-Bot Corpus Scoring Methodology

Two gates exist and disagree by ~4 sites. Headline numbers always use the
**strict** gate:

- **Strict — `≥ 15 KB` of real rendered content.** Matches `ChallengeVerdict::Pass`
  in the audit harness and rejects unhydrated SPA shells.
- **Loose — `L3-RENDERED` tag alone (any size).** Over-counts ~10–15 CSR SPA
  bootstraps that ship a 2–13 KB shell to any HTTP client (for example `duolingo`
  returns a 13.5 KB shell and is **not** a pass).

Note: `Page::challenge_verdict()` in `0.2.1` additionally calibrates genuine
short static pages (like `example.com`) using live DOM + runtime signals
(`crates/chromia/src/page_verdict.rs`), while the corpus sweep script continues
to report raw `len >= 15000` for historical comparability. A genuinely tiny page
such as `areyouheadless.com` (3.6 KB full render) is a strict-gate false
negative, not a block.

## 2. Historical 126-Site Cleanroom Run (2026-06-05, `deno_core 0.403` / V8 149)

Release build, same machine, same IP, same hour. Profile names in this table
record the exact emitted identities during that 2026-06-05 sweep; `0.2.1` ships
**Chrome 160** primary presets (`chrome_160_*`, `pixel_9_pro_chrome_160`) on
**`deno_core 0.415` / V8 158** while retaining legacy `chrome_148_*` aliases.

| Profile (2026-06-05 run) | Rendered / 126 (`≥ 15 KB`) | Loose `L3` tag |
|---|--:|--:|
| `chrome_148_macos` | **115** | 119 |
| `firefox_135_macos` | **113** | 117 |
| `pixel_9_pro_chrome_148` | **114** | 117 |
| `iphone_15_pro_safari_18` | **118** | 121 |
| **Best-of-4 routed** | **119** | 122 |

"Routed" means selecting the best profile per domain, which production pipelines
do naturally (the `≥ 15 KB` routed union covered **119/126**).

### Hard residual (6 sites on that run)

| Site | Protection | Observed reason |
|---|---|---|
| `canadagoose.com` | Kasada | No OSS tool publicly passes Kasada from scratch (challenge times out) |
| `hyatt.com` | Kasada | Same |
| `realtor.com` | Kasada | `ScriptChallenge-CHL` interstitial across all profiles |
| `etsy.com` | DataDome | Interactive Device-Check / human gate (out of scope) |
| `duolingo.com` | CSR SPA | ~13.5 KB shell; full client hydration not reached |
| `wildberries.ru` | WBAAS | Intermittent ~1.8 KB interstitial on that run |

Profile-split / flaky Akamai notes from the same sweep:

- **`adidas.com`** passed via routing (`chrome` rendered the full 1.52 MB
  storefront; other profiles hit the 2.5 KB Akamai interstitial on a bad roll).
- **`homedepot.com`** passed via routing on a workable Akamai **sec-cpt** roll
  (~1.1 MB after ~131 s in-VM SHA-256 PoW within the default 140 s
  `CHROMIA_SECCPT_BUDGET_MS` budget; give per-site wall-clock ≥ 200 s when
  reproducing). Both `adidas` and `homedepot` are ±risk-roll; routed **118–119**
  is the central tendency, not a guaranteed per-run number.

### Historical engine note (`deno_core 0.403` migration)

Two regressions caught and fixed during the V8/deno_core migration remain
baked into `0.2.1`: (1) `op_fetch` and `op_timer_sleep` use `async(deferred)`
rather than `async(lazy)` to preserve async-settle cadence; (2)
`performance.memory` is quantized to 100 KB and stable per page; (3)
`document.currentScript` resolves absolute `.src` URLs for PoW bundles.

## 3. Per-Instance Cross-Tab `SubresourceCache` (`0.2.1`)

In `0.2.1`, every browser instance's `SharedBrowserContext` includes an
in-memory bounded LRU cache (`crates/chromia/src/net/subresource_cache.rs`) for
`200 OK` immutable and `Cache-Control: max-age` static subresources (`Script`,
`Stylesheet`, `Font`, `Image`):

| Parameter | Value (`0.2.1`) |
|---|---|
| Default per-instance capacity | **64 MiB** (`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`) |
| Max cached entries per instance | **4,096** (`MAX_SUBRESOURCE_CACHE_ENTRIES`) |
| Max single cached asset size | **4 MiB** (`MAX_SUBRESOURCE_CACHE_ENTRY_BYTES`) |
| TTL ceiling / immutable default | **24 h** (`86,400 s`) |
| Payload clone cost on hit | **O(1)** (`bytes::Bytes::clone`, zero wire I/O) |
| Isolation boundary | Shared across all tabs in one instance; **never** shared across instances/profiles |

In offline multi-tab integration tests (`crates/chromia/tests/wave_a_network.rs`
and `python/tests/test_sdk_alignment.py`), opening a second tab to a page sharing
`Cache-Control: public, max-age=3600, immutable` JS/CSS bundles serves **100%**
of cached static assets from memory (`0` repeat origin hits, `hits > 0`, `bytes_used > 0`)
while a separate `Browser` instance starts with `hits == 0` and fetches fresh
from the origin. Inspect live counters with `subresource_cache_stats()` /
`GET /api/v1/instances/{id}/network/stats` (under `subresource_cache`) or disable
per instance via `disable_subresource_cache: true`.

## 4. Caveats & Reproducibility

- **Anti-bot responses are noisy:** Single sweeps vary by ±5 sites from WAF
  risk-rolls alone. Space same-IP, same-vendor requests when reproducing to
  avoid token-clustering false failures.
- **Re-measure per release:** Treat the 2026-06-05 table as a point-in-time
  cleanroom measurement, not a standing guarantee; live defenses evolve
  continuously.
- **Cold vs warm pool:** Measure protected-site sweeps **cold** (`CHROMIA_SWEEP_POOL`
  unset), because the warm `PagePool` path skips the challenge-follow loop.

```bash
# Run a cold sweep with the current Chrome 160 primary preset:
cargo run --release -p chromia --example sweep_metrics -- chrome_160_macos corpus.json out.json

# Score strictly: count results where len >= 15000 (not L3-RENDERED alone).
```

`corpus.json` is a JSON array of `{ "cat", "name", "url" }` entries. See
[reference/configuration.md](configuration.md) for `CHROMIA_HOST_BUDGET_MS`,
`CHROMIA_SECCPT_BUDGET_MS`, and `CHROMIA_HEAP_MAX_MB`.
