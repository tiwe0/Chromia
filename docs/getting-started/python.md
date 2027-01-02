# Getting Started (Python)

> **Language**: English | [简体中文](../zh-CN/getting-started/python.md)

Official Python bindings (`chromia` `v0.3.4`, Python 3.8+) for the Chromia
stealth headless browser engine — built from scratch in Rust with BoringSSL
TLS/HTTP2, V8 158 (100% native WebIDL), multi-tab `SharedBrowserContext`,
pure-Rust HTTP/WS/download capture, Σ-Λ humanized interactions, and unified
`iframe` targeting. No Chromium process, no CDP driver.

## 1. Install

```bash
pip install chromia
```

Prebuilt `cp38-abi3` wheels are published to PyPI for **macOS Apple Silicon**,
**macOS Intel**, **Windows x64**, **Linux x86_64 (`manylinux`, glibc)**, and
**Linux ARM64 (`manylinux`, glibc)** (`requires-python >= 3.8`).

To build from source (prebuilt V8 158 links directly on macOS, Windows, and
Linux `x86_64`/`aarch64` — install `libfontconfig1-dev`, `libfreetype6-dev`,
`cmake`, `clang`, and `libclang-dev` on Debian/Ubuntu):

```bash
git clone https://github.com/tiwe0/Chromia && cd Chromia
python -m venv .venv && source .venv/bin/activate
pip install maturin
maturin develop --release -m crates/chromia_py/Cargo.toml
```

## 2. Sync Quickstart (`Browser`, `Tab`, `Page`, `Frame`)

```python
from chromia import Browser, Profile, Verdict

with Browser(
    profile=Profile.chrome_160_windows(),
    block_resource_types=["image", "media", "font"],
) as browser:
    page = browser.navigate(
        "https://news.ycombinator.com",
        timeout_ms=30_000,
        wait_for_selector=".athing",
        wait_for_network_idle_ms=400,
    )
    print(page.title, page.verdict)

    if page.verdict == Verdict.PASS:
        # Native V8 C++ v8::json::stringify (zero JS IIFE wrapper, immune to tampered JSON.stringify)
        meta = page.eval_json("({ ua: navigator.userAgent, first: document.querySelector('.titleline > a')?.textContent })")
        print(meta)

    # Multi-tab sharing: CookieJar, localStorage, IndexedDB & SubresourceCache
    tab2 = browser.new_tab("https://example.com", name="secondary")
    print(tab2.tab_id, browser.subresource_cache_stats())
    tab2.close()
```

`page.html` and `page.text` hold the page as it was after the load. If you do not
need them, `navigate(..., include_html=False, include_text=False)` leaves them
empty, which saves CPU time on long pages.

## 3. Asyncio API (`AsyncBrowser`, `AsyncTab`, `AsyncPage`, `AsyncFrame`)

Every blocking Rust call releases the Python GIL (`py.detach`), and the async
wrappers use `loop.run_in_executor` (zero `asyncio.to_thread`, strict Python
3.8+ compatibility) so concurrent navigations, `wait_for_response`,
`wait_for_ws_frame`, and `wait_for_download` run in true parallel:

```python
import asyncio
from chromia import AsyncBrowser, Profile

async def main() -> None:
    async with AsyncBrowser(profile=Profile.chrome()) as browser:
        page = await browser.navigate("https://example.com", timeout_ms=15_000)
        data = await page.eval_json("Promise.resolve({ ok: true, title: document.title })", await_promise=True)
        print(data)

        async with browser.capture("*/api/items*", content_types=["application/json"]) as cap:
            await browser.navigate("https://example.com")
            items = await cap.json_responses()
            print(items)

asyncio.run(main())
```

## 4. Native `eval_json`, Fluent `Locator` / `ElementHandle`, Batch `extract` & Capture Sugar

- **`eval_json(js, *, await_promise=False, timeout_ms=None)`** (alias for native
  `evaluate_json`): Available on `Browser`, `Tab`, `Page`, `Frame`, and all
  `Async*` counterparts. Executes directly in V8 and serializes via native C++
  `v8::json::stringify` (zero JS IIFE wrapping, immune to page-side
  `window.JSON.stringify` tampering, zero `globalThis` leakage; `undefined` /
  `null` → `None`; wrap JS object literals in parentheses like `"({ ok: 1 })"`).
- **Fluent `Locator` / `AsyncLocator` & ABA-proof `ElementHandle` / `AsyncElementHandle`**:
  Call `.locator(selector, *, nth=None, has_text=None, visible_only=False, strict=False)`
  on `Browser`, `Tab`, `Page`, or `Frame` (and async equivalents). Chain
  `.locator(sub)`, `.nth(i)` (including `-1`), `.first`, `.last`,
  `.filter(has_text=..., visible_only=...)`, and `.strict(True)`; inspect with
  `.count()`, `.inspect()`, `.text()`, `.get_attribute(name)`, `.bounding_box()`,
  `.is_visible()`, `.scroll_into_view()`, or pin an ABA/navigation-proof handle
  via `.element_handle()`; interact with native Σ-Λ `.click()`, `.hover()`,
  `.type_text()`, `.press()`, `.select_option()`, and `.wait_for(...)`.
- **Single-shot zero-eval `extract(spec)`**: Available on `Browser`, `Tab`,
  `Page`, `Frame`, and `Async*` counterparts (accepts a spec `dict` or keyword
  shorthand `extract(fields=..., base_selector=..., offset=0, limit=None)`),
  returning `{"items", "matched_count", "returned_count", "truncated"}` with 13
  field kinds and contextual `nested` / `list` extraction.
- **`with browser.capture(url_pattern, ...) as cap:`** (and `async with`):
  Installs a temporary HTTP `CaptureRule` without disturbing existing rules or
  policies, exposes `cap.responses()`, `cap.json_responses()`, and `cap.wait()`,
  and always removes the rule on exit without masking user exceptions.
- **`with browser.capture_ws(url_pattern, *, direction=None, payload_pattern=None, include_binary=False, max_payload_bytes=None) as ws:`** (and `async with`):
  Same non-destructive, exception-safe lifecycle for WebSocket bypass
  capture (`ws.frames()`, `ws.json_frames()`, `ws.wait()`).
- **Wildcard glob normalization**: String patterns containing `*` (for example
  `"*/api/*"` or `"*.csv"`) automatically normalize to `{"glob": ...}` across
  `capture`, `capture_ws`, `wait_for_response`, `wait_for_ws_frame`,
  `downloads`, and `wait_for_download`; plain strings without `*` become
  `{"substring": ...}`; explicit tagged dicts (`{"substring"|"glob"|"regex": ...}`)
  pass through verbatim.

## 5. Interactions, Files, Downloads & Unified `iframe` Targeting

```python
from chromia import Browser, Profile

with Browser(profile=Profile.chrome()) as browser:
    page = browser.navigate("https://example.com/form")

    # Native Σ-Λ interactions (emit isTrusted === true events)
    page.hover("#account-menu")
    page.type_text("#email", "alice@example.com", clear=True)
    page.press("Control+A", selector="#email")
    page.select_option("#country", label="Japan")
    page.click("#submit")
    page.wait_for(selector="#confirmation", timeout_ms=5_000)

    # Native <input type="file"> upload & download stream capture
    page.set_input_files(
        "#upload",
        [
            "/tmp/local-report.pdf",
            {"name": "memo.txt", "mime_type": "text/plain", "content": b"hello"},
        ],
    )
    page.click("#export-csv")
    dl = browser.wait_for_download(filename_pattern="*.csv", timeout_ms=10_000)
    print(dl["suggested_filename"], dl["size_bytes"])

    # Fluent Locator, ABA-proof ElementHandle & zero-eval batch extract
    card = page.locator(".card").filter(has_text="Pro", visible_only=True).last
    if card.count() > 0:
        buy_btn = card.locator("a.buy").strict()
        handle = buy_btn.element_handle()
        if handle.is_valid():
            handle.scroll_into_view()
            handle.click()

    catalog = page.extract(
        base_selector=".card",
        limit=20,
        fields={
            "sku": {"kind": "attr", "attribute": "data-sku"},
            "title": {"selector": ".title", "kind": "text"},
            "tags": {"selector": ".tag", "kind": "list", "fields": {"label": {"kind": "text"}}},
        },
    )
    print(catalog["matched_count"], catalog["items"])

    # Same-origin, srcdoc, nested & cross-origin <iframe> targeting
    for f in page.frames():
        print(f.frame_id, f.name, f.same_origin, f.url)
    checkout = page.frame(selector_chain=["iframe#outer", "iframe#checkout"])
    total = checkout.eval_json("document.querySelector('.total')?.textContent")
    checkout.click("button.pay")

    # V8-free HTTP request sharing TLS/H2, proxy & HttpOnly cookies
    api = browser.request("https://example.com/api/me")
    print(api["status"], browser.bandwidth_stats())
```

## 6. Profiles, Verdicts & Typed Exceptions

```python
Profile.chrome()                         # Chrome 160 / macOS (default)
Profile.chrome_160_windows()             # Chrome 160 / Windows
Profile.chrome_160_linux()               # Chrome 160 / Linux
Profile.firefox()                        # Firefox 135 / macOS
Profile.iphone()                         # Safari 18 / iPhone 15 Pro
Profile.pixel()                          # Chrome 160 / Pixel 9 Pro
Profile.from_preset("chrome_160_jp")     # explicit preset (legacy chrome_148_* aliases accepted)
Profile.from_file("my_profile.yaml")     # custom YAML or JSON profile
```

`Page.verdict` compares equal to `Verdict.PASS`, `THIN_SHELL`,
`RENDER_INCOMPLETE`, `EDGE_BLOCK`, `SENSOR_FAIL`, and `CHALLENGE_INCOMPLETE`.

All engine errors inherit from `ChromiaError(RuntimeError)` with proxy
credentials automatically redacted: `NavigationTimeoutError`,
`EvaluateTimeoutError`, `WaitTimeoutError`, `ElementNotFoundError`,
`FrameNotFoundError`, `TabNotFoundError`, `StrictModeError`, and
`StaleElementError`.

## Next Steps

- [`python/README.md`](../../python/README.md) — full Python API table & Playwright→Chromia cheatsheet
- [`python/examples/async_crawler.py`](../../python/examples/async_crawler.py) & [`python/examples/scrapy_middleware.py`](../../python/examples/scrapy_middleware.py) — production crawler & Scrapy examples
- [guides/network-and-files.md](../guides/network-and-files.md) — HTTP/WS capture, mocking, `SubresourceCache`, uploads & downloads
- [guides/interactions-and-iframes.md](../guides/interactions-and-iframes.md) — multi-tab, Σ-Λ actions & unified `iframe` targeting
- [guides/profiles.md](../guides/profiles.md) · [guides/challenges.md](../guides/challenges.md) · [guides/stealth-faq.md](../guides/stealth-faq.md)
