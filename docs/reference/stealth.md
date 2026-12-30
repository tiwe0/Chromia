# Stealth Profiles, Fingerprint Generation & Behavioral Humanization

> **Language**: English | [简体中文](../zh-CN/reference/stealth.md)

A `StealthProfile` (`chromia::stealth::StealthProfile`) is the browser identity
Chromia presents coherently across every layer: BoringSSL TLS/JA4 ClientHello,
HTTP/2 `SETTINGS` and header ordering, `Sec-CH-UA` Client Hints, User-Agent,
`navigator`/screen/GPU surfaces, WebGL parameters, locale/timezone, and
deterministic canvas/audio seeds.

- **Profile struct:** `crates/chromia/src/stealth/profile.rs`
- **YAML/JSON loader:** `crates/chromia/src/stealth/config.rs`
- **Built-in presets & samplers:** `crates/chromia/src/stealth/presets/` (`chrome.rs`, `firefox.rs`, `mobile.rs`, `samplers.rs`)
- **Bayesian generator:** `crates/chromia/src/stealth/generator/`
- **Worked YAML example:** `crates/chromia/profiles/chrome_160_macos.yaml`
- **Σ-Λ behavioral engine:** `crates/chromia/src/stealth/behavior.rs` and `crates/chromia/src/stealth/humanize/`

> Every loader validates internal consistency (`StealthProfile::validate()`) and
> rejects incoherent identities (for example a macOS UA with `platform: "Win32"`
> or an Apple GPU on Windows). An incoherent fingerprint is itself a strong
> automation signal.

## 1. Zero-Footprint Production Stealth (`0.2.1`)

Chromia ships a **Zero-JS 100% native Rust/V8 WebIDL** engine (`0` `.js` files
under `crates/chromia/src/`):

- **Zero leaked JS globals:** No `window.__scriptErrors`, `window.__cookieWrites`,
  `globalThis.__jsCookies`, `Symbol.for(...)` registries, or `navigator.webdriver`
  properties are ever defined. Internal page telemetry lives in pure-Rust
  `InternalPageState` inside `deno_core::OpState`.
- **Native trusted events:** Synthetic user interactions mark `isTrusted === true`
  directly inside Rust/V8 without exposing any page-reachable minter function.
- **No Chromium / no CDP driver:** There are no `cdc_*` variables, no
  `Runtime.enable` leaks, and no patched-Chromium artifacts.

## 2. Four Ways to Obtain a Coherent Profile

### Built-in presets (`chromia::stealth::presets`)

Primary desktop and Android Chrome presets target **Chrome 160** (with legacy
`chrome_148_*` and `pixel_9_pro_chrome_148` aliases retained for backwards
compatibility):

```rust
use chromia::{Page, stealth::presets};

let profile = presets::chrome_160_macos();
let page = Page::navigate_stealth("https://example.com", profile).await?;
```

| Constructor | Identity |
|---|---|
| `chrome_160_windows` / `_macos` / `_linux` | Chrome 160 desktop (`tls_impersonate: "chrome_160"`) |
| `chrome_160_ru` / `_cn` / `_de` / `_jp` | Chrome 160 desktop, regional locale + timezone |
| `chrome_160_macos_sampled` | Coherent Apple Silicon M3 / M3 Pro / M3 Max sampler |
| `firefox_135_windows` / `_macos` / `_linux` | Firefox 135 desktop (NSS TLS ClientHello, masked WebGL) |
| `pixel_9_pro_chrome_160` | Chrome 160 on Android 15 (`tls_impersonate: "chrome_160_android"`) |
| `iphone_15_pro_safari_18` | Safari 18 on iOS 18 (iPhone 15 Pro) |
| `random_desktop` | Random Chrome 160 desktop preset with fresh canvas/audio seeds |
| `with_locale(base, lang, langs, tz)` | Coherently override `language`, `languages`, and `timezone` |

### Probabilistic Bayesian fingerprint generator

`FingerprintGenerator::default_bayesian()` samples statistically correlated
browser, OS, device, GPU, screen, hardware, and locale combinations from a
bundled Bayesian network DAG (schema-compatible with Apify/`veilus`
`fingerprint-generator` JSON networks via `from_network_file` / `from_network_json`)
and enforces cross-layer validation before returning:

```rust
use chromia::stealth::generator::{FingerprintGenerator, GeneratorConstraints};

let gen = FingerprintGenerator::default_bayesian();
let fp = gen.generate(
    &GeneratorConstraints::default()
        .with_operating_systems(["macos", "windows"])
        .with_browsers(["chrome"])
        .with_locales(["en-US"])
        .with_seed(42),
)?;
assert!(fp.profile.validate().is_ok());
```

### Clone-and-tweak a preset in Rust

```rust
use chromia::stealth::presets;

let mut profile = presets::chrome_160_macos();
profile.timezone = "America/Los_Angeles".into();
profile.language = "en-US".into();
profile.languages = vec!["en-US".into(), "en".into()];
profile.validate()?;
```

### Load from YAML or JSON (no recompile)

`StealthProfile::load_from_file` (`.yaml` / `.yml` / `.json`), `from_yaml_str`,
and `from_json_str` validate automatically and return `ConfigError::Invalid(Vec<String>)`
listing every violation. Export any preset with `profile.to_yaml_string()?`,
or start from `crates/chromia/profiles/chrome_160_macos.yaml`.

## 3. Per-Instance Proxy & GeoIP Isolation

Chromia enforces strict separation between process-shared clients and isolated
multi-instance browsers (`InstanceManager`):

- **Legacy / direct `Page::navigate` (`ProxyConfig::resolve`)**: precedence is
  `CHROMIA_PROXY` > `profile.proxy` > ambient `HTTPS_PROXY` / `HTTP_PROXY` /
  `ALL_PROXY` (honoring `NO_PROXY`) > OS system proxy (`scutil` on macOS,
  Internet Settings on Windows). Set `CHROMIA_NO_SYSTEM_PROXY=1` to skip
  ambient env and OS proxy detection.
- **Isolated instances (`ProxyConfig::resolve_isolated`)**: uses ONLY explicit
  per-instance `CreateInstanceRequest.proxy` or `profile.proxy` — never reads
  `CHROMIA_PROXY`, `HTTP(S)_PROXY`, or OS proxy settings, preventing cross-tenant
  bleed. Proxy credentials are redacted in API payloads and error messages.
- **GeoIP calibration (`chromia::net::geo_probe`)**: when `auto_calibrate_geo`
  (or SDK `align_geo=True` / `alignGeo: true`) is enabled at launch, the
  instance probes its exit IP over its own isolated `HttpClient` and aligns
  `timezone`, `language`, and `languages` before any navigation runs.

## 4. Σ-Λ Behavioral Engine & Trusted Interactions

Native humanized input (`crates/chromia/src/stealth/behavior.rs` + `humanize/`)
synthesizes realistic, `isTrusted === true` pointer, mouse, keyboard, input,
select, and wheel events directly in Rust:

- **Mouse kinematics:** Plamondon's Sigma-Lognormal multi-stroke decomposition
  at 8 ms (125 Hz) cadence obeying Fitts's Law with smooth endpoint deceleration.
- **Keystroke dynamics:** CMU+Buffalo bigram-modulated flight/dwell timing
  (`keystroke_timings`), plus React/Vue controlled-input value synchronization.
- **Scrolling:** Trackpad exponential momentum decay (60 Hz) or discrete 100 px
  mouse-wheel notches with LogNormal intervals (`wheel_burst`).
- **Actions (`Page`, `InstanceHandle`, REST/WS, Python & Node SDKs):**
  `click`, `type_text`, `scroll`, `wait_for`, `hover` (updates live DOM/CSS
  `:hover` ancestor chain + `mouseenter`/`mouseover`/`mouseleave`), `press`
  (shortcut chords like `Control+A`, `Shift+Tab`, named keys, repeat), and
  `select_option` (value / label / index selection dispatching `input` + `change`).
- **Deterministic seeding:** Set `CHROMIA_BEHAVIOR_SEED` for reproducible
  trajectories and timings in tests; `BehaviorProfile::rng_for(stream_id)`
  derives distinct deterministic `ChaCha20Rng` streams per call site.

## 5. Field Reference (`StealthProfile`)

Fields marked **(opt)** have serde defaults and may be omitted in YAML/JSON.

### Identity & Client Hints
| Field | Type | Notes |
|---|---|---|
| `user_agent` | `String` | Must contain `<major>.0.0.0` (Chrome UA-reduction) or `<major>.0` (Firefox). |
| `browser_name`, `browser_version` | `String` | e.g. `"Chrome"`, `"160.0.8195.45"` (feeds `Sec-CH-UA-Full-Version-List`). |
| `os_name`, `os_version`, `platform` | `String` | Must agree (`Windows`→`Win32`, `macOS`→`MacIntel`, `Linux`→`Linux*`). |
| `vendor`, `vendor_sub`, `product_sub`, `app_version` | `String` | `navigator.vendor` (`""` on Firefox), `productSub`, `appVersion`. |
| `cpu_architecture`, `cpu_bitness` | `String` **(opt)** | `"x86"`/`"arm"` (`arm` only on macOS/Android/ChromeOS); `"64"`/`"32"`. |
| `platform_version`, `ua_model`, `ua_wow64` | **(opt)** | `platform_version` empty on Linux Chrome; `ua_model` requires touch. |
| `device_class` | `DeviceClass` **(opt)** | `Desktop`, `MobileAndroid`, or `MobileIOS` (drives TLS curves & `Sec-CH-UA-Mobile`). |

### Screen, Hardware, GPU & Locale
| Field | Type | Notes |
|---|---|---|
| `screen_{width,height,avail_width,avail_height,avail_top,color_depth}` | `u32` | Non-zero; `inner_width <= screen_width <= outer_width` sanity checked. |
| `inner_{width,height}`, `outer_{width,height}`, `device_pixel_ratio` | `u32` / `f64` | Viewport, window chrome, DPR (`1.0`, `2.0`, `3.0`). |
| `cpu_cores`, `device_memory`, `max_touch_points` | `u8` | `cpu_cores` 1–128, `device_memory` 1–64; desktop width + fine pointer rejects touch > 0. |
| `webgl_vendor`, `webgl_renderer`, `gpu_profile` **(opt)** | `String` / `GpuProfile` | Vendor must match renderer; Apple GPU only on macOS. See `stealth/gpu.rs`. |
| `language`, `languages`, `timezone` | `String` / `Vec<String>` | Primary `language` must appear in `languages`; valid IANA timezone. |

### Network, Media & Engine Controls
| Field | Type | Notes |
|---|---|---|
| `tls_impersonate` | `String` | Internal BoringSSL ClientHello profile label (e.g. `"chrome_160"`, `"firefox_135"`). |
| `allow_http3` | `bool` **(opt, default `false`)** | Keep `false` on presets; vanilla `quinn` transport params differ from Chrome. |
| `proxy` | `Option<String>` **(opt)** | `http://`, `https://`, `socks5://`, or `socks5h://` outbound proxy. |
| `connection_effective_type`, `connection_rtt`, `connection_downlink` | `String`/`u32`/`f64` | `navigator.connection` telemetry. |
| `canvas_seed`, `audio_seed` | `u64` | Deterministic per-profile Canvas 2D / AudioContext noise seeds. |
| `prefers_color_scheme`, `pointer_type`, `hover_capability`, `color_gamut` **(opt)** | `String` | `"p3"` on macOS/iOS, `"srgb"` elsewhere. |
| `pdf_viewer_enabled`, `plugins_count`, `mime_types_count`, `media_devices` **(opt)** | — | Navigator plugin/MIME & `enumerateDevices` surfaces. |
| `has_platform_authenticator`, `conditional_mediation` **(opt)** | `bool` | WebAuthn UVPA / conditional mediation capabilities. |
| `enforce_csp` | `bool` **(opt, default `true`)** | Enforces page CSP (`CHROMIA_CSP_BYPASS=1` overrides at runtime). |

## 6. Validation Rules (`validate()`) & Errors

`StealthProfile::validate()` enforces 8 coherence invariants: (1) reduced major
version present in `user_agent`, (2) OS/platform agreement, (3) touch vs desktop
fine-pointer consistency, (4) GPU vendor/renderer/OS agreement, (5) non-zero
screen and window bounds, (6) CPU/memory bounds, (7) `language ∈ languages`, and
(8) Client Hints (`cpu_architecture`, `cpu_bitness`, `ua_wow64`, Linux empty
`platform_version`, mobile `ua_model`).

`ConfigError` variants (`crates/chromia/src/stealth/config.rs`): `Io`,
`UnknownFormat`, `Yaml`, `Json`, and `Invalid(Vec<String>)`.
