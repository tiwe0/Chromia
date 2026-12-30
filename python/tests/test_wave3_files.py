"""Hermetic offline integration tests for Wave III file upload & download capture.

Covers both sync (`Browser`/`Tab`/`Page`) and Python 3.8+ async
(`AsyncBrowser`/`AsyncTab`/`AsyncPage`) `set_input_files`, `downloads`,
`clear_downloads`, and `wait_for_download` against a stdlib HTTP/1.1 server.
"""

from __future__ import annotations

import asyncio
import base64
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Tuple

import pytest

from chromia import (
    AsyncBrowser,
    AsyncPage,
    Browser,
    Profile,
    WaitTimeoutError,
)


class _FileFixtureServer:
    """Minimal thread-safe local HTTP/1.1 server for upload/download tests."""

    def __init__(self) -> None:
        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
                return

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

            def do_GET(self) -> None:  # noqa: N802
                path = self.path.split("?", 1)[0]
                if path == "/app":
                    html = (
                        "<!doctype html><html><head><title>Wave III PySDK</title></head>"
                        "<body><main>"
                        "<h1>Wave III File Transfer Verification</h1>"
                        '<input id="file-up" type="file" multiple />'
                        '<a id="dl-csv" href="/download/report.csv" '
                        'download="py-report.csv">Download CSV</a>'
                        "</main></body></html>"
                    ).encode("utf-8")
                    self._send(200, "text/html; charset=utf-8", html)
                elif path == "/download/report.csv":
                    self._send(200, "text/csv; charset=utf-8", b"col,val\nok,123\n")
                elif path == "/download/attach":
                    self._send(
                        200,
                        "application/octet-stream",
                        b"ATTACH-BYTES",
                        extra_headers=(
                            ("Content-Disposition", 'attachment; filename="py-attach.bin"'),
                        ),
                    )
                else:
                    self._send(404, "text/plain; charset=utf-8", b"not found")

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()
        self.thread.join(timeout=2.0)


@pytest.fixture(scope="module")
def file_server():
    srv = _FileFixtureServer()
    try:
        yield srv
    finally:
        srv.close()


def test_file_upload_and_download_capture_sync_and_async(
    file_server: _FileFixtureServer, tmp_path
):
    base = file_server.base_url
    local_file = tmp_path / "client_disk.txt"
    local_file.write_bytes(b"read-client-side-in-python")

    with Browser(profile=Profile.chrome_160_windows()) as browser:
        page = browser.navigate(f"{base}/app")

        # 1. Dict with content (bytes) + dict with content_base64 + local path string
        res = page.set_input_files(
            "#file-up",
            [
                {
                    "name": "bytes.bin",
                    "mime_type": "application/octet-stream",
                    "content": b"\x01\x02",
                },
                {
                    "name": "b64.txt",
                    "mime_type": "text/plain",
                    "content_base64": base64.b64encode(b"hello-b64").decode("ascii"),
                },
                str(local_file),
            ],
        )
        assert res["file_count"] == 3
        assert res["file_names"] == ["bytes.bin", "b64.txt", "client_disk.txt"]
        assert page.evaluate("document.getElementById('file-up').files.length") == "3"
        assert (
            page.evaluate(
                "document.getElementById('file-up').files[2].text()",
                await_promise=True,
            )
            == "read-client-side-in-python"
        )

        # Clear files with []
        cleared = browser.set_input_files("#file-up", [])
        assert cleared["file_count"] == 0
        assert page.evaluate("document.getElementById('file-up').value") == ""

        # 2. Download capture via <a download> click + wait_for_download + clear_downloads
        page.click("#dl-csv", humanize=False)
        dls = browser.downloads(filename_pattern="py-report.csv")
        assert len(dls) == 1
        assert base64.b64decode(dls[0]["body_base64"]) == b"col,val\nok,123\n"
        assert browser.clear_downloads() == 1
        assert browser.downloads() == []

        with pytest.raises(WaitTimeoutError):
            browser.wait_for_download(timeout_ms=50)

    async def _run_async_files() -> None:
        async with AsyncBrowser(profile=Profile.chrome()) as browser:
            page = await browser.navigate(f"{base}/app")
            up = await page.set_input_files("#file-up", local_file)
            assert up["file_count"] == 1
            assert up["file_names"] == ["client_disk.txt"]

            async def _trigger_attach() -> AsyncPage:
                await asyncio.sleep(0.03)
                return await browser.navigate(f"{base}/download/attach")

            dl, _ = await asyncio.gather(
                browser.wait_for_download(
                    filename_pattern={"glob": "*.bin"},
                    timeout_ms=5000,
                ),
                _trigger_attach(),
            )
            assert dl["suggested_filename"] == "py-attach.bin"
            assert base64.b64decode(dl["body_base64"]) == b"ATTACH-BYTES"
            assert await browser.clear_downloads() >= 1

    asyncio.run(_run_async_files())
