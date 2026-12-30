"""Offline Python SDK tests for Wave IV iframe targeting (including Wave I
hover / press / select_option inside sync `Frame` and async `AsyncFrame`).
"""

from __future__ import annotations

import asyncio
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading
from typing import Iterator

import pytest

import chromia
from chromia import (
    AsyncBrowser,
    AsyncFrame,
    Browser,
    ChromiaError,
    Frame,
    FrameInfo,
    FrameNotFoundError,
    Profile,
)


class _FrameFixtureServer:
    def __init__(self) -> None:
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), _FrameFixtureHandler)
        self.port = self._server.server_port
        self.base_url = f"http://127.0.0.1:{self.port}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=5)


class _FrameFixtureHandler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:
        pass

    def _send_html(self, body: str) -> None:
        raw = body.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:  # noqa: N802
        if self.path == "/frames-host":
            self._send_html(
                "<!doctype html><html><head><title>Frames Host</title>"
                "<style>#same{position:absolute;left:40px;top:30px;width:400px;height:280px;}</style>"
                "</head><body>"
                "<iframe id='same' name='sameBox' src='/frame-inner'></iframe>"
                "<iframe id='inline' name='inlineBox' "
                "srcdoc=\"<!doctype html><html><body><p id='sd'>srcdoc-ok</p></body></html>\"></iframe>"
                "</body></html>"
            )
            return
        if self.path == "/frame-inner":
            self._send_html(
                "<!doctype html><html><head><style>"
                "body{margin:0;height:1400px;}"
                ".drop{width:120px;height:30px}.drop .menu{display:none}.drop:hover .menu{display:block}"
                "</style></head><body>"
                "<div class='drop' id='drop'>Hover<div class='menu' id='menu'>Open</div></div>"
                "<input id='user' type='text' value='seed' />"
                "<select id='role'><option value='dev'>Developer</option><option value='ops'>Ops</option></select>"
                "<input id='up' type='file' />"
                "<button id='submit' type='button'>Go</button>"
                "<div id='out'></div>"
                "<script>"
                "window.__ev={hovered:false,space:false,changed:false};"
                "document.getElementById('drop').addEventListener('mouseenter',e=>{if(e.isTrusted)window.__ev.hovered=true;});"
                "document.getElementById('user').addEventListener('keydown',e=>{if(e.isTrusted&&e.key===' ')window.__ev.space=true;});"
                "document.getElementById('role').addEventListener('change',e=>{if(e.isTrusted)window.__ev.changed=true;});"
                "document.getElementById('submit').addEventListener('click',()=>{"
                "  const d=document.createElement('span'); d.id='logged-in';"
                "  d.textContent='welcome:'+document.getElementById('user').value+':'+document.getElementById('role').value;"
                "  document.getElementById('out').appendChild(d);"
                "});</script></body></html>"
            )
            return
        self._send_html("<!doctype html><html><body>ok</body></html>")


@pytest.fixture(scope="module")
def frame_server() -> Iterator[_FrameFixtureServer]:
    srv = _FrameFixtureServer()
    try:
        yield srv
    finally:
        srv.close()


def test_frame_module_surface_and_exception_hierarchy() -> None:
    assert issubclass(FrameNotFoundError, ChromiaError)
    for name in ("Frame", "AsyncFrame", "FrameInfo", "FrameNotFoundError"):
        assert hasattr(chromia, name), f"missing export chromia.{name}"


def test_sync_and_async_iframe_targeting_and_advanced_actions(
    frame_server: _FrameFixtureServer,
) -> None:
    base = frame_server.base_url
    with Browser(profile=Profile.chrome()) as browser:
        page = browser.navigate(f"{base}/frames-host")
        frames = browser.frames()
        assert len(frames) == 2
        assert isinstance(frames[0], FrameInfo)
        assert frames[0].name == "sameBox"
        assert frames[0].same_origin is True
        assert frames[0].rect["width"] >= 360.0
        assert frames[1].name == "inlineBox"

        f = page.frame(name="sameBox")
        assert isinstance(f, Frame)
        hov = f.hover("#drop", humanize=False)
        assert hov["hovered"] is True
        assert hov["x"] >= 40.0 and hov["y"] >= 30.0
        f.type_text("#user", "alice", clear=True)
        pr = f.press(" ", selector="#user", humanize=False)
        assert pr["key"] == " " and pr["code"] == "Space"
        sel = f.select_option("#role", label="Ops")
        assert sel["selected_values"] == ["ops"]
        up = f.set_input_files(
            "#up",
            {"name": "note.txt", "mime_type": "text/plain", "content": b"py-frame-file"},
        )
        assert up["file_count"] == 1 and up["file_names"] == ["note.txt"]
        assert (
            f.evaluate("document.getElementById('up').files[0].text()", await_promise=True)
            == "py-frame-file"
        )
        f.click("#submit")
        f.wait_for(selector="#logged-in", timeout_ms=2000)
        assert f.query_text("#logged-in") == "welcome:alice :ops"
        assert f.evaluate("Promise.resolve('frame-ok')", await_promise=True) == "frame-ok"
        scrolled = f.scroll(delta_y=200.0)
        assert scrolled["scroll_y"] > 0.0

        assert browser.frame(selector="iframe#inline").query_text("#sd") == "srcdoc-ok"

        with pytest.raises(ValueError):
            browser.frame()
        with pytest.raises(ValueError):
            f.press("   ")
        with pytest.raises(FrameNotFoundError):
            browser.frame(name="nonexistent").evaluate("1 + 1")

    async def _run_async_frames() -> None:
        async with AsyncBrowser(profile=Profile.chrome()) as ab:
            ap = await ab.navigate(f"{base}/frames-host")
            aframes = await ap.frames()
            assert len(aframes) == 2
            af = await ap.frame(name="sameBox")
            assert isinstance(af, AsyncFrame)
            await af.hover("#drop", humanize=False)
            await af.type("#user", "bob", clear=True)
            await af.press("Control+A", selector="#user", humanize=False)
            await af.select_option("#role", value="ops")
            aup = await af.set_input_files(
                "#up",
                {"name": "async.txt", "mime_type": "text/plain", "content": b"async-ok"},
            )
            assert aup["file_count"] == 1
            await af.click("#submit")
            await af.wait_for(selector="#logged-in", timeout_ms=2000)
            assert await af.query_text("#logged-in") == "welcome:bob:ops"

    asyncio.run(_run_async_frames())
