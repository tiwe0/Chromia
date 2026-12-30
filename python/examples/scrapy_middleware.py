"""Zero-external-dependency Scrapy Downloader Middleware backed by Chromia.

Drop into a Scrapy project's `DOWNLOADER_MIDDLEWARES` (works without importing
Scrapy at module load time; returns a real `scrapy.http.HtmlResponse` when
Scrapy is installed, or a lightweight duck-typed `ChromiaScrapyResponse` in
standalone tests):

    # settings.py
    DOWNLOADER_MIDDLEWARES = {
        "scrapy_middleware.ChromiaDownloaderMiddleware": 543,
    }
    CHROMIA_PROFILE = "chrome_160_windows"
    CHROMIA_BLOCK_RESOURCE_TYPES = ["image", "media", "font"]
    CHROMIA_PROXY = None  # optional proxy URL

Per-request controls via `request.meta["chromia"]`:
    yield scrapy.Request(
        url,
        meta={
            "chromia": {
                "wait_for_selector": "article",
                "timeout_ms": 30_000,
                "capture_rule": {"id": "api", "url_pattern": {"substring": "/graphql"}},
                "api_request": False,  # True -> fast V8-free browser.request()
            }
        },
    )
"""

from __future__ import annotations

import asyncio
import base64
from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Sequence

from chromia import AsyncBrowser, Profile

try:
    from scrapy import signals as _scrapy_signals  # type: ignore[import-not-found]
    from scrapy.http import HtmlResponse as _ScrapyHtmlResponse  # type: ignore[import-not-found]
except ImportError:  # pragma: no cover - standalone usage without Scrapy installed
    _scrapy_signals = None
    _ScrapyHtmlResponse = None


@dataclass
class ChromiaScrapyResponse:
    """Fallback response object mirroring `scrapy.http.HtmlResponse` attributes."""

    url: str
    status: int = 200
    body: bytes = b""
    encoding: str = "utf-8"
    headers: Dict[str, str] = field(default_factory=dict)
    request: Any = None
    meta: Dict[str, Any] = field(default_factory=dict)

    @property
    def text(self) -> str:
        return self.body.decode(self.encoding, errors="replace")


class ChromiaDownloaderMiddleware:
    """Async Scrapy Downloader Middleware using a shared `AsyncBrowser` session."""

    def __init__(
        self,
        *,
        profile_name: str = "chrome_160_windows",
        proxy: Optional[str] = None,
        align_geo: bool = False,
        block_resource_types: Optional[Sequence[str]] = None,
        disable_subresource_cache: bool = False,
    ) -> None:
        self._profile_name = profile_name
        self._proxy = proxy
        self._align_geo = align_geo
        self._block_resource_types: List[str] = list(
            block_resource_types
            if block_resource_types is not None
            else ["image", "media", "font"]
        )
        self._disable_subresource_cache = disable_subresource_cache
        self._browser: Optional[AsyncBrowser] = None
        self._lock: Optional[asyncio.Lock] = None
        self._render_lock: Optional[asyncio.Lock] = None

    @classmethod
    def from_crawler(cls, crawler: Any) -> ChromiaDownloaderMiddleware:
        settings = crawler.settings
        mw = cls(
            profile_name=settings.get("CHROMIA_PROFILE", "chrome_160_windows"),
            proxy=settings.get("CHROMIA_PROXY", None),
            align_geo=settings.getbool("CHROMIA_ALIGN_GEO", False),
            block_resource_types=settings.getlist(
                "CHROMIA_BLOCK_RESOURCE_TYPES", ["image", "media", "font"]
            ),
            disable_subresource_cache=settings.getbool(
                "CHROMIA_DISABLE_SUBRESOURCE_CACHE", False
            ),
        )
        if _scrapy_signals is not None:
            crawler.signals.connect(mw.spider_closed, signal=_scrapy_signals.spider_closed)
        return mw

    async def _get_browser(self) -> AsyncBrowser:
        if self._browser is not None:
            return self._browser
        if self._lock is None:
            self._lock = asyncio.Lock()
        async with self._lock:
            if self._browser is None:
                profile = Profile.from_preset(self._profile_name)
                self._browser = await AsyncBrowser.launch(
                    profile=profile,
                    proxy=self._proxy,
                    align_geo=self._align_geo,
                    block_resource_types=self._block_resource_types,
                    disable_subresource_cache=self._disable_subresource_cache,
                )
            return self._browser

    async def process_request(self, request: Any, spider: Any) -> Any:
        opts = request.meta.get("chromia")
        if not opts:
            return None
        cfg: Dict[str, Any] = opts if isinstance(opts, dict) else {}
        browser = await self._get_browser()

        # Optional fast V8-free hybrid API request sharing the live CookieJar + TLS.
        if cfg.get("api_request"):
            resp = await browser.request(
                request.url,
                method=getattr(request, "method", "GET"),
                headers=cfg.get("headers"),
                body=cfg.get("body"),
                header_mode=cfg.get("header_mode", "fetch"),
                timeout_ms=cfg.get("timeout_ms"),
            )
            if resp.get("body_text") is not None:
                body_bytes = str(resp["body_text"]).encode("utf-8")
            elif resp.get("body_base64"):
                body_bytes = base64.b64decode(resp["body_base64"])
            else:
                body_bytes = b""
            extra_meta = {
                "chromia_api_response": resp,
                "chromia_bandwidth": await browser.bandwidth_stats(),
            }
            return self._build_response(
                url=resp["url"],
                status=int(resp["status"]),
                body=body_bytes,
                headers=resp.get("headers") or {},
                request=request,
                extra_meta=extra_meta,
            )

        # Serialize browser render + per-request capture rule mutations so
        # Scrapy's concurrent downloader slots never clobber the active tab or
        # steal each other's captured exchanges (V8-free api_request above stays
        # fully lock-free and concurrent).
        if self._render_lock is None:
            self._render_lock = asyncio.Lock()
        async with self._render_lock:
            capture_rule = cfg.get("capture_rule")
            base_policy = {"block_resource_types": self._block_resource_types}
            if isinstance(capture_rule, dict):
                await browser.set_network_rules(
                    {"capture_rules": [capture_rule], "policy": base_policy}
                )
            try:
                page = await browser.navigate(
                    request.url,
                    max_iterations=int(cfg.get("max_iterations", 5)),
                    timeout_ms=cfg.get("timeout_ms"),
                    wait_for_selector=cfg.get("wait_for_selector"),
                    wait_for_function=cfg.get("wait_for_function"),
                    wait_for_network_idle_ms=cfg.get("wait_for_network_idle_ms"),
                    network_idle_max_inflight=cfg.get("network_idle_max_inflight"),
                )
                captured: List[Dict[str, Any]] = []
                if isinstance(capture_rule, dict) and capture_rule.get("id"):
                    captured = await browser.captured_responses(
                        rule_id=str(capture_rule["id"]),
                        drain=True,
                    )
            finally:
                if isinstance(capture_rule, dict):
                    await browser.set_network_rules(
                        {"capture_rules": [], "policy": base_policy}
                    )

            extra_meta = {
                "chromia_verdict": page.verdict,
                "chromia_is_challenge": page.is_challenge,
                "chromia_captured": captured,
                "chromia_bandwidth": await browser.bandwidth_stats(),
                "chromia_cache": await browser.subresource_cache_stats(),
            }
            return self._build_response(
                url=page.url,
                status=200,
                body=page.html.encode("utf-8"),
                headers={"content-type": "text/html; charset=utf-8"},
                request=request,
                extra_meta=extra_meta,
            )

    def _build_response(
        self,
        *,
        url: str,
        status: int,
        body: bytes,
        headers: Dict[str, str],
        request: Any,
        extra_meta: Dict[str, Any],
    ) -> Any:
        if hasattr(request, "meta") and isinstance(request.meta, dict):
            request.meta.update(extra_meta)
        if _ScrapyHtmlResponse is not None:
            return _ScrapyHtmlResponse(
                url=url,
                status=status,
                headers=headers,
                body=body,
                encoding="utf-8",
                request=request,
            )
        return ChromiaScrapyResponse(
            url=url,
            status=status,
            headers=headers,
            body=body,
            encoding="utf-8",
            request=request,
            meta=dict(extra_meta),
        )

    async def spider_closed(self, spider: Any = None) -> None:
        if self._browser is not None:
            browser = self._browser
            self._browser = None
            await browser.close(save_state=False)
