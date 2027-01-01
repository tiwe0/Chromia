"""chromia — a stealth headless browser engine (Rust), Python bindings.

A real HTML/CSS/DOM/JS browser built from scratch with its own BoringSSL TLS
stack and a native fingerprint — no Chromium, no CDP driver.

    from chromia import Browser, Profile, Verdict

    with Browser(profile=Profile.chrome()) as b:
        page = b.navigate("https://example.com")
        print(page.title, len(page.html), page.verdict)
        if page.verdict == Verdict.PASS:
            print(page.eval_json("({ ua: navigator.userAgent })"))
"""

from __future__ import annotations

from enum import Enum

from ._native import (
    ChromiaError,
    ElementNotFoundError,
    EvaluateTimeoutError,
    FrameInfo,
    FrameNotFoundError,
    NavigationTimeoutError,
    Profile,
    StaleElementError,
    StrictModeError,
    TabInfo,
    TabNotFoundError,
    WaitTimeoutError,
)
from .async_api import AsyncBrowser, AsyncFrame, AsyncPage, AsyncTab
from .locator import AsyncElementHandle, AsyncLocator, ElementHandle, Locator
from .sugar import (
    AsyncCaptureSession,
    AsyncWsCaptureSession,
    CaptureSession,
    WsCaptureSession,
)
from .sync_api import Browser, Frame, Page, Tab

__all__ = [
    "AsyncBrowser",
    "AsyncCaptureSession",
    "AsyncElementHandle",
    "AsyncFrame",
    "AsyncLocator",
    "AsyncPage",
    "AsyncTab",
    "AsyncWsCaptureSession",
    "Browser",
    "CaptureSession",
    "ChromiaError",
    "ElementHandle",
    "ElementNotFoundError",
    "EvaluateTimeoutError",
    "Frame",
    "FrameInfo",
    "FrameNotFoundError",
    "Locator",
    "NavigationTimeoutError",
    "Page",
    "Profile",
    "StaleElementError",
    "StrictModeError",
    "Tab",
    "TabInfo",
    "TabNotFoundError",
    "Verdict",
    "WaitTimeoutError",
    "WsCaptureSession",
]
__version__ = "0.3.4"


class Verdict(str, Enum):
    """Honest render outcome. `Page.verdict` (a str) compares equal to these."""

    PASS = "pass"
    THIN_SHELL = "thin-shell"
    RENDER_INCOMPLETE = "render-incomplete"
    EDGE_BLOCK = "edge-block"
    SENSOR_FAIL = "sensor-fail"
    CHALLENGE_INCOMPLETE = "challenge-incomplete"

    @property
    def is_challenge(self) -> bool:
        return self in (
            Verdict.EDGE_BLOCK,
            Verdict.SENSOR_FAIL,
            Verdict.CHALLENGE_INCOMPLETE,
        )
