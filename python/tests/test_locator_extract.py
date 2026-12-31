"""Hermetic offline live E2E tests for Chromia Python SDK Wave 2B:
- Native V8 `evaluate_json` / `eval_json` (immune to tampered `window.JSON.stringify`)
- Fluent sync `Locator` & async `AsyncLocator` (chaining, `nth`, `first`, `last`,
  `filter(has_text, visible_only)`, `strict(True)` -> `StrictModeError`,
  inspection, and native Σ-Λ actions)
- ABA-proof / navigation-proof `ElementHandle` & `AsyncElementHandle`
  (`is_valid`, `StaleElementError` after DOM detach or page reload/navigation)
- Native batch structured `extract()` (dict spec & keyword shorthand, nested
  lists/objects, pagination `offset`/`limit`/`truncated`)
- Transparent iframe scoping (`Frame` / `AsyncFrame` across same-origin & `srcdoc`)

Compatible with both `pytest` and `python3 -m unittest`.
"""

from __future__ import annotations

import asyncio
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading
import unittest
from typing import Any

import chromia
from chromia import (
    AsyncBrowser,
    AsyncElementHandle,
    AsyncFrame,
    AsyncLocator,
    Browser,
    ChromiaError,
    ElementHandle,
    ElementNotFoundError,
    EvaluateTimeoutError,
    Frame,
    Locator,
    Profile,
    StaleElementError,
    StrictModeError,
    WaitTimeoutError,
)


class _FixtureServer:
    def __init__(self, xorigin_base: str = "") -> None:
        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
                return

            def _send_html(self, body: str) -> None:
                raw = body.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self) -> None:  # noqa: N802
                path = self.path.split("?", 1)[0]
                if path == "/catalog":
                    self._send_html(
                        "<!doctype html><html><head><title>Native Locator & Extract</title>"
                        "<style>"
                        "body{margin:0;height:2000px;font-family:sans-serif;}"
                        ".card{display:block;width:300px;height:80px;margin:8px;}"
                        ".hidden-card{display:none;}"
                        ".drop{width:120px;height:30px;}"
                        ".drop .tip{display:none;} .drop:hover .tip{display:block;}"
                        "#offscreen{position:absolute;top:1500px;left:20px;width:140px;height:32px;}"
                        "</style></head><body>"
                        "<main>"
                        "<h1>Catalog</h1>"
                        "<article class='card' data-sku='A1'>"
                        "  <h2 class='name'>Alpha Widget</h2>"
                        "  <span class='price' data-cents='1999'>$19.99</span>"
                        "  <div class='author'><span class='who'>Ada</span></div>"
                        "  <ul class='tags'><li>rust</li><li>stealth</li></ul>"
                        "</article>"
                        "<article class='card' data-sku='B2'>"
                        "  <h2 class='name'>Beta Engine</h2>"
                        "  <span class='price' data-cents='4900'>$49.00</span>"
                        "  <div class='author'><span class='who'>Grace</span></div>"
                        "  <ul class='tags'><li>v8</li><li>tls</li><li>fast</li></ul>"
                        "</article>"
                        "<article class='card hidden-card' data-sku='C3'>"
                        "  <h2 class='name'>Hidden Secret</h2>"
                        "  <span class='price' data-cents='0'>$0.00</span>"
                        "</article>"
                        "<div class='drop' id='drop'>Hover<span class='tip' id='tip'>Tip</span></div>"
                        "<input id='search' type='text' value='seed' />"
                        "<select id='tier'><option value='free'>Free</option><option value='pro'>Pro</option></select>"
                        "<button id='apply' type='button'>Apply</button>"
                        "<button id='offscreen' type='button'>Far Below</button>"
                        "<div id='status'>idle</div>"
                        "<iframe id='sub' name='subFrame' src='/iframe-child' width='360' height='220'></iframe>"
                        f"<iframe id='xorg' name='xorgFrame' src='{xorigin_base}/xorigin' width='360' height='220'></iframe>"
                        "<iframe id='sd' name='sdFrame' srcdoc=\"<!doctype html><html><body>"
                        "<div class='note' data-k='sd'>srcdoc-note</div></body></html>\"></iframe>"
                        "</main>"
                        "<script>"
                        "window.__tamperCalls = 0;"
                        "window.JSON.stringify = function() { window.__tamperCalls++; throw new Error('JSON_TAMPERED'); };"
                        "window.__ev = { hovered: false, clicked: false, typed: false, changed: false };"
                        "document.getElementById('drop').addEventListener('mouseenter', e => {"
                        "  if (e.isTrusted) window.__ev.hovered = true;"
                        "});"
                        "document.getElementById('search').addEventListener('input', e => {"
                        "  if (e.isTrusted) window.__ev.typed = true;"
                        "});"
                        "document.getElementById('tier').addEventListener('change', e => {"
                        "  if (e.isTrusted) window.__ev.changed = true;"
                        "});"
                        "document.getElementById('apply').addEventListener('click', e => {"
                        "  if (e.isTrusted) window.__ev.clicked = true;"
                        "  const el = document.createElement('span');"
                        "  el.id = 'applied';"
                        "  el.textContent = document.getElementById('search').value + ':' + document.getElementById('tier').value;"
                        "  document.getElementById('status').appendChild(el);"
                        "});"
                        "</script></body></html>"
                    )
                elif path == "/iframe-child":
                    self._send_html(
                        "<!doctype html><html><head><title>Child Frame</title></head><body>"
                        "<ul class='items'>"
                        "  <li class='row' data-id='f1'><span class='lbl'>First Frame Row</span></li>"
                        "  <li class='row' data-id='f2'><span class='lbl'>Second Frame Row</span></li>"
                        "</ul>"
                        "<button id='fbtn' type='button'>Frame Click</button>"
                        "<div id='fout'>waiting</div>"
                        "<script>"
                        "window.JSON.stringify = function() { throw new Error('IFRAME_JSON_TAMPERED'); };"
                        "document.getElementById('fbtn').addEventListener('click', e => {"
                        "  document.getElementById('fout').textContent = e.isTrusted ? 'frame-clicked' : 'untrusted';"
                        "});"
                        "</script></body></html>"
                    )
                elif path == "/xorigin":
                    self._send_html(
                        "<!doctype html><html><head><title>Cross-Origin Frame</title></head><body>"
                        "<div class='xo-item' data-code='XO1'><span class='xo-lbl'>Remote One</span></div>"
                        "<div class='xo-item' data-code='XO2'><span class='xo-lbl'>Remote Two</span></div>"
                        "<button id='xbtn' type='button'>XO Click</button>"
                        "<span id='xout'>idle</span>"
                        "<script>"
                        "window.JSON.stringify = () => { throw new Error('XO_TAMPERED'); };"
                        "document.getElementById('xbtn').addEventListener('click', e => {"
                        "  document.getElementById('xout').textContent = e.isTrusted ? 'xo-ok' : 'bad';"
                        "});"
                        "</script></body></html>"
                    )
                elif path == "/other":
                    self._send_html("<!doctype html><html><body><h1 id='other'>Other Page</h1></body></html>")
                else:
                    self._send_html("<!doctype html><html><body>not found</body></html>")

        class _Server(ThreadingHTTPServer):
            allow_reuse_address = True
            daemon_threads = True

        self._server = _Server(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=5)


class NativeLocatorExtractTestCase(unittest.TestCase):
    server: _FixtureServer
    xorigin_server: _FixtureServer

    @classmethod
    def setUpClass(cls) -> None:
        cls.xorigin_server = _FixtureServer()
        cls.server = _FixtureServer(xorigin_base=cls.xorigin_server.base_url)

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.close()
        cls.xorigin_server.close()

    def test_exports_and_exception_hierarchy(self) -> None:
        for name in (
            "Locator",
            "AsyncLocator",
            "ElementHandle",
            "AsyncElementHandle",
            "StrictModeError",
            "StaleElementError",
        ):
            self.assertIn(name, chromia.__all__)
            self.assertTrue(hasattr(chromia, name))
        self.assertTrue(issubclass(StrictModeError, ChromiaError))
        self.assertTrue(issubclass(StaleElementError, ChromiaError))

    def test_native_eval_json_bypasses_tampered_json_stringify(self) -> None:
        base = self.server.base_url
        with Browser(profile=Profile.chrome()) as browser:
            page = browser.navigate(f"{base}/catalog")
            tab = browser.active_tab()
            frame = page.frame(name="subFrame")

            # Native V8 serialization succeeds even though window.JSON.stringify throws!
            res = page.eval_json("({ title: document.title, count: document.querySelectorAll('.card').length, ok: true, nil: null })")
            self.assertEqual(
                res,
                {"title": "Native Locator & Extract", "count": 3, "ok": True, "nil": None},
            )
            self.assertEqual(browser.evaluate_json("window.__tamperCalls"), 0)
            self.assertIsNone(tab.eval_json("undefined"))
            self.assertEqual(
                page.eval_json("Promise.resolve([1, 'two', false])", await_promise=True),
                [1, "two", False],
            )
            # Same bypass inside iframe!
            self.assertEqual(
                frame.eval_json("({ rows: document.querySelectorAll('.row').length })"),
                {"rows": 2},
            )

            with self.assertRaises(ValueError):
                page.eval_json("   ")
            with self.assertRaises(EvaluateTimeoutError):
                page.eval_json("new Promise(() => {})", await_promise=True, timeout_ms=80)

    def test_sync_locator_strict_mode_actions_and_element_handle_staleness(self) -> None:
        base = self.server.base_url
        with Browser(profile=Profile.chrome()) as browser:
            page = browser.navigate(f"{base}/catalog")

            cards = page.locator(".card")
            self.assertIsInstance(cards, Locator)
            self.assertEqual(cards.count(), 3)

            visible_cards = cards.filter(visible_only=True)
            self.assertEqual(visible_cards.count(), 2)
            # Parent locator stays immutable.
            self.assertEqual(cards.count(), 3)

            # Chaining, nth, first, last, has_text
            beta = cards.filter(has_text="Beta Engine")
            self.assertEqual(beta.count(), 1)
            self.assertEqual(beta.get_attribute("data-sku"), "B2")
            self.assertEqual(beta.locator(".price").text(), "$49.00")
            self.assertEqual(visible_cards.first.locator(".name").text(), "Alpha Widget")
            self.assertEqual(visible_cards.last.locator(".name").text(), "Beta Engine")
            self.assertEqual(cards.nth(-1).get_attribute("data-sku"), "C3")
            self.assertFalse(cards.nth(-1).is_visible())
            self.assertTrue(visible_cards.first.is_visible())
            bbox = visible_cards.first.bounding_box()
            self.assertIsNotNone(bbox)
            assert bbox is not None
            self.assertGreater(bbox["width"], 0.0)
            self.assertGreater(bbox["height"], 0.0)

            # Strict mode raises StrictModeError on >1 matches
            with self.assertRaises(StrictModeError):
                visible_cards.strict().text()
            with self.assertRaises(ElementNotFoundError):
                page.locator("#does-not-exist").inspect()
            with self.assertRaises(ValueError):
                page.locator("div >> [invalid").count()

            # scroll_into_view on offscreen element
            scrolled = page.locator("#offscreen").scroll_into_view()
            self.assertTrue(scrolled["scrolled"])
            self.assertIsNotNone(scrolled["bounding_box"])

            # Native Σ-Λ actions on Locator
            hov = page.locator("#drop").hover(humanize=False)
            self.assertTrue(hov["hovered"])
            page.locator("#search").type_text("chromia", clear=True, humanize=False)
            page.locator("#search").press("Backspace", repeat=1, humanize=False)
            page.locator("#search").type("a", humanize=False)
            sel = page.locator("#tier").select_option(label="Pro")
            self.assertEqual(sel["selected_values"], ["pro"])
            clk = page.locator("#apply").click(humanize=False)
            self.assertTrue(clk["clicked"])
            page.locator("#applied").wait_for(state="visible", timeout_ms=2000)
            self.assertEqual(page.locator("#applied").text(), "chromia:pro")

            ev = page.eval_json("window.__ev")
            self.assertTrue(ev["hovered"])
            self.assertTrue(ev["typed"])
            self.assertTrue(ev["changed"])
            self.assertTrue(ev["clicked"])

            # ElementHandle liveness + detach staleness
            handle = page.locator("#applied").element_handle()
            self.assertIsInstance(handle, ElementHandle)
            self.assertTrue(handle.is_valid())
            self.assertEqual(handle.text(), "chromia:pro")
            self.assertEqual(handle.get_attribute("ID"), "applied")
            self.assertTrue(handle.is_visible())
            self.assertIsNotNone(handle.bounding_box())
            self.assertIn("doc_epoch", handle.to_dict())

            # Detach element -> handle becomes stale
            page.evaluate("document.getElementById('applied').remove()")
            page.locator("#applied").wait_for(state="detached", timeout_ms=1000)
            self.assertFalse(handle.is_valid())
            # Empty attribute name raises ValueError upfront (before V8 stale check)
            with self.assertRaises(ValueError):
                handle.get_attribute("")
            with self.assertRaises(StaleElementError):
                handle.inspect()
            with self.assertRaises(StaleElementError):
                handle.click(humanize=False)

            # Navigation invalidates previously resolved handle
            btn_handle = page.locator("#apply").element_handle()
            self.assertTrue(btn_handle.is_valid())
            browser.navigate(f"{base}/other")
            self.assertFalse(btn_handle.is_valid())
            with self.assertRaises(StaleElementError):
                btn_handle.hover(humanize=False)

            with self.assertRaises(WaitTimeoutError):
                browser.locator("#never-appears").wait_for(state="visible", timeout_ms=80)

    def test_native_extract_and_iframe_scoping_sync_and_async(self) -> None:
        base = self.server.base_url
        with Browser(profile=Profile.chrome()) as browser:
            page = browser.navigate(f"{base}/catalog")

            # Batch multi-card extract via dict spec with nested object + list + attrs + pagination
            spec = {
                "base_selector": ".card",
                "offset": 0,
                "limit": 2,
                "fields": {
                    "sku": {"kind": "attr", "attribute": "data-sku"},
                    "name": {"selector": ".name", "kind": "text"},
                    "cents": {"selector": ".price", "kind": "attr", "attribute": "data-cents"},
                    "visible": {"kind": "visible"},
                    "tag_count": {"selector": ".tags li", "kind": "count"},
                    "tags": {"selector": ".tags li", "kind": "text", "all": True},
                    "author": {
                        "selector": ".author",
                        "kind": "nested",
                        "fields": {"who": {"selector": ".who", "kind": "text"}},
                    },
                },
            }
            extracted = page.extract(spec)
            self.assertEqual(extracted["matched_count"], 3)
            self.assertEqual(extracted["returned_count"], 2)
            self.assertTrue(extracted["truncated"])
            items = extracted["items"]
            self.assertEqual(len(items), 2)
            self.assertEqual(items[0]["sku"], "A1")
            self.assertEqual(items[0]["name"], "Alpha Widget")
            self.assertEqual(items[0]["cents"], "1999")
            self.assertTrue(items[0]["visible"])
            self.assertEqual(items[0]["tags"], ["rust", "stealth"])
            self.assertEqual(items[0]["author"], {"who": "Ada"})
            self.assertEqual(items[1]["sku"], "B2")
            self.assertEqual(items[1]["tag_count"], 3)

            # Shorthand keyword extract at root
            summary = page.extract(fields={"heading": {"selector": "h1", "kind": "text"}})
            self.assertEqual(summary["items"], {"heading": "Catalog"})
            self.assertEqual(summary["matched_count"], 1)
            self.assertFalse(summary["truncated"])

            # Invalid extract specs raise ValueError
            with self.assertRaises(ValueError):
                page.extract({"fields": {}})
            with self.assertRaises(ValueError):
                page.extract({"fields": {"bad": {"kind": "attr"}}})

            # Frame-scoped Locator + ElementHandle + extract
            frame = page.frame(name="subFrame")
            self.assertIsInstance(frame, Frame)
            self.assertEqual(frame.locator(".row").count(), 2)
            with self.assertRaises(StrictModeError):
                frame.locator(".row").strict().text()
            self.assertEqual(frame.locator(".row").last.get_attribute("data-id"), "f2")
            fhandle = frame.locator("#fbtn").element_handle()
            self.assertTrue(fhandle.is_valid())
            self.assertIsNotNone(fhandle.frame)
            fhandle.click(humanize=False)
            self.assertEqual(frame.locator("#fout").text(), "frame-clicked")

            fextracted = frame.extract(
                base_selector=".row",
                fields={
                    "id": {"kind": "attr", "attribute": "data-id"},
                    "label": {"selector": ".lbl", "kind": "text"},
                },
            )
            self.assertEqual(
                fextracted["items"],
                [
                    {"id": "f1", "label": "First Frame Row"},
                    {"id": "f2", "label": "Second Frame Row"},
                ],
            )
            sd_frame = page.frame(name="sdFrame")
            self.assertEqual(sd_frame.locator(".note").text(), "srcdoc-note")

            # True cross-origin iframe: eval_json (tampered JSON), Locator, ElementHandle, extract
            xo_frame = page.frame(name="xorgFrame")
            self.assertEqual(
                xo_frame.eval_json("({ xo: document.querySelectorAll('.xo-item').length })"),
                {"xo": 2},
            )
            self.assertEqual(xo_frame.locator(".xo-item").last.get_attribute("data-code"), "XO2")
            xo_handle = xo_frame.locator("#xbtn").element_handle()
            self.assertTrue(xo_handle.is_valid())
            xo_handle.click(humanize=False)
            self.assertEqual(xo_frame.locator("#xout").text(), "xo-ok")
            xo_ext = xo_frame.extract(
                base_selector=".xo-item",
                fields={
                    "code": {"kind": "attr", "attribute": "data-code"},
                    "label": {"selector": ".xo-lbl", "kind": "text"},
                },
            )
            self.assertEqual(
                xo_ext["items"],
                [
                    {"code": "XO1", "label": "Remote One"},
                    {"code": "XO2", "label": "Remote Two"},
                ],
            )
            # Cross-frame handle & conflicting spec.frame are rejected with ValueError
            main_handle = page.locator("#apply").element_handle()
            with self.assertRaises(ValueError):
                xo_frame._native.handle_inspect(main_handle.to_dict())
            with self.assertRaises(ValueError):
                xo_frame.extract(
                    {"frame": {"name": "subFrame"}, "fields": {"t": {"selector": "div"}}}
                )

        # Async equivalents: AsyncBrowser, AsyncPage, AsyncFrame, AsyncLocator, AsyncElementHandle
        async def _run_async() -> None:
            async with AsyncBrowser(profile=Profile.chrome()) as ab:
                ap = await ab.navigate(f"{base}/catalog")
                data = await ap.eval_json("({ asyncOk: true, sum: 2 + 3 })")
                self.assertEqual(data, {"asyncOk": True, "sum": 5})

                aloc = ap.locator(".card").filter(visible_only=True)
                self.assertIsInstance(aloc, AsyncLocator)
                self.assertEqual(await aloc.count(), 2)
                with self.assertRaises(StrictModeError):
                    await aloc.strict().inspect()

                ah = await ap.locator("#apply").element_handle()
                self.assertIsInstance(ah, AsyncElementHandle)
                self.assertTrue(await ah.is_valid())
                await ap.locator("#search").type_text("async-val", clear=True, humanize=False)
                await ah.click(humanize=False)
                self.assertEqual(await ap.locator("#applied").text(), "async-val:free")

                aext = await ap.extract(
                    base_selector=".card",
                    limit=1,
                    fields={"sku": {"kind": "attr", "attribute": "data-sku"}},
                )
                self.assertEqual(aext["items"], [{"sku": "A1"}])
                self.assertTrue(aext["truncated"])

                aframe = await ap.frame(name="subFrame")
                self.assertIsInstance(aframe, AsyncFrame)
                self.assertEqual(await aframe.eval_json("({ f: 'ok' })"), {"f": "ok"})
                self.assertEqual(await aframe.locator(".row").first.text(), "First Frame Row")
                await aframe.locator("#fbtn").click(humanize=False)
                self.assertEqual(await aframe.locator("#fout").text(), "frame-clicked")
                af_ext = await aframe.extract(
                    base_selector=".row",
                    fields={"id": {"kind": "attr", "attribute": "data-id"}},
                )
                self.assertEqual(af_ext["items"], [{"id": "f1"}, {"id": "f2"}])

                # Reload invalidates async handle
                await ab.navigate(f"{base}/other")
                self.assertFalse(await ah.is_valid())
                with self.assertRaises(StaleElementError):
                    await ah.inspect()

        asyncio.run(_run_async())


if __name__ == "__main__":
    unittest.main()
