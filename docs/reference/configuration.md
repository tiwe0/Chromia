# Configuration — environment variables

> **Language**: English | [简体中文](../zh-CN/reference/configuration.md)

Chromia reads a number of environment variables for runtime tuning,
stealth/identity, performance, and debugging. None are required — every one
has a sensible default. This page documents the user-facing ones.

`CHROMIA_*` are read by the engine (the single `chromia` crate
and its modules).

---

## Navigation & timeout budgets

The navigation loop runs each page under a **wall-clock budget** — a *ceiling*,
not a fixed wait: a page that renders early returns immediately. Heavy /
challenge pages need a larger ceiling. The baseline is 15s; these vars
override it.

| Variable | Default | Effect |
|----------|---------|--------|
| `CHROMIA_NAV_BUDGET_MS` | `15000` (15s) | **Global** override of the per-navigation budget ceiling for **every** site. Use to give all sites more (or less) time. |
| `CHROMIA_HOST_BUDGET_MS` | unset (baseline 15s) | **Per-host** budget overrides for the sites that legitimately need longer than the 15s baseline (heavy PoW VMs, sensor-payload flows, large React/Vue SPA shells whose hydration runs slower under our V8). Comma-separated `<host-suffix>=<ms>` entries, e.g. `CHROMIA_HOST_BUDGET_MS="example.com=45000,shop.example.com=90000"`. A host matches when it **ends with** the suffix (so `www.example.com` matches `example.com`); on overlap the **longest** suffix wins. Malformed entries are ignored. Lets operators tune their own targets instead of the engine shipping a hardcoded host list. |
| `CHROMIA_SECCPT_BUDGET_MS` | `140000` (140s) | Budget ceiling for the **Akamai sec-cpt challenge class** (detected by marker, e.g. homedepot). The in-VM SHA-256 PoW lands ~131s on our V8, so the normal tiers are too tight. Set `30000` for a fast sweep that skips the PoW, `1000000` to never cap. Applies generically to any sec-cpt site — no per-host hardcode. |
| `CHROMIA_NAV_BUDGET_EXTEND_MS` | `25000` (25s) | One-shot extension granted when iter 0 returns real content but is still mid-render (heavy SSR/SPA). |
| `CHROMIA_BUILD_BUDGET_MS` | `25000` (25s) | Wall-clock budget for the build phase (parse + inline-script execution), preempts CPU-bound inline scripts. |

> When raising a budget, also give the sweep enough per-site wall-clock so
> the run isn't killed before the budget elapses — e.g. the 140s sec-cpt
> default needs a per-site timeout of ~170s or more.

## Stealth, identity & networking

| Variable | Effect |
|----------|--------|
| `CHROMIA_PROFILE` / `CHROMIA_TARGET` | Select the stealth profile (e.g. `chrome_160_macos`, `firefox_135_macos`) for tools/examples that honor it. |
| `CHROMIA_PROXY` | Upstream proxy URL for the engine's HTTP/TLS stack (`ProxyConfig::resolve`). |
| `CHROMIA_NO_SYSTEM_PROXY` | If set (`1`/`true`/`yes`/`on`), skip ambient `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` env vars and OS system proxy detection (`scutil` / Windows registry). |
| `CHROMIA_CSP_BYPASS` | If set, parse + report CSP but do not enforce it (useful for A/B-ing CSP effects). |
| `CHROMIA_BLOCKER` / `CHROMIA_BLOCKER_RULES` | Enable the optional ad/tracker blocker (the `blocker` feature) and point it at a rules file. |
| `CHROMIA_BEHAVIOR_SEED` | Seed the humanized-behavior engine for deterministic mouse/key timing (reproducible runs). |

## Session, cookie & state sharing

By default the engine **shares** cookies, the HTTP session, and learned
`Accept-CH` hints across navigations in a process (realistic, like a browser
keeping state). These vars opt out — useful for strict per-navigation isolation
or for benchmark fairness.

| Variable | Effect |
|----------|--------|
| `CHROMIA_COOKIE_JAR` | Path to a cookie file to **pre-load** as the initial jar (import an existing session). |
| `CHROMIA_NO_SHARED_COOKIES` | If set, don't share the cookie jar across navigations. |
| `CHROMIA_NO_SHARED_SESSION` | If set, don't reuse the HTTP session (fresh connections/state per nav). |
| `CHROMIA_NO_SHARED_ACCEPT_CH` | If set, don't carry learned `Accept-CH` client-hint upgrades across navigations. |
| `CHROMIA_COOKIE_COLLISION_PAIRS` | Opt-in fix for stale cross-domain cookie collisions (e.g. a site reachable under two eTLD+1 identities after a rebrand, where inherited cookies make the WAF serve a stub). Comma-separated `<domain-a>=<domain-b>` pairs, e.g. `CHROMIA_COOKIE_COLLISION_PAIRS="twitter.com=x.com"`. When the current host matches either side and the jar holds cookies for both, both are cleared. Unset (default) = no scrub; the engine ships no hardcoded domain pairs. |

## V8 heap limits

| Variable | Default | Effect |
|----------|---------|--------|
| `CHROMIA_HEAP_MAX_MB` | `2048` (2 GB) | Limit of the V8 heap of a page, in MiB. The right value is a property of your deployment, not of the engine: a 512 MB container and a 64 GB host want very different numbers. |
| `CHROMIA_HEAP_INITIAL_MB` | `512` | Size of a heap before its first full garbage collection, in MiB. With a low value, V8 collects garbage again and again while a script that allocates hundreds of megabytes is running. |

When a page reaches its limit, its scripts are stopped for good and the call
returns an error. All other pages of the process go on. The server and the MCP
host then close the page; navigate to go on in the same tab.

On macOS and on Linux x64 with glibc, V8 uses compressed pointers. Heaps take
about a third less memory, and those of all pages and workers of a process share
4 GB. One of them is kept free, as V8 cannot refuse an object of up to that size:

| The heaps take together | What happens |
|---|---|
| more than 2 GB | Pages collect their garbage as soon as they have answered, and not two seconds later. |
| more than 2.75 GB | No new page is opened. Start another process to open more. |
| more than 3 GB | A page that takes more than the average collects all its garbage. If that is not enough, its scripts are stopped. |

If one process needs more, build it without compressed pointers. Then there is no
such limit, as on all other platforms, and the defaults are twice as high:

```bash
cargo build --release -p chromia_manager --no-default-features
```

This switches off the Cargo feature `pointer-compression`, which `chromia`,
`chromia_manager` and `chromia_mcp` have by default.

V8 can stop scripts but not its own functions. A single call that fills gigabytes,
such as `JSON.parse` of a huge text, can therefore pass a limit and, if it uses
up the whole room, end the process. Run untrusted pages with a low
`CHROMIA_HEAP_MAX_MB`, or few sessions per process.

Unparseable or zero values are ignored with a warning and the default is used —
a typo should not take down a scrape. An initial larger than the ceiling is
clamped down to it, because V8 rejects that combination outright.

## V8 snapshot & performance

| Variable | Default | Effect |
|----------|---------|--------|
| `CHROMIA_NO_SNAPSHOT` / `CHROMIA_USE_SNAPSHOT` | snapshots **on** by default | V8 158 startup snapshots are **enabled by default** (`OnceLock` in-process + atomic on-disk cache). Disable with `CHROMIA_NO_SNAPSHOT=1` (`true`/`yes`) or `CHROMIA_USE_SNAPSHOT=0` (`false`/`no`). |
| `CHROMIA_NO_SNAPSHOT_CACHE` | unset | Disable the on-disk snapshot cache (forces an in-memory build per process). |
| `CHROMIA_SNAPSHOT_CACHE` | `chromia-<uid>` in the system temp dir | Override the snapshot cache directory. Whoever can write there can run code in the process. |

> **Note on embedding:** as of `deno_core` 0.408+ (currently `0.415` / V8 158) a V8 isolate must be created
> inside an entered tokio runtime — deno_core captures
> `tokio::runtime::Handle::try_current()` at construction and spawns V8's
> delayed foreground tasks (GC memory-reducer work) on it, calling
> `std::process::abort()` if there is no handle. `chromia` handles this
> for you: the synchronous constructors enter a process-lifetime fallback
> runtime when the caller has none, so `BrowserJsRuntime::new` remains safe to
> call from a plain `fn main` or `#[test]`.

## Debugging & tracing

| Variable | Effect |
|----------|--------|
| `CHROMIA_DEBUG_NAV` | Verbose navigation logging: `[net] sending request …`, budget/watcher events, challenge-poll + cookie-delta-retry traces, challenge-detect lines. |
| `CHROMIA_FP_OUTDIR` | Directory to dump captured fingerprint artifacts. |
| `CHROMIA_DUMP_POST_DIR` | Directory to dump outgoing POST bodies (request payload inspection). |
| Per-subsystem trace flags: `CHROMIA_CHALLENGE_TRACE`, `CHROMIA_SECCPT_TRACE`, `CHROMIA_DEBUG_REDIRECTS`, `CHROMIA_DEBUG_CHILD_REALM`, `CHROMIA_VARIANCE_LOGS` | Emit extra logs for the interstitial-challenge path, the sec-cpt path, redirects, child realms, and run-to-run variance. Dev/triage use. |

### Timing-profiling flags

These emit **wall-clock timing breakdowns** for performance work. Note: these
are *profiling* flags — they have nothing to do with stealth **profiles**
(`CHROMIA_PROFILE` above).

| Variable | Effect |
|----------|--------|
| `CHROMIA_BUILD_PROFILE` | Log build-phase (parse + inline-script) timing. |
| `CHROMIA_WARM_PROFILE` | Log warm-navigation timing. |
| `CHROMIA_EVENT_LOOP_PROFILE` / `CHROMIA_EVENT_LOOP_PROFILE_LABEL` | Profile the event loop (the label tags the output for comparison). |
| `CHROMIA_SAMPLE_PROFILE` | Enable sampling-profile output in `sweep_metrics` (chrome profile only). |

## Sweeps (`sweep_metrics` example)

The `sweep_metrics` example renders a corpus JSON and records per-site
timing, classifier tag, and body length:

```bash
cargo run --release -p chromia --example sweep_metrics -- <profile> <corpus.json> <out.json>
```

These engine vars affect it:

| Variable | Effect |
|----------|--------|
| `CHROMIA_SWEEP_POOL` | Use a **warm page pool** (faster). ⚠️ The warm path skips challenge-follow, so it **undercounts** challenge sites — headline numbers must be measured **cold** (pool off). |
| `CHROMIA_PARALLEL_WORKERS` | Worker count for the in-process `holistic_sweep` test. |
| `CHROMIA_SAMPLE_PROFILE` | Sampling-profile output (chrome profile only). |

Optionally tune `CHROMIA_SECCPT_BUDGET_MS` (default `140000`): lower it
(e.g. `30000`) for a faster sweep that doesn't wait out the Akamai sec-cpt PoW.

---

> **Test-only vars** read solely by `#[ignore]` integration tests (e.g.
> `CHROMIA_TEST_PROXY`, which points the proxy round-trip test at a live
> proxy) are intentionally omitted here — they don't affect normal runs.
