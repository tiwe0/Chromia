"""Hermetic offline integration tests for the aligned Chromia Python SDK.

Runs directly in GitHub `Python wheels` CI on macOS and Windows after maturin
installs the compiled wheel (zero external internet access). Uses stdlib
`http.server.ThreadingHTTPServer` to verify:
- Full module surface, `__version__`, and typed exception hierarchy
- Multi-tab `BrowserContext` (shared cookies & `localStorage`, `Tab`, `TabInfo`)
- Native Σ-Λ actions (`click`, `type_text`, `type`, `scroll`, `wait_for`)
- `evaluate(..., await_promise=True, timeout_ms=...)` + typed timeout/not-found errors
- Wave A network rules, JSON capture + `drain`, concurrent `wait_for_response`,
  resource-type & URL blocking, mock responses, V8-free `request()` + `HttpOnly`
  cookie sharing + binary `body_base64`, and `bandwidth_stats()`
- C1 per-instance cross-tab immutable `SubresourceCache`, tenant isolation,
  `clear_subresource_cache()`, and `disable_subresource_cache=True`
- `export_state()` / `import_state()` round-trip across Browser instances
- Python 3.8+ `AsyncBrowser` / `AsyncTab` / `AsyncPage`
"""

from __future__ import annotations

import asyncio
import base64
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, Tuple

import pytest

import chromia
from chromia import (
    AsyncBrowser,
    AsyncPage,
    AsyncTab,
    Browser,
    ChromiaError,
    ElementNotFoundError,
    EvaluateTimeoutError,
    NavigationTimeoutError,
    Page,
    Profile,
    Tab,
    TabInfo,
    TabNotFoundError,
    Verdict,
    WaitTimeoutError,
)


class _LocalFixtureServer:
    """Thread-safe local HTTP/1.1 test server with hit counters."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.hits: Dict[str, int] = {
            "css": 0,
            "js": 0,
            "denied_css": 0,
            "denied_api": 0,
            "mocked_api": 0,
        }
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
                return

            def _bump(self, key: str) -> None:
                with fixture.lock:
                    fixture.hits[key] = fixture.hits.get(key, 0) + 1

            def _send(
                self,
                status: int,
                content_type: str,
                body: bytes,
                extra_headers: Tuple[Tuple[str, str], ...] = (),
            ) -> None:
                try:
                    self.send_response(status)
                    self.send_header("Content-Type", content_type)
                    self.send_header("Content-Length", str(len(body)))
                    self.send_header("Connection", "close")
                    for k, v in extra_headers:
                        self.send_header(k, v)
                    self.end_headers()
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError, OSError):
                    return

            def _read_body(self) -> bytes:
                length = int(self.headers.get("Content-Length", "0") or "0")
                return self.rfile.read(length) if length > 0 else b""

            def do_GET(self) -> None:  # noqa: N802
                path = self.path.split("?", 1)[0]
                if path == "/app":
                    html = (
                        "<!doctype html><html><head><title>PySDK App</title>"
                        '<link rel="stylesheet" href="/assets/app.v1.css" />'
                        '<link rel="stylesheet" href="/assets/denied.css" />'
                        '<script src="/assets/bundle.v1.js"></script>'
                        "<style>"
                        "body{margin:0;height:2400px;}"
                        "#name,#go{display:block;width:160px;height:32px;margin:8px;}"
                        ".drop{width:120px;height:32px;} .drop .menu{display:none;} .drop:hover .menu{display:block;}"
                        "</style></head><body>"
                        "<main><h1>Chromia Python SDK Verification Application</h1>"
                        "<p>Full integration page exercising multi-tab storage, native "
                        "input actions, response capture, filtering, and asset caching.</p>"
                        '<div class="drop" id="drop">Menu<div class="menu" id="menu">Revealed</div></div>'
                        '<input id="name" type="text" value="init" />'
                        '<button id="go" type="button">Submit</button>'
                        '<select id="country"><option value="us">United States</option><option value="jp">Japan</option></select>'
                        '<select id="tags" multiple><option value="r">Red</option><option value="g">Green</option><option value="b">Blue</option></select>'
                        '<div id="out">pending</div></main>'
                        "<script>"
                        "window.__log = { clickTrusted: false, inputTrusted: false, wheelTrusted: false, hoverTrusted: false, ctrlA: false, selectChanged: 0 };"
                        "document.getElementById('drop').addEventListener('mouseenter', e => { if (e.isTrusted) window.__log.hoverTrusted = true; });"
                        "const inp = document.getElementById('name');"
                        "inp.addEventListener('input', e => { if (e.isTrusted) window.__log.inputTrusted = true; });"
                        "inp.addEventListener('keydown', e => { if (e.isTrusted && e.ctrlKey && e.key.toLowerCase() === 'a') window.__log.ctrlA = true; });"
                        "document.getElementById('country').addEventListener('change', e => { if (e.isTrusted) window.__log.selectChanged++; });"
                        "document.getElementById('tags').addEventListener('change', e => { if (e.isTrusted) window.__log.selectChanged++; });"
                        "window.addEventListener('wheel', e => { if (e.isTrusted) window.__log.wheelTrusted = true; });"
                        "document.getElementById('go').addEventListener('click', e => {"
                        "  if (e.isTrusted) window.__log.clickTrusted = true;"
                        "  setTimeout(() => {"
                        "    const d = document.createElement('div');"
                        "    d.id = 'clicked-ok';"
                        "    d.textContent = 'hi:' + inp.value;"
                        "    document.getElementById('out').appendChild(d);"
                        "  }, 30);"
                        "});"
                        "window.__waveA = { ready: false };"
                        "(async () => {"
                        "  const items = await fetch('/api/items').then(r => r.json());"
                        "  const mocked = await fetch('/api/mocked').then(r => r.json());"
                        "  let deniedFailed = false;"
                        "  try { await fetch('/api/denied'); } catch (_e) { deniedFailed = true; }"
                        "  window.__waveA = { ready: true, items, mocked, deniedFailed };"
                        "})();"
                        "</script></body></html>"
                    ).encode("utf-8")
                    self._send(
                        200,
                        "text/html; charset=utf-8",
                        html,
                        extra_headers=(
                            ("Cache-Control", "no-store"),
                            ("Set-Cookie", "sid=ho-secret; Path=/; HttpOnly"),
                            ("Set-Cookie", "ui=dark; Path=/"),
                        ),
                    )
                elif path == "/assets/app.v1.css":
                    self._bump("css")
                    self._send(
                        200,
                        "text/css",
                        b"body { color: #222; }",
                        extra_headers=(("Cache-Control", "public, max-age=31536000, immutable"),),
                    )
                elif path == "/assets/denied.css":
                    self._bump("denied_css")
                    self._send(200, "text/css", b"body { color: red; }")
                elif path == "/assets/bundle.v1.js":
                    self._bump("js")
                    self._send(
                        200,
                        "application/javascript",
                        b"window.__bundleV1 = true;",
                        extra_headers=(("Cache-Control", "public, max-age=31536000, immutable"),),
                    )
                elif path == "/api/items":
                    self._send(200, "application/json", b'{"items":[1,2,3],"source":"live"}')
                elif path == "/api/mocked":
                    self._bump("mocked_api")
                    self._send(200, "application/json", b'{"source":"origin"}')
                elif path == "/api/denied":
                    self._bump("denied_api")
                    self._send(200, "application/json", b'{"denied":true}')
                elif path == "/api/delayed":
                    time.sleep(0.15)
                    self._send(200, "application/json", b'{"delayed":true,"answer":42}')
                elif path == "/api/whoami":
                    payload = json.dumps(
                        {
                            "cookie": self.headers.get("Cookie", ""),
                            "sec_fetch_dest": self.headers.get("Sec-Fetch-Dest", ""),
                        }
                    ).encode("utf-8")
                    self._send(200, "application/json", payload)
                elif path == "/api/binary":
                    self._send(200, "application/octet-stream", bytes([0x00, 0xFF, 0x10, 0xAB]))
                elif path == "/slow":
                    time.sleep(1.0)
                    self._send(200, "text/html; charset=utf-8", b"<html><body>slow</body></html>")
                else:
                    self._send(404, "text/plain", b"not found")

            def do_POST(self) -> None:  # noqa: N802
                path = self.path.split("?", 1)[0]
                raw = self._read_body()
                if path == "/api/set-cookie":
                    payload = json.dumps({"ok": True, "echo": raw.decode("utf-8", "replace")})
                    self._send(
                        200,
                        "application/json",
                        payload.encode("utf-8"),
                        extra_headers=(
                            ("Set-Cookie", "api_tok=py-api; Path=/"),
                            ("Set-Cookie", "api_ho=py-ho; Path=/; HttpOnly"),
                        ),
                    )
                else:
                    self._send(404, "text/plain", b"not found")

        class _Server(ThreadingHTTPServer):
            allow_reuse_address = True
            daemon_threads = True

        self._server = _Server(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def count(self, key: str) -> int:
        with self.lock:
            return self.hits.get(key, 0)

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()


@pytest.fixture()
def local_server():
    srv = _LocalFixtureServer()
    try:
        yield srv
    finally:
        srv.close()


def test_aligned_module_surface_and_exception_hierarchy():
    assert chromia.__version__ == "0.1.3"
    expected = {
        AsyncBrowser,
        AsyncPage,
        AsyncTab,
        Browser,
        ChromiaError,
        ElementNotFoundError,
        EvaluateTimeoutError,
        NavigationTimeoutError,
        Page,
        Profile,
        Tab,
        TabInfo,
        TabNotFoundError,
        Verdict,
        WaitTimeoutError,
    }
    assert expected <= {getattr(chromia, name) for name in chromia.__all__}
    assert issubclass(ChromiaError, RuntimeError)
    for exc_cls in (
        NavigationTimeoutError,
        EvaluateTimeoutError,
        WaitTimeoutError,
        ElementNotFoundError,
        TabNotFoundError,
    ):
        assert issubclass(exc_cls, ChromiaError)


def test_sync_multitab_actions_eval_wave_a_and_exceptions(local_server: _LocalFixtureServer):
    base = local_server.base_url
    with Browser(
        profile=Profile.chrome_160_windows(),
        block_resource_types=["stylesheet"],
        network_rules={
            "capture_rules": [
                {"id": "items", "url_pattern": {"substring": "/api/items"}},
            ],
            "policy": {
                "allow_url_patterns": [{"substring": "/assets/app.v1.css"}],
                "block_url_patterns": [{"substring": "/api/denied"}],
                "mock_responses": [
                    {
                        "id": "mock-api",
                        "url_pattern": {"substring": "/api/mocked"},
                        "status": 200,
                        "content_type": "application/json",
                        "body": '{"source":"mocked-in-py"}',
                    }
                ],
            },
        },
    ) as browser:
        page = browser.navigate(
            f"{base}/app",
            wait_for_function="window.__waveA && window.__waveA.ready === true",
        )
        assert page.verdict == Verdict.PASS
        assert page.tab_id == "tab-1"
        assert "Verification" in (page.query_text("h1") or "")

        state = json.loads(page.evaluate("JSON.stringify(window.__waveA)"))
        assert state["items"]["source"] == "live"
        assert state["mocked"]["source"] == "mocked-in-py"
        assert state["deniedFailed"] is True
        assert local_server.count("denied_css") == 0
        assert local_server.count("denied_api") == 0
        assert local_server.count("mocked_api") == 0
        assert local_server.count("css") == 1
        assert local_server.count("js") == 1

        # Native Σ-Λ actions + Wave I hover/press/select_option + await_promise evaluate
        hov = page.hover("#drop")
        assert hov["hovered"] is True
        assert page.evaluate("getComputedStyle(document.getElementById('menu')).display") == "block"
        page.type_text("#name", "chromia", clear=True)
        pr = page.press("Control+A", selector="#name", humanize=False)
        assert pr["repeat"] == 1
        sp = page.press(" ", humanize=False)
        assert sp["key"] == " " and sp["code"] == "Space"
        sel1 = page.select_option("#country", label="Japan")
        assert sel1["selected_values"] == ["jp"]
        sel2 = page.select_option("#tags", values=["r", "b"])
        assert sel2["selected_values"] == ["r", "b"]
        page.click("#go")
        page.wait_for(selector="#clicked-ok", timeout_ms=3000)
        assert page.query_text("#clicked-ok") == "hi:chromia"
        page.scroll(delta_y=200.0)
        log = json.loads(page.evaluate("JSON.stringify(window.__log)"))
        assert log["clickTrusted"] is True
        assert log["inputTrusted"] is True
        assert log["wheelTrusted"] is True
        assert log["hoverTrusted"] is True
        assert log["ctrlA"] is True
        assert log["selectChanged"] == 2
        assert page.evaluate("Promise.resolve('async-ok')", await_promise=True) == "async-ok"

        # Multi-tab shared localStorage + C1 SubresourceCache 2-tab hit
        browser.evaluate("localStorage.setItem('shared_key', 'from-tab-1')")
        tab2 = browser.new_tab(
            f"{base}/app",
            name="second",
            activate=True,
            wait_for_function="window.__waveA && window.__waveA.ready === true",
        )
        assert isinstance(tab2, Tab)
        assert len(browser.tabs()) == 2
        assert isinstance(tab2.info(), TabInfo)
        assert tab2.info().to_dict()["tab_id"] == tab2.tab_id
        assert tab2.evaluate("localStorage.getItem('shared_key')") == "from-tab-1"
        assert tab2.snapshot().title == "PySDK App"
        # Immutable CSS & JS served from per-instance SubresourceCache (no extra origin hits)
        assert local_server.count("css") == 1
        assert local_server.count("js") == 1
        cache_stats = browser.subresource_cache_stats()
        assert cache_stats is not None
        assert cache_stats["entries"] >= 2
        assert cache_stats["hits"] >= 2
        assert browser.bandwidth_stats()["cache_hits"] >= 2

        # Wave A capture + drain + concurrent wait_for_response (GIL released)
        captured = browser.captured_responses(rule_id="items", drain=True)
        assert len(captured) >= 1
        assert '"items":[1,2,3]' in (captured[0].get("body_text") or "")
        assert browser.captured_responses(rule_id="items") == []

        wait_holder: Dict[str, Any] = {}

        def _waiter() -> None:
            wait_holder["resp"] = browser.wait_for_response(
                url_pattern={"substring": "/api/delayed"},
                status=200,
                timeout_ms=5000,
            )

        t = threading.Thread(target=_waiter)
        t.start()
        time.sleep(0.05)
        browser.evaluate("fetch('/api/delayed').then(r => r.text())", await_promise=True)
        t.join(timeout=6.0)
        assert not t.is_alive()
        assert '"answer":42' in (wait_holder["resp"].get("body_text") or "")

        # Wave A V8-free request(): shares HttpOnly + JS cookies, syncs Set-Cookie back to tabs
        whoami = browser.request(f"{base}/api/whoami")
        assert whoami["status"] == 200
        who = json.loads(whoami["body_text"])
        assert "sid=ho-secret" in who["cookie"]
        assert "ui=dark" in who["cookie"]

        set_ck = browser.request(
            f"{base}/api/set-cookie",
            method="POST",
            headers={"content-type": "application/json"},
            body='{"v":1}',
        )
        assert set_ck["status"] == 200
        doc_ck = tab2.evaluate("document.cookie")
        assert "api_tok=py-api" in doc_ck
        assert "api_ho=py-ho" not in doc_ck

        binary = browser.request(f"{base}/api/binary")
        assert binary["is_binary"] is True
        assert base64.b64decode(binary["body_base64"]) == bytes([0x00, 0xFF, 0x10, 0xAB])

        # Export clean state before intentional timeout/close tests
        exported = browser.export_state()
        assert browser.info()["tab_count"] >= 2

        # Typed exceptions
        with pytest.raises(ElementNotFoundError):
            browser.click("#does-not-exist", timeout_ms=100)
        with pytest.raises(WaitTimeoutError):
            browser.wait_for(selector="#never-appears", timeout_ms=80)
        with pytest.raises(WaitTimeoutError):
            browser.wait_for_response(
                url_pattern={"substring": "/never-fires"},
                timeout_ms=80,
            )
        with pytest.raises(EvaluateTimeoutError):
            browser.evaluate("new Promise(() => {})", await_promise=True, timeout_ms=80)
        with pytest.raises(NavigationTimeoutError):
            browser.navigate(f"{base}/slow", timeout_ms=150)
        with pytest.raises(TabNotFoundError):
            browser.activate_tab("tab-999")

        # Cache clear + tab close
        browser.clear_subresource_cache()
        assert browser.subresource_cache_stats()["entries"] == 0
        browser.close_tab(tab2.tab_id)
        assert len(browser.tabs()) == 1

    # Static Page properties remain readable after close(), live calls raise ChromiaError
    assert page.title == "PySDK App"
    with pytest.raises(ChromiaError):
        page.evaluate("1 + 1")

    # Cross-instance tenant isolation + state import + disable_subresource_cache=True
    with Browser(profile=Profile.chrome_160_macos(), disable_subresource_cache=True) as b2:
        assert b2.subresource_cache_stats() is None
        b2.import_state(exported)
        p2 = b2.navigate(f"{base}/app")
        assert p2.evaluate("localStorage.getItem('shared_key')") == "from-tab-1"
        assert local_server.count("css") == 2
        assert local_server.count("js") == 2


def test_async_browser_and_concurrent_wait_for_response(local_server: _LocalFixtureServer):
    base = local_server.base_url

    async def _run_async() -> None:
        async with AsyncBrowser(
            profile=Profile.chrome(),
            block_resource_types=["image"],
        ) as browser:
            page = await browser.navigate(f"{base}/app")
            assert isinstance(page, AsyncPage)
            assert page.verdict == Verdict.PASS
            assert (await page.hover("#drop", humanize=False))["hovered"] is True
            assert (await page.press("Escape", humanize=False))["key"] == "Escape"
            assert (await page.select_option("#country", value="jp"))["selected_values"] == ["jp"]

            tab = await browser.new_tab(f"{base}/app")
            assert isinstance(tab, AsyncTab)
            cache = await browser.subresource_cache_stats()
            assert cache is not None and cache["hits"] >= 2

            async def _trigger_delayed() -> str:
                await asyncio.sleep(0.05)
                return await browser.evaluate(
                    "fetch('/api/delayed').then(r => r.text())",
                    await_promise=True,
                )

            waited, _ = await asyncio.gather(
                browser.wait_for_response(
                    url_pattern="/api/delayed",
                    status=200,
                    timeout_ms=5000,
                ),
                _trigger_delayed(),
            )
            assert '"answer":42' in (waited.get("body_text") or "")

            api_resp = await browser.request(f"{base}/api/whoami")
            assert api_resp["status"] == 200
            assert "sid=ho-secret" in json.loads(api_resp["body_text"])["cookie"]

    asyncio.run(_run_async())


def test_persistent_profile_and_input_validation(local_server: _LocalFixtureServer, tmp_path):
    base = local_server.base_url
    data_dir = str(tmp_path / "profiles")

    with pytest.raises(ValueError):
        Browser(profile_id="orphan-without-dir")
    with pytest.raises(ValueError):
        Profile.from_preset("nonexistent_preset_xyz")

    b1 = Browser(
        profile=Profile.from_preset("chrome_160_windows"),
        profile_id="py-sdk-profile",
        data_dir=data_dir,
    )
    try:
        p1 = b1.navigate(f"{base}/app")
        p1.evaluate("localStorage.setItem('persisted', 'yes-123')")
        b1.save_state()
        with pytest.raises(ValueError):
            b1.click("#go", button="invalid-button")
        with pytest.raises(ValueError):
            b1.click("#go", timeout_ms=0)
        with pytest.raises(ValueError):
            b1.evaluate("1 + 1", timeout_ms=0)
        with pytest.raises(ValueError):
            b1.wait_for(selector="#go", timeout_ms=0)
        with pytest.raises(ValueError):
            b1.wait_for_response(url_pattern="/api/items", timeout_ms=0)
        with pytest.raises(ValueError):
            b1.request(f"{base}/api/whoami", timeout_ms=0)
        with pytest.raises(ValueError):
            b1.hover("#drop", timeout_ms=0)
        with pytest.raises(ValueError):
            b1.press("   ")
        with pytest.raises(ValueError):
            b1.press("Enter", repeat=0)
        with pytest.raises(ValueError):
            b1.press("Enter", modifiers=["invalid-mod"])
        with pytest.raises(ValueError):
            b1.select_option("#country")
        with pytest.raises(ValueError):
            b1.import_state("{not-valid-json")
    finally:
        b1.close(save_state=True)

    with Browser(profile_id="py-sdk-profile", data_dir=data_dir) as b2:
        p2 = b2.navigate(f"{base}/app")
        assert p2.evaluate("localStorage.getItem('persisted')") == "yes-123"
