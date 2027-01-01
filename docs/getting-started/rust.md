# Getting Started (Rust)

> **Language**: English | [简体中文](../zh-CN/getting-started/rust.md)

**Chromia** (`v0.3.4`) is a from-scratch stealth headless browser engine in Rust
(2024 edition, MSRV 1.91): real HTML5/CSS/DOM/Layout, V8 158.1.0 (`deno_core
0.415`) with 100% native Rust/V8 WebIDL (`0` JS polyfill files), BoringSSL
(`boring2 4.15`) TLS/HTTP2 impersonation, multi-tab `SharedBrowserContext`,
native Σ-Λ behavioral interactions, and pure-Rust HTTP/WebSocket/download
interception — with no Chromium and no CDP driver underneath.

## 1. Add the Dependency

The engine lives in the single crate `chromia` (`crates/chromia`):

```toml
# Cargo.toml
[dependencies]
chromia = { git = "https://github.com/tiwe0/Chromia" }
tokio   = { version = "1", features = ["rt", "rt-multi-thread", "macros"] }
```

### Build Prerequisites

- **Rust 1.91+** (Rust 2024 edition), `clang` or `gcc`, `cmake`, and
  `libclang`/LLVM headers (for `boring-sys2` / `bindgen`).
- **Linux**: `libfontconfig1-dev` and `libfreetype6-dev` (for `skia-safe`).
- **First build**: `v8` downloads a ~130 MB prebuilt static library once and
  caches it locally.
- **Stack headroom & test threads**: `.cargo/config.toml` sets
  `RUST_MIN_STACK=67108864` (64 MiB) for V8; run tests single-threaded
  (`cargo test -- --test-threads=1`).

Optional Cargo features on `chromia`:

| Feature | Default | Purpose |
| --- | --- | --- |
| `pointer-compression` | On | V8 heaps take about a third less memory, but those of a process share 4 GB (macOS, Linux x64). |
| `debug` | Off | Enables `Page::diagnostics`, bounded console/fetch/layout telemetry (`DiagnosticsSnapshot`). |
| `webgl-render` | Off | Links `glow` + system `OSMesa` software OpenGL for pixel-backed WebGL. |
| `blocker` | Off | Enables optional ad/tracker filtering via Brave's `adblock` crate (MPL-2.0). |

## 2. Direct `!Send` Usage (`Page` + `LocalSet`)

V8 isolates are per-thread, so `Page` and `PagePool` are `!Send`. Drive them on
a current-thread Tokio runtime inside a `LocalSet`:

```rust
use chromia::{ChallengeVerdict, Page};

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        let profile = chromia::stealth::presets::chrome_160_macos();
        let mut page = Page::navigate("https://example.com", profile, 5)
            .await
            .unwrap();

        println!("title : {}", page.title());
        println!("bytes : {}", page.content().len());
        println!("ua    : {}", page.evaluate("navigator.userAgent").unwrap());

        match page.challenge_verdict() {
            ChallengeVerdict::Pass => println!("real content rendered"),
            v if v.is_challenge() => println!("blocked: {}", v.as_str()),
            v => println!("partial: {}", v.as_str()),
        }
    });
}
```

Run the bundled example directly:

```bash
cargo run --release -p chromia --example getting_started -- https://example.com
```

### Key `Page` Methods

| Method | Purpose |
| --- | --- |
| `Page::navigate(url, profile, max_iter)` | Cold humanized navigation (`max_iter` bounds redirect/retry loops; `5` is a good default). |
| `Page::navigate_pure(...)` | Non-humanized variant for deterministic offline tests. |
| `Page::from_html(html, Some(profile))` | Render a local HTML string without network I/O. |
| `page.url()` / `page.title()` / `page.content()` / `page.text_content()` | Current URL, `document.title`, `outerHTML`, and the text that a person sees. |
| `page.text_of(selector)` / `page.has_element(selector)` | CSS selector text lookup (`Option<String>`) and existence check. |
| `page.evaluate(js)` / `page.evaluate_with_options(js, await_promise, timeout)` | Sync or Promise-awaiting JS execution in the page realm. |
| `page.evaluate_json(js)` / `page.evaluate_json_with_options(...)` / `evaluate_json_in_frame(...)` | Native V8 C++ `v8::json::stringify` evaluation returning `serde_json::Value` (zero JS wrapper, immune to tampered `window.JSON.stringify`). |
| `page.extract(&ExtractSpec)` | Single-shot zero-eval batch structured DOM extraction (`base_selector`, `offset`/`limit`, 13 field kinds, nested `nested`/`list`, iframe support). |
| `page.locator_*(&LocatorQuery, ...)` / `page.handle_*(&ElementHandle, ...)` | Stateless Playwright-style chained locators (`count`, `inspect`, `text`, `get_attribute`, `bounding_box`, `is_visible`, `scroll_into_view`, `strict` mode, Σ-Λ actions, `wait_for`) and ABA/navigation-proof `ElementHandle`s. |
| `page.challenge_verdict()` | Honest render outcome: `Pass`, `ThinShell`, `RenderIncomplete`, `EdgeBlock`, `SensorFail`, `ChallengeIncomplete`. |

For high-throughput benign pages (no JS interstitials), `chromia::PagePool::new(n)`
reuses warm V8 isolates across navigations; use cold `Page::navigate` for
challenged targets. See [guides/challenges.md](../guides/challenges.md) for the
`ChallengeSolver` trait (`Page::navigate_with_solvers`).

## 3. Multi-Instance & Multi-Tab Host (`InstanceManager` — `Send + Sync`)

For concurrent async services (servers, crawlers, worker pools), use
`chromia::host::InstanceManager`. It is `Clone + Send + Sync`: each instance
owns a dedicated 64 MiB V8 OS thread per tab, an isolated `HttpClient`
(private `CookieJar`, connection pools, proxy, optional exit-IP GeoIP
calibration), a `SharedBrowserContext` (shared cookies, `localStorage`,
`IndexedDB`, `SubresourceCache`, `NetworkInterceptor`, `DownloadInterceptor`),
and optional on-disk `FsProfileStore` persistence.

```rust
use chromia::host::{
    ApiRequestOptions, ClickOptions, CreateInstanceRequest, CreateTabRequest,
    DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES, DownloadQuery, FrameTarget, HoverOptions,
    InstanceManager, NetworkRulesConfig, PressOptions, ResourceType, SelectOptionOptions,
    SetInputFilesOptions, UrlPattern, WsCaptureRule, WsDirectionFilter,
};
use chromia::{FsProfileStore, InputFilePayload};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let store = FsProfileStore::open("./.chromia_data")?;
    let mgr = InstanceManager::with_fs_store(16, store);

    let mut rules = NetworkRulesConfig::default();
    rules.ws_capture_rules.push(WsCaptureRule {
        id: "ws-feed".into(),
        url_pattern: UrlPattern::Glob("*/ws/*".into()),
        direction: WsDirectionFilter::Both,
        payload_pattern: None,
        max_payload_bytes: DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES,
        include_binary: false,
    });

    let info = mgr
        .create_instance(CreateInstanceRequest {
            profile: Some(chromia::stealth::presets::chrome_160_windows()),
            block_resource_types: vec![ResourceType::Image, ResourceType::Font],
            network_rules: Some(rules),
            ..Default::default()
        })
        .await?;
    let id = &info.instance_id;

    // Navigate, open a second tab sharing CookieJar/localStorage/SubresourceCache
    let snap = mgr.navigate(id, "https://example.com", 5).await?;
    println!("{} ({})", snap.title, snap.verdict);
    let tab2 = mgr
        .create_tab(id, CreateTabRequest { url: Some("https://example.com".into()), ..Default::default() })
        .await?;
    println!("opened tab {}", tab2.tab_id);

    // Native Σ-Λ interactions (isTrusted === true)
    let _ = mgr.hover(id, HoverOptions::new("#menu")).await;
    let _ = mgr.click(id, ClickOptions::new("button.submit")).await;
    let _ = mgr.press(id, PressOptions::new("Enter")).await;
    let _ = mgr.select_option(id, SelectOptionOptions::by_value("#country", "jp")).await;

    // Native file upload & download queries
    let upload = SetInputFilesOptions {
        selector: "#file-input".into(),
        files: vec![InputFilePayload::from_bytes("note.txt", Some("text/plain"), b"hello")],
        timeout_ms: None,
    };
    let _ = mgr.set_input_files(id, upload).await;
    let _downloads = mgr.get_downloads(id, &DownloadQuery::default()).await?;

    // Unified same-origin & cross-origin iframe targeting
    let frames = mgr.list_frames(id).await?;
    if let Some(first) = frames.first() {
        let _ = mgr
            .frame_click(id, FrameTarget::by_frame_id(&first.frame_id), ClickOptions::new("button"))
            .await;
    }

    // Native V8 evaluate_json, stateless Locator/ElementHandle & zero-eval batch extract
    let meta = mgr
        .evaluate_json_with_options(id, "({ title: document.title })", false, None)
        .await?;
    let link_q = chromia::host::LocatorQuery::new("a").first().strict(true);
    let _count = mgr.locator_count(id, link_q.clone()).await?;
    let _handle = mgr.locator_resolve_handle(id, link_q).await;
    let spec = chromia::host::ExtractSpec {
        base_selector: None,
        offset: 0,
        limit: None,
        frame: None,
        fields: [(
            "title".to_string(),
            chromia::host::ExtractField::text(Some("title")),
        )]
        .into_iter()
        .collect(),
    };
    let extracted = mgr.extract(id, spec).await?;
    println!("meta={meta} extracted={}", extracted.items);

    // V8-free HTTP request sharing TLS/H2, proxy & CookieJar
    let api = mgr.api_request(id, ApiRequestOptions::get("https://example.com")).await?;
    println!("direct status={} cache={:?}", api.status, mgr.subresource_cache_stats(id).await?);

    mgr.destroy_instance(id, false).await?;
    Ok(())
}
```

## 4. Browser Identities & License

`chromia::stealth::presets::*` ships Chrome 160 (`chrome_160_{macos,windows,linux,ru,cn,de,jp}`,
`pixel_9_pro_chrome_160`), Firefox 135 (`firefox_135_{macos,windows,linux}`),
and Safari iOS 18 (`iphone_15_pro_safari_18`) — with legacy `chrome_148_*`
aliases retained. Load custom YAML/JSON via `StealthProfile::load_from_file`
(example: [`crates/chromia/profiles/chrome_160_macos.yaml`](../../crates/chromia/profiles/chrome_160_macos.yaml))
or sample coherent profiles with `chromia::stealth::generator::FingerprintGenerator`.

Chromia is dual-licensed under **GNU AGPL v3.0 or later** (`AGPL-3.0-or-later`;
see [`LICENSE`](../../LICENSE)) and a **Commercial / OEM License** (see
[`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md)); upstream
`browser_oxide` MIT and Apache-2.0 notices are preserved in
[`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md).

## Next Steps

- [guides/network-and-files.md](../guides/network-and-files.md) — HTTP/WS capture, mocking, `APIRequestContext`, `SubresourceCache`, uploads & downloads
- [guides/interactions-and-iframes.md](../guides/interactions-and-iframes.md) — multi-tab `SharedBrowserContext`, Σ-Λ actions & unified `iframe` targeting
- [guides/profiles.md](../guides/profiles.md) — presets, Bayesian generator & persistent profiles
- [guides/challenges.md](../guides/challenges.md) — verdict taxonomy & `ChallengeSolver`
- [guides/stealth-faq.md](../guides/stealth-faq.md) — honest stealth boundaries
- [guides/debugging.md](../guides/debugging.md) — `--features debug`, `/ui` inspector & error codes
- [guides/cdp.md](../guides/cdp.md) — Puppeteer/Playwright CDP drop-in
- [reference/benchmark.md](../reference/benchmark.md) — measured pass rates & cache numbers
