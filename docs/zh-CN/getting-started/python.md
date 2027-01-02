# 快速上手（Python）

> **语言**：[English](../../getting-started/python.md) | 简体中文

**Chromia** 官方 Python 绑定（`chromia` `v0.3.4`，支持 Python 3.8+）——底层由 Rust 从零实现的隐匿无头浏览器引擎驱动，内置 BoringSSL TLS/HTTP2、V8 158（100% 原生 WebIDL）、多标签页 `SharedBrowserContext`、纯 Rust HTTP/WS/下载捕获、Σ-Λ 拟人交互以及统一 `iframe` 定位。无需 Chromium 进程，也不依赖 CDP 驱动。

## 1. 安装

```bash
pip install chromia
```

PyPI 提供适用于 **macOS Apple Silicon**、**macOS Intel**、**Windows x64**、**Linux x86_64（`manylinux`，glibc）** 与 **Linux ARM64（`manylinux`，glibc）** 的预编译 `cp38-abi3` Wheel（`requires-python >= 3.8`）。

如需从源码编译（预编译 V8 158 在 macOS、Windows 与 Linux `x86_64`/`aarch64` 上均可直接链接；Debian/Ubuntu 需安装 `libfontconfig1-dev`、`libfreetype6-dev`、`cmake`、`clang` 与 `libclang-dev`）：

```bash
git clone https://github.com/tiwe0/Chromia && cd Chromia
python -m venv .venv && source .venv/bin/activate
pip install maturin
maturin develop --release -m crates/chromia_py/Cargo.toml
```

## 2. 同步快速上手（`Browser`、`Tab`、`Page`、`Frame`）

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
        # 原生 V8 C++ v8::json::stringify 序列化（零 JS IIFE 包装，免疫被篡改的 JSON.stringify）
        meta = page.eval_json("({ ua: navigator.userAgent, first: document.querySelector('.titleline > a')?.textContent })")
        print(meta)

    # 多标签页共享：CookieJar、localStorage、IndexedDB 与 SubresourceCache
    tab2 = browser.new_tab("https://example.com", name="secondary")
    print(tab2.tab_id, browser.subresource_cache_stats())
    tab2.close()
```

`page.html` 与 `page.text` 保存页面加载完成时的内容。不需要时传入 `navigate(..., include_html=False, include_text=False)`，两者为空，长页面可节省 CPU 时间。

## 3. Asyncio 异步接口（`AsyncBrowser`、`AsyncTab`、`AsyncPage`、`AsyncFrame`）

所有阻塞 Rust 调用均释放 Python GIL（`py.detach`），异步封装基于 `loop.run_in_executor` 实现（零 `asyncio.to_thread`，严格兼容 Python 3.8+），支持并发导航、`wait_for_response`、`wait_for_ws_frame` 与 `wait_for_download`：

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

## 4. 原生 `eval_json`、流式 `Locator` / `ElementHandle`、批量 `extract` 与捕获语法糖

- **`eval_json(js, *, await_promise=False, timeout_ms=None)`**（原生 `evaluate_json` 别名）：同步的 `Browser`、`Tab`、`Page`、`Frame` 及全部 `Async*` 对应类均已提供。直接在 V8 C++ 层通过 `v8::json::stringify` 序列化结果（零 JS IIFE 包装、免疫页面篡改 `window.JSON.stringify`、零 `globalThis` 泄漏；`undefined` / `null` → `None`；JS 对象字面量请用括号包裹，如 `"({ ok: 1 })"`）。
- **流式 `Locator` / `AsyncLocator` 与防 ABA `ElementHandle` / `AsyncElementHandle`**：在 `Browser`、`Tab`、`Page`、`Frame`（及异步类）上调用 `.locator(selector, *, nth=None, has_text=None, visible_only=False, strict=False)`。支持链式 `.locator(sub)`、`.nth(i)`（支持 `-1`）、`.first`、`.last`、`.filter(has_text=..., visible_only=...)`、`.strict(True)`；支持 `.count()`、`.inspect()`、`.text()`、`.get_attribute(name)`、`.bounding_box()`、`.is_visible()`、`.scroll_into_view()` 与 `.element_handle()`；以及原生 Σ-Λ `.click()`、`.hover()`、`.type_text()`、`.press()`、`.select_option()`、`.wait_for(...)`。
- **单次零 `eval` 批量提取 `extract(spec)`**：在 `Browser`、`Tab`、`Page`、`Frame` 及 `Async*` 类上均可用（支持完整规格字典或关键字简写 `extract(fields=..., base_selector=..., offset=0, limit=None)`），支持 13 种字段类型与上下文 `nested` / `list`，返回 `{"items", "matched_count", "returned_count", "truncated"}`。
- **`with browser.capture(url_pattern, ...) as cap:`**（及 `async with`）：无损注入临时 HTTP `CaptureRule`（保留现有规则与策略），提供 `cap.responses()`、`cap.json_responses()` 与 `cap.wait()`，退出作用域时必定清理且不掩盖业务异常。
- **`with browser.capture_ws(url_pattern, *, direction=None, payload_pattern=None, include_binary=False, max_payload_bytes=None) as ws:`**（及 `async with`）：为 WebSocket 旁路捕获提供同样的无损、异常安全上下文管理（`ws.frames()`、`ws.json_frames()`、`ws.wait()`）。
- **通配符 Glob 自动归一化**：在 `capture`、`capture_ws`、`wait_for_response`、`wait_for_ws_frame`、`downloads` 与 `wait_for_download` 中，含 `*` 的字符串（如 `"*/api/*"`、`"*.csv"`）会自动转换为 `{"glob": ...}`；不含 `*` 的普通字符串转换为 `{"substring": ...}`；显式带标签字典（`{"substring"|"glob"|"regex": ...}`）则原样透传。

## 5. 交互、文件上传下载与统一 `iframe` 定位

```python
from chromia import Browser, Profile

with Browser(profile=Profile.chrome()) as browser:
    page = browser.navigate("https://example.com/form")

    # 原生 Σ-Λ 交互（触发 isTrusted === true 事件）
    page.hover("#account-menu")
    page.type_text("#email", "alice@example.com", clear=True)
    page.press("Control+A", selector="#email")
    page.select_option("#country", label="Japan")
    page.click("#submit")
    page.wait_for(selector="#confirmation", timeout_ms=5_000)

    # 原生 <input type="file"> 注入与下载流捕获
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

    # 流式 Locator、防 ABA ElementHandle 与零 eval 批量 extract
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

    # 统一操控同源、srcdoc、嵌套与跨域 <iframe>
    for f in page.frames():
        print(f.frame_id, f.name, f.same_origin, f.url)
    checkout = page.frame(selector_chain=["iframe#outer", "iframe#checkout"])
    total = checkout.eval_json("document.querySelector('.total')?.textContent")
    checkout.click("button.pay")

    # 免 V8 HTTP 请求（共享 TLS/H2、代理与 HttpOnly Cookie）
    api = browser.request("https://example.com/api/me")
    print(api["status"], browser.bandwidth_stats())
```

## 6. 预设档案、渲染判定与类型化异常

```python
Profile.chrome()                         # Chrome 160 / macOS（默认）
Profile.chrome_160_windows()             # Chrome 160 / Windows
Profile.chrome_160_linux()               # Chrome 160 / Linux
Profile.firefox()                        # Firefox 135 / macOS
Profile.iphone()                         # Safari 18 / iPhone 15 Pro
Profile.pixel()                          # Chrome 160 / Pixel 9 Pro
Profile.from_preset("chrome_160_jp")     # 按名称加载预设（兼容 chrome_148_* 旧别名）
Profile.from_file("my_profile.yaml")     # 加载自定义 YAML 或 JSON 档案
```

`Page.verdict` 可直接与 `Verdict.PASS`、`THIN_SHELL`、`RENDER_INCOMPLETE`、`EDGE_BLOCK`、`SENSOR_FAIL` 及 `CHALLENGE_INCOMPLETE` 比较。

所有引擎异常均继承自 `ChromiaError(RuntimeError)` 并自动脱敏代理凭据：`NavigationTimeoutError`、`EvaluateTimeoutError`、`WaitTimeoutError`、`ElementNotFoundError`、`FrameNotFoundError`、`TabNotFoundError`、`StrictModeError` 与 `StaleElementError`。

## 下一步阅读

- [`python/README.md`](../../../python/README.md) — 完整 Python API 速览与 Playwright→Chromia 对照速查表
- [`python/examples/async_crawler.py`](../../../python/examples/async_crawler.py) 与 [`python/examples/scrapy_middleware.py`](../../../python/examples/scrapy_middleware.py) — 生产级异步爬虫与 Scrapy 下载中间件示例
- [guides/network-and-files.md](../guides/network-and-files.md) — HTTP/WS 捕获、Mock、`SubresourceCache`、上传与下载
- [guides/interactions-and-iframes.md](../guides/interactions-and-iframes.md) — 多标签页、Σ-Λ 交互与统一 `iframe` 定位
- [guides/profiles.md](../guides/profiles.md) · [guides/challenges.md](../guides/challenges.md) · [guides/stealth-faq.md](../guides/stealth-faq.md)
