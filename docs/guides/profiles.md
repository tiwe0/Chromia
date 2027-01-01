# Guide: Browser Profiles, Persistence & Multi-Tab Contexts

> **Language**: English | [简体中文](../zh-CN/guides/profiles.md)

A **profile** (`chromia::stealth::StealthProfile`) defines the complete identity
Chromia presents across every layer: BoringSSL TLS ClientHello + HTTP/2
fingerprint, request headers + `Sec-CH-UA` Client Hints, `navigator`/`window`
properties, screen/GPU catalog, deterministic canvas & audio seeds, and
timezone/locale.

> Coherence is the whole point: a preset keeps TLS, HTTP/2, headers, GPU,
> screen, and JS properties aligned so they never contradict one another.

## 1. Built-In Presets (`chromia::stealth::presets`)

Primary presets ship **Chrome 160** (legacy `chrome_148_*` and
`pixel_9_pro_chrome_148` aliases remain available for backwards compatibility):

```rust
use chromia::stealth::presets;

// Desktop — Chrome 160 (primary)
presets::chrome_160_macos();    presets::chrome_160_windows();   presets::chrome_160_linux();
presets::chrome_160_ru();       presets::chrome_160_cn();
presets::chrome_160_de();       presets::chrome_160_jp();
presets::chrome_160_macos_sampled(); // coherent M3 / M3 Pro / M3 Max sampler

// Desktop — Firefox 135 (NSS ClientHello + masked WebGL)
presets::firefox_135_macos();   presets::firefox_135_windows();  presets::firefox_135_linux();

// Mobile
presets::pixel_9_pro_chrome_160();  // Android 15 + Chrome 160
presets::iphone_15_pro_safari_18(); // iOS 18 + Safari 18

// Helpers
let de = presets::with_locale(
    presets::chrome_160_macos(),
    "de-DE",
    &["de-DE", "de", "en-US", "en"],
    "Europe/Berlin",
);
let rand_desktop = presets::random_desktop();
```

## 2. Probabilistic Bayesian Generator

For large fleets needing distinct yet statistically realistic identities, use
`FingerprintGenerator::default_bayesian()` (or load an external Apify/`veilus`
JSON network via `from_network_file`):

```rust
use chromia::stealth::generator::{FingerprintGenerator, GeneratorConstraints};

let gen = FingerprintGenerator::default_bayesian();
let fp = gen.generate(
    &GeneratorConstraints::default()
        .with_devices(["desktop"])
        .with_operating_systems(["macos", "windows"])
        .with_browsers(["chrome"])
        .with_locales(["en-US"])
        .with_seed(1337),
)?;
// Guaranteed to pass StealthProfile::validate() and cross-layer checks.
let profile = fp.profile;
```

## 3. Custom YAML / JSON Profiles

```rust
use chromia::stealth::StealthProfile;

// load_from_file validates internally (.yaml / .yml / .json)
let profile = StealthProfile::load_from_file("crates/chromia/profiles/chrome_160_macos.yaml")?;
```

See `crates/chromia/profiles/chrome_160_macos.yaml` for the full worked schema
and [reference/stealth.md](../reference/stealth.md) for every field and validation rule.

## 4. Persistent Profiles (`FsProfileStore`) & Multi-Tab Browser Contexts

`chromia::profile_store::FsProfileStore` implements the **1 profile = 1 fixed
fingerprint + persistent on-disk state** model (`cookies`, `localStorage`,
`IndexedDB`) with atomic filesystem writes:

- Pass `profile_id` and `data_dir` to `InstanceManager`, `chromia-manager`,
  Python `Browser(profile_id=..., data_dir=...)`, or Node.js
  `Browser.launch({ profileId, dataDir })`.
- Re-opening the same `profile_id` restores the exact saved `StealthProfile`
  and `PersistedState` (preventing concurrent double-use via `HostError::ProfileInUse`).
- Inside a running instance, the multi-tab **`SharedBrowserContext`** shares one
  `StealthProfile`, `CookieJar`, live `localStorage` + `StorageEvent`,
  `IndexedDB`, `BroadcastChannel`, `SubresourceCache` (`64 MiB` LRU), and
  `HttpClient`/proxy across all tabs (default `32`, max `64` tabs), while
  separate instances stay strictly isolated.

## 5. Proxies, `NO_PROXY` & GeoIP Alignment

Supported proxy schemes: `http://`, `https://`, `socks5://`, and `socks5h://`
(SOCKS5 always resolves hostnames remotely so local DNS never leaks).

- **Direct `Page::navigate` (`ProxyConfig::resolve`):**
  1. `CHROMIA_PROXY` env var
  2. `StealthProfile.proxy`
  3. Ambient `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` (honoring `NO_PROXY` / `no_proxy`)
  4. OS system proxy (`scutil --proxy` on macOS, Internet Settings on Windows, honoring OS bypass lists)
  *(Set `CHROMIA_NO_SYSTEM_PROXY=1` to skip steps 3–4.)*
- **Isolated `InstanceManager` instances (`ProxyConfig::resolve_isolated`):**
  Uses ONLY explicit per-instance `proxy` (or `profile.proxy`) — never reads
  `CHROMIA_PROXY` or ambient/OS proxies unless explicitly supplied with
  `proxy_bypass`.
- **GeoIP alignment:** Enable `auto_calibrate_geo` (`align_geo=True` in Python,
  `alignGeo: true` in Node.js) to probe the instance's exit IP via
  `chromia::net::geo_probe` and align `timezone` and `language`/`languages`
  automatically before first navigation.

## 6. Routing Across Profiles

Anti-bot tenants score browser families differently. Production pipelines often
route by domain or fall back across presets:

```rust
use chromia::{ChallengeVerdict, Page, stealth::presets};

for make in [
    presets::chrome_160_macos,
    presets::iphone_15_pro_safari_18,
    presets::firefox_135_macos,
] {
    let mut page = Page::navigate(url, make(), 5).await?;
    if page.challenge_verdict() == ChallengeVerdict::Pass {
        return Ok(page);
    }
}
```

- One `PagePool` reuses a single isolate's profile; run **one pool per profile**
  for multi-profile concurrency.
- Space same-IP, same-vendor requests to avoid token-clustering false failures.
