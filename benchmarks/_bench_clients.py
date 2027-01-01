"""Zero-dependency browser controllers for Chromia Manager and Headless Chrome.

Provides:
  - ``SimpleWs`` & ``CdpSession``: minimal RFC 6455 localhost CDP client
  - ``ChromeInstance``: isolated headless Chrome process tree (``setsid``)
  - ``ChromiaManagerClient``: isolated ``chromia-manager`` process tree with
    optional ``CHROMIA_PROFILE=full`` capture
"""

from __future__ import annotations

import base64
import json
import os
import re
import socket
import struct
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

from _bench_proc import CLEANUP, free_port, kill_process_tree


# =============================================================================
# Pure Stdlib RFC 6455 WebSocket & Minimal Chrome CDP Client
# =============================================================================

class SimpleWs:
    """Minimal RFC 6455 client for localhost Chrome CDP (zero external deps)."""

    def __init__(self, ws_url: str, timeout: float = 30.0) -> None:
        m = re.match(r"^ws://([^:/]+):(\d+)(/.*)$", ws_url)
        if not m:
            raise ValueError(f"Unsupported WS URL: {ws_url}")
        host, port_s, path = m.group(1), m.group(2), m.group(3)
        self.sock = socket.create_connection((host, int(port_s)), timeout=timeout)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.sock.settimeout(timeout)
        self._buf = bytearray()

        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port_s}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        ).encode("ascii")
        self.sock.sendall(req)

        while b"\r\n\r\n" not in self._buf:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("EOF during WS handshake")
            self._buf.extend(chunk)
        hdr_end = self._buf.index(b"\r\n\r\n")
        hdr = self._buf[:hdr_end].decode("latin1")
        del self._buf[: hdr_end + 4]
        if " 101 " not in hdr.splitlines()[0]:
            raise ConnectionError(f"WS handshake failed: {hdr.splitlines()[0]}")

    def _read_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self.sock.recv(max(65536, n - len(self._buf)))
            if not chunk:
                raise ConnectionError("EOF reading WS frame")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def send_text(self, text: str) -> None:
        self._send_frame(0x1, text.encode("utf-8"))

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        n = len(payload)
        header = bytearray([0x80 | (opcode & 0x0F)])
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", n))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", n))
        mask = os.urandom(4)
        header.extend(mask)
        masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def recv_text(self, timeout: Optional[float] = None) -> str:
        if timeout is not None:
            self.sock.settimeout(timeout)
        fragments: List[bytes] = []
        while True:
            b1, b2 = self._read_exact(2)
            fin = (b1 & 0x80) != 0
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            length = b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8))[0]
            mask = self._read_exact(4) if masked else b""
            payload = self._read_exact(length) if length else b""
            if masked:
                payload = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
            if opcode == 0x8:
                raise ConnectionError("WS closed by remote")
            if opcode == 0x9:
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:
                continue
            fragments.append(payload)
            if fin:
                return b"".join(fragments).decode("utf-8", errors="replace")

    def close(self) -> None:
        try:
            self._send_frame(0x8, b"")
        except Exception:
            pass
        try:
            self.sock.close()
        except Exception:
            pass


class CdpSession:
    """Thin synchronous CDP client over a single page or browser WS."""

    def __init__(self, ws_url: str, timeout: float = 45.0) -> None:
        self.ws = SimpleWs(ws_url, timeout=timeout)
        self._next_id = 1
        self._events: List[Dict[str, Any]] = []

    def call(
        self,
        method: str,
        params: Optional[Dict[str, Any]] = None,
        timeout: float = 45.0,
    ) -> Dict[str, Any]:
        cid = self._next_id
        self._next_id += 1
        msg: Dict[str, Any] = {"id": cid, "method": method}
        if params is not None:
            msg["params"] = params
        self.ws.send_text(json.dumps(msg))
        deadline = time.perf_counter() + timeout
        while True:
            rem = max(0.05, deadline - time.perf_counter())
            data = json.loads(self.ws.recv_text(timeout=rem))
            if data.get("id") == cid:
                if "error" in data:
                    raise RuntimeError(f"CDP {method} error: {data['error']}")
                return data.get("result", {})
            self._events.append(data)

    def wait_event(self, method: str, timeout: float = 45.0) -> Dict[str, Any]:
        for idx, ev in enumerate(self._events):
            if ev.get("method") == method:
                return self._events.pop(idx)
        deadline = time.perf_counter() + timeout
        while True:
            rem = deadline - time.perf_counter()
            if rem <= 0:
                raise TimeoutError(f"Timed out waiting for CDP event {method}")
            data = json.loads(self.ws.recv_text(timeout=rem))
            if data.get("method") == method:
                return data
            self._events.append(data)

    def clear_events(self) -> None:
        self._events.clear()

    def eval_json(
        self,
        expression: str,
        await_promise: bool = False,
        timeout: float = 45.0,
    ) -> Any:
        res = self.call(
            "Runtime.evaluate",
            {
                "expression": expression,
                "returnByValue": True,
                "awaitPromise": await_promise,
            },
            timeout=timeout,
        )
        if "exceptionDetails" in res:
            raise RuntimeError(f"JS exception: {res['exceptionDetails']}")
        return res.get("result", {}).get("value")

    def navigate(
        self,
        url: str,
        timeout: float = 45.0,
        disable_cache: bool = False,
    ) -> float:
        if disable_cache:
            self.call("Network.enable", {})
            self.call("Network.setCacheDisabled", {"cacheDisabled": True})
        self.clear_events()
        t0 = time.perf_counter()
        nav = self.call("Page.navigate", {"url": url}, timeout=timeout)
        if nav.get("errorText"):
            raise RuntimeError(f"Page.navigate failed: {nav['errorText']}")
        self.wait_event("Page.loadEventFired", timeout=timeout)
        return round((time.perf_counter() - t0) * 1000.0, 2)

    def close(self) -> None:
        self.ws.close()


class ChromeInstance:
    """Manages an isolated headless Chrome process tree + CDP control."""

    def __init__(self, chrome_bin: Path) -> None:
        self.chrome_bin = chrome_bin
        self.user_data_dir = CLEANUP.make_temp_dir(prefix="chromia_bench_chrome_")
        self.port = free_port()
        self.proc: Optional[subprocess.Popen[Any]] = None
        self.browser_ws_url: str = ""
        self.browser_cdp: Optional[CdpSession] = None
        self.launch_ready_ms: float = 0.0
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def start(self) -> float:
        t0 = time.perf_counter()
        cmd = [
            str(self.chrome_bin),
            "--headless=new",
            "--no-sandbox",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-sync",
            "--metrics-recording-only",
            "--no-first-run",
            "--window-size=1512,871",
            f"--remote-debugging-port={self.port}",
            f"--user-data-dir={self.user_data_dir}",
            "about:blank",
        ]
        popen_kwargs: Dict[str, Any] = {
            "stdout": subprocess.DEVNULL,
            "stderr": subprocess.DEVNULL,
        }
        if os.name == "posix":
            popen_kwargs["start_new_session"] = True
        self.proc = subprocess.Popen(cmd, **popen_kwargs)
        CLEANUP.register_proc(self.proc)

        deadline = time.perf_counter() + 20.0
        while time.perf_counter() < deadline:
            try:
                with self._opener.open(f"http://127.0.0.1:{self.port}/json/version", timeout=1.0) as resp:
                    info = json.loads(resp.read().decode())
                    self.browser_ws_url = info["webSocketDebuggerUrl"]
                    break
            except Exception:
                time.sleep(0.015)
        if not self.browser_ws_url:
            raise RuntimeError("Chrome CDP did not become ready within 20s")
        self.browser_cdp = CdpSession(self.browser_ws_url)
        self.launch_ready_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        return self.launch_ready_ms

    def new_tab(self, url: str = "about:blank") -> Tuple[str, CdpSession]:
        assert self.browser_cdp is not None
        res = self.browser_cdp.call("Target.createTarget", {"url": url})
        tid = res["targetId"]
        sess = CdpSession(f"ws://127.0.0.1:{self.port}/devtools/page/{tid}")
        sess.call("Page.enable", {})
        sess.call("Runtime.enable", {})
        return tid, sess

    def close_tab(self, tid: str, sess: Optional[CdpSession] = None) -> None:
        if sess is not None:
            sess.close()
        if self.browser_cdp is not None:
            try:
                self.browser_cdp.call("Target.closeTarget", {"targetId": tid}, timeout=5.0)
            except Exception:
                pass

    def default_page_session(self) -> CdpSession:
        with self._opener.open(f"http://127.0.0.1:{self.port}/json/list", timeout=5.0) as resp:
            targets = json.loads(resp.read().decode())
        pages = [t for t in targets if t.get("type") == "page" and t.get("webSocketDebuggerUrl")]
        if not pages:
            _, sess = self.new_tab("about:blank")
            return sess
        sess = CdpSession(pages[0]["webSocketDebuggerUrl"])
        sess.call("Page.enable", {})
        sess.call("Runtime.enable", {})
        return sess

    def stop(self) -> None:
        if self.browser_cdp is not None:
            self.browser_cdp.close()
            self.browser_cdp = None
        if self.proc is not None:
            proc = self.proc
            self.proc = None
            kill_process_tree(proc)
            CLEANUP.unregister_proc(proc)
        CLEANUP.remove_temp_dir(self.user_data_dir)


# =============================================================================
# Chromia Manager Controller
# =============================================================================

class ChromiaManagerClient:
    """Manages an isolated ``chromia-manager`` process tree + REST control."""

    def __init__(
        self,
        chromia_bin: Path,
        max_instances: int = 32,
        data_dir: Optional[Path] = None,
        no_system_proxy: bool = False,
        nav_timeout_ms: int = 45000,
        enable_profile: bool = False,
    ) -> None:
        self.chromia_bin = chromia_bin
        self._owns_data_dir = data_dir is None
        self.data_dir = (
            data_dir
            if data_dir is not None
            else CLEANUP.make_temp_dir(prefix="chromia_bench_srv_")
        )
        self.no_system_proxy = no_system_proxy
        self.nav_timeout_ms = nav_timeout_ms
        self.enable_profile = enable_profile
        self.port = free_port()
        self.base = f"http://127.0.0.1:{self.port}"
        self.max_instances = max_instances
        self.proc: Optional[subprocess.Popen[Any]] = None
        self.launch_ready_ms: float = 0.0
        self._profile_dir: Optional[Path] = None
        self._stderr_handle: Optional[Any] = None
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def start(self) -> float:
        t0 = time.perf_counter()
        env = os.environ.copy()
        env["RUST_MIN_STACK"] = "67108864"
        stderr_target: Any = subprocess.DEVNULL
        if self.enable_profile:
            env["CHROMIA_PROFILE"] = "full"
            self._profile_dir = CLEANUP.make_temp_dir(prefix="chromia_bench_prof_")
            self._stderr_handle = open(self._profile_dir / "stderr.log", "w", encoding="utf-8")
            stderr_target = self._stderr_handle

        cmd = [
            str(self.chromia_bin),
            "--bind",
            f"127.0.0.1:{self.port}",
            "--data-dir",
            str(self.data_dir),
            "--max-instances",
            str(self.max_instances),
            "--nav-timeout-ms",
            str(self.nav_timeout_ms),
        ]
        if self.no_system_proxy:
            cmd.append("--no-system-proxy")

        popen_kwargs: Dict[str, Any] = {
            "stdout": subprocess.DEVNULL,
            "stderr": stderr_target,
            "env": env,
        }
        if os.name == "posix":
            popen_kwargs["start_new_session"] = True
        self.proc = subprocess.Popen(cmd, **popen_kwargs)
        CLEANUP.register_proc(self.proc)

        deadline = time.perf_counter() + 20.0
        while time.perf_counter() < deadline:
            try:
                st, _ = self.api("GET", "/health", timeout=1.0)
                if st == 200:
                    break
            except Exception:
                time.sleep(0.01)
        else:
            raise RuntimeError("chromia-manager did not become healthy within 20s")
        self.launch_ready_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        return self.launch_ready_ms

    def api(
        self,
        method: str,
        path: str,
        body: Optional[Dict[str, Any]] = None,
        timeout: float = 60.0,
    ) -> Tuple[int, Any]:
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers = {"Content-Type": "application/json"} if data is not None else {}
        req = urllib.request.Request(f"{self.base}{path}", data=data, headers=headers, method=method)
        try:
            with self._opener.open(req, timeout=timeout) as resp:
                raw = resp.read().decode("utf-8", errors="replace")
                return resp.status, (json.loads(raw) if raw else {})
        except urllib.error.HTTPError as exc:
            raw = exc.read().decode("utf-8", errors="replace")
            try:
                return exc.code, json.loads(raw)
            except Exception:
                return exc.code, {"raw": raw[:400]}

    def create_instance(
        self,
        disable_cache: bool = False,
        profile_id: Optional[str] = None,
    ) -> str:
        body: Dict[str, Any] = {}
        if profile_id is not None:
            body["profile_id"] = profile_id
        else:
            body["preset"] = "chrome_160_macos"
        if disable_cache:
            body["disable_subresource_cache"] = True
        st, resp = self.api("POST", "/api/v1/instances", body)
        if st not in (200, 201):
            raise RuntimeError(f"create_instance failed: {st} {resp}")
        return str(resp["id"])

    def destroy_instance(self, iid: str) -> None:
        try:
            self.api("DELETE", f"/api/v1/instances/{iid}?save_state=false", timeout=10.0)
        except Exception:
            pass

    def read_profile_line_count(self) -> int:
        if self._profile_dir is None:
            return 0
        log_path = self._profile_dir / "stderr.log"
        if not log_path.is_file():
            return 0
        try:
            text = log_path.read_text(encoding="utf-8", errors="replace")
            return sum(
                1
                for ln in text.splitlines()
                if "CHROMIA_PROFILE" in ln or "[profile]" in ln or "phase=" in ln
            )
        except OSError:
            return 0

    def emit_sanitized_profile_summary(self, label: str, max_lines: int = 24) -> int:
        """Print a sanitized snippet of CHROMIA_PROFILE lines (zero query/path PII)."""
        if self._profile_dir is None or not self.enable_profile:
            return 0
        log_path = self._profile_dir / "stderr.log"
        if not log_path.is_file():
            return 0
        try:
            if self._stderr_handle is not None:
                self._stderr_handle.flush()
            lines = log_path.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            return 0
        prof_lines = [
            re.sub(r"\?[^\s\"']*", "?<redacted>", re.sub(r"/(?:home|Users)/[^/\s]+/", "/<user>/", ln))
            for ln in lines
            if ln.strip() and ("CHROMIA_PROFILE" in ln or "[profile]" in ln or "ms" in ln)
        ]
        if prof_lines:
            print(f"  [CHROMIA_PROFILE {label}] ({len(prof_lines)} lines, showing up to {max_lines}):", flush=True)
            for ln in prof_lines[:max_lines]:
                print(f"    {ln[:200]}", flush=True)
        return len(prof_lines)

    def stop(self) -> None:
        if self.proc is not None:
            proc = self.proc
            self.proc = None
            kill_process_tree(proc)
            CLEANUP.unregister_proc(proc)
        if self._stderr_handle is not None:
            try:
                self._stderr_handle.close()
            except OSError:
                pass
            self._stderr_handle = None
        if self._profile_dir is not None:
            CLEANUP.remove_temp_dir(self._profile_dir)
            self._profile_dir = None
        if self._owns_data_dir:
            CLEANUP.remove_temp_dir(self.data_dir)
