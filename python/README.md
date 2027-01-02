# Chromia (Python) — `chromia`

**A Rust-native stealth headless browser engine with Python bindings.** Real
HTML5/CSS/DOM/Layout, BoringSSL TLS/JA4, V8 158 with 100% native Rust/V8 WebIDL,
multi-tab `BrowserContext`, pure-Rust network capture & V8-free `request()`,
per-instance cross-tab immutable `SubresourceCache`, and Python 3.8+ `asyncio`
wrappers — with **no Chromium process and no CDP driver underneath**.

```bash
# Install prebuilt cp38-abi3 wheels (macOS arm64/x86_64, Windows x64, Linux x86_64/aarch64 glibc)
pip install chromia

# Or build & install from source via maturin (uses prebuilt V8 on macOS, Windows, and Linux)
maturin develop --release -m crates/chromia_py/Cargo.toml
```

## Sync Quickstart (`Browser`, `Tab`, `Page`)

```python
from chromia import Browser, Profile, Verdict

with Browser(
    profile=Profile.chrome_160_windows(),
    block_resource_types=["image", "media", "font"],
) as browser:
    browser.set_network_rules(
        {
            "capture_rules": [
                {
                    "id": "items-api",
                    "url_pattern": {"substring": "/api/items"},
                    "content_types": ["application/json"],
                }
            ],
            "policy": {"block_resource_types": ["image", "media", "font"]},
        }
    )

    page = browser.navigate(
        "https://news.ycombinator.com",
        timeout_ms=30_000,
        wait_for_selector=".athing",
    )
    if page.verdict == Verdict.PASS:
        print(page.title, page.query_text(".titleline > a"))
        print(page.evaluate("Promise.resolve(navigator.userAgent)", await_promise=True))

    # Clicks, keys and scrolling with human timing, as trusted events
    # page.type_text("input[name=q]", "rust", clear=True, press_enter=True)
    # page.click("button[type=submit]")
    # page.scroll(delta_y=600.0)
    # page.wait_for(selector=".results", timeout_ms=5_000)

    # V8-free direct HTTP request reusing the live BoringSSL TLS/H2 + proxy + CookieJar
    api = browser.request("https://crates.io/api/v1/crates/tokio")
    print(api["status"], browser.bandwidth_stats(), browser.subresource_cache_stats())
```

## Asyncio API (`AsyncBrowser`, `AsyncTab`, `AsyncPage` — Python 3.8+)

Every native Rust call releases the Python GIL (`py.detach`), so `AsyncBrowser`
runs concurrent navigations, `wait_for_response`, and multi-tab crawls cleanly
via `loop.run_in_executor`:

```python
import asyncio
from chromia import AsyncBrowser, Profile

async def main() -> None:
    async with AsyncBrowser(
        profile=Profile.chrome(),
        block_resource_types=["image", "media", "font"],
    ) as browser:
        page = await browser.navigate("https://example.com", timeout_ms=30_000)
        tab2 = await browser.new_tab("https://example.com")  # reuses SubresourceCache
        print(page.title, tab2.tab_id, await browser.subresource_cache_stats())

asyncio.run(main())
```

See [`python/examples/async_crawler.py`](examples/async_crawler.py) and
[`python/examples/scrapy_middleware.py`](examples/scrapy_middleware.py) for
production crawler and Scrapy downloader-middleware integration examples.

## API Surface

| Symbol | Purpose |
|---|---|
| `Profile.chrome() / .chrome_160_{macos,windows,linux}() / .firefox() / .iphone() / .pixel()` | Coherent identities (TLS + H2 + Client Hints + navigator + GPU) |
| `Profile.from_preset(name)` · `Profile.from_file(path)` | Resolve preset by name or load custom YAML/JSON profile |
| `Browser(profile=None, *, proxy=None, align_geo=False, profile_id=None, data_dir=None, max_tabs=32, block_resource_types=None, network_rules=None, disable_subresource_cache=False)` | Isolated browser instance backed by `SharedBrowserContext` |
| `b.navigate(...) -> Page` · `b.evaluate(js, *, await_promise=False, timeout_ms=None)` · `b.eval_json(js, *, await_promise=False, timeout_ms=None)` · `b.query_text(sel)` | Navigation, SPA waits, async JS eval + automatic JSON decoding (`undefined`/`null` → `None`), selector text |
| `b.click / .type_text / .type / .scroll / .wait_for / .hover / .press / .select_option` (also on `Tab`, `Page`, `Frame`) | Input with human timing, as trusted events: clicks, keys, shortcuts, hovering, `<select>` |
| `b.set_input_files / .downloads / .clear_downloads / .wait_for_download` | Native file uploads (local paths or in-memory bytes/base64) & download stream capture |
| `b.frames() / .frame(...) -> Frame` (`Frame.eval_json`, `AsyncFrame.eval_json`) | Unified same-origin, `srcdoc`, nested & cross-origin `<iframe>` targeting |
| `b.new_tab / .tabs / .tab / .active_tab / .activate_tab / .close_tab` | Multi-tab `BrowserContext` (shared CookieJar + `localStorage` + `SubresourceCache`) |
| `with b.capture(pattern, ...) as cap:` · `with b.capture_ws(pattern, ...) as ws:` | Scoped temporary HTTP / WebSocket capture rules (`cap.json_responses()`, `ws.json_frames()`, `.wait()`) with automatic non-destructive cleanup |
| `b.set_network_rules / .network_rules / .captured_responses / .wait_for_response / .captured_ws_frames / .wait_for_ws_frame / .request / .bandwidth_stats` | Pure-Rust HTTP & WebSocket capture, blocking/mocking, V8-free HTTP, bandwidth meter |
| `b.subresource_cache_stats() / .clear_subresource_cache()` | Per-instance cross-tab immutable asset cache (`64 MiB` / `4,096` entries) |
| `b.export_state() / .import_state(json) / .save_state() / .info() / .close(save_state=False)` | Session persistence & lifecycle |
| `AsyncBrowser`, `AsyncTab`, `AsyncPage`, `AsyncFrame`, `CaptureSession`, `AsyncCaptureSession`, `WsCaptureSession`, `AsyncWsCaptureSession` | Python 3.8+ `asyncio` wrappers & scoped HTTP/WS capture sessions |
| `ChromiaError`, `NavigationTimeoutError`, `EvaluateTimeoutError`, `WaitTimeoutError`, `ElementNotFoundError`, `FrameNotFoundError`, `TabNotFoundError` | Typed exception hierarchy (subclasses of `RuntimeError`) |
| `Verdict.PASS / THIN_SHELL / RENDER_INCOMPLETE / EDGE_BLOCK / SENSOR_FAIL / CHALLENGE_INCOMPLETE` | Honest render outcome enum |

## Ergonomic Sugar (`eval_json`, `capture()`, `capture_ws()`)

```python
from chromia import Browser, Profile

with Browser(profile=Profile.chrome()) as browser:
    with browser.capture("*/api/items*", content_types=["application/json"]) as cap:
        with browser.capture_ws("*/ws/feed*", direction="inbound") as ws:
            page = browser.navigate("https://example.com/shop", wait_for_network_idle_ms=400)
            items = cap.json_responses()      # parsed JSON list; rule auto-removed on exit
            events = ws.json_frames()         # parsed WS JSON frames; rule auto-removed on exit
    meta = page.eval_json("({ title: document.title, links: document.links.length })")
    child = page.frame(selector="iframe#widget").eval_json("({ ok: true })")
```

## Playwright → Chromia Cheatsheet

| Playwright (Python) | Chromia (Python) |
| --- | --- |
| `page.goto(url, wait_until="networkidle")` | `browser.navigate(url, wait_for_network_idle_ms=500)` |
| `page.evaluate(...)` / `eval_on_selector(...)` | `page.eval_json("({ title: document.title })")` *(a page that changes `JSON.stringify` cannot change the result; also `await_promise=True`)* |
| `page.locator(".card").nth(-1).locator("a")` | `page.locator(".card").last.locator("a")` *(chainable `.nth()`, `.first`, `.filter(has_text=..., visible_only=True)`, `.strict()`)* |
| `loc.count()` / `loc.is_visible()` / `loc.bounding_box()` | `loc.count()` / `loc.is_visible()` / `loc.bounding_box()` / `loc.inspect()` / `loc.element_handle()` *(an `ElementHandle` notices when its element is gone)* |
| Multi-card DOM scraping loops | `page.extract(base_selector=".card", fields={...})` *(everything in one call, with nested lists and pagination)* |
| `page.expect_response("**/api/*")` | `browser.wait_for_response(url_pattern="*/api/*")` or `with browser.capture("*/api/*") as cap:` |
| `context.request.get(url)` | `browser.request(url)` *(V8-free; shares TLS/H2, proxy & `HttpOnly` cookies)* |
| `click` / `fill` / `hover` / `press` / `select_option` | `loc.click` / `loc.type_text(..., clear=True)` / `loc.hover` / `loc.press` / `loc.select_option` *(or `page.*`)* |
| `page.set_input_files("#up", files)` | `page.set_input_files("#up", files)` *(paths/bytes in SDK; base64 over REST/WS)* |
| `page.expect_download()` | `browser.wait_for_download(filename_pattern="*.csv")` / `browser.downloads()` |
| `page.frame_locator("iframe#pay")` | `page.frame(selector="iframe#pay")` *(same-origin, `srcdoc`, nested & cross-origin)* |
| `page.on("websocket", ...)` | `with browser.capture_ws("*/ws*") as ws:` / `browser.wait_for_ws_frame(...)` |
| `context.new_page()` | `browser.new_tab(url)` *(shared `CookieJar`, `localStorage`, `IndexedDB`, `SubresourceCache`)* |

Complete PEP 561 type stubs ship inside `chromia/_native.pyi` (`py.typed`).
For full engine architecture, REST/WebSocket control plane, and benchmarks, see
the [repository docs](https://github.com/tiwe0/Chromia/tree/main/docs).

Dual-licensed under **[GNU AGPL v3.0 or later (`AGPL-3.0-or-later`)](https://github.com/tiwe0/Chromia/blob/main/LICENSE)** and a **[Commercial / OEM License](https://github.com/tiwe0/Chromia/blob/main/COMMERCIAL_LICENSE.md)**. Upstream `browser_oxide` MIT and Apache-2.0 notices are preserved in [`THIRD_PARTY_NOTICES.md`](https://github.com/tiwe0/Chromia/blob/main/THIRD_PARTY_NOTICES.md).
