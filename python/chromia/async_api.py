"""Asyncio wrappers (`AsyncBrowser`, `AsyncTab`, `AsyncPage`) for Chromia.

Uses `asyncio.get_running_loop().run_in_executor` with `functools.partial` for
full Python 3.8+ compatibility. Because the compiled Rust extension releases
the GIL around every blocking engine call, concurrent coroutines (for example,
`wait_for_response` alongside `navigate`, or multi-tab crawls) execute in true
parallel without blocking the event loop.
"""

from __future__ import annotations

import asyncio
import functools
import os
from types import TracebackType
from typing import Any, Callable, Dict, List, Optional, Sequence, Type, TypeVar, Union

from . import _native
from .locator import AsyncLocator, normalize_extract_spec
from .sugar import (
    AsyncCaptureSession,
    AsyncWsCaptureSession,
    normalize_url_pattern,
)

InputFileSpec = Union[str, os.PathLike, Dict[str, Any]]
InputFilesArg = Union[InputFileSpec, Sequence[InputFileSpec]]

_T = TypeVar("_T")


def _opt_pattern(pattern: Optional[Union[str, Dict[str, str]]]) -> Optional[Dict[str, str]]:
    return normalize_url_pattern(pattern) if pattern is not None else None


async def _run(fn: Callable[..., _T], *args: Any, **kwargs: Any) -> _T:
    loop = asyncio.get_running_loop()
    return await loop.run_in_executor(None, functools.partial(fn, *args, **kwargs))


class _AsyncDomMixin:
    """Shared async DOM interaction methods for `AsyncPage`, `AsyncTab`, and `AsyncBrowser`."""

    async def _dom_target(self) -> Any:
        raise NotImplementedError

    async def evaluate(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> str:
        target = await self._dom_target()
        return await _run(target.evaluate, js, await_promise=await_promise, timeout_ms=timeout_ms)

    async def evaluate_json(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> Any:
        """Evaluate `js` and serialize natively in V8 C++ (`v8::json::stringify`)."""
        if not isinstance(js, str) or not js.strip():
            raise ValueError("js expression must be a non-empty string")
        target = await self._dom_target()
        return await _run(
            target.evaluate_json, js, await_promise=await_promise, timeout_ms=timeout_ms
        )

    async def eval_json(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> Any:
        """Evaluate `js` natively via V8 `v8::json::stringify` (immune to tampered `JSON`)."""
        return await self.evaluate_json(js, await_promise=await_promise, timeout_ms=timeout_ms)

    def locator(
        self,
        selector: str,
        *,
        nth: Optional[int] = None,
        has_text: Optional[str] = None,
        visible_only: bool = False,
        strict: bool = False,
    ) -> AsyncLocator:
        """Return a stateless, chainable asynchronous `AsyncLocator` for `selector`."""
        return AsyncLocator.from_selector(
            self,
            selector,
            nth=nth,
            has_text=has_text,
            visible_only=visible_only,
            strict=strict,
        )

    async def extract(
        self,
        spec: Optional[Dict[str, Any]] = None,
        *,
        fields: Optional[Dict[str, Any]] = None,
        base_selector: Optional[str] = None,
        offset: int = 0,
        limit: Optional[int] = None,
        frame: Optional[Dict[str, Any]] = None,
    ) -> Dict[str, Any]:
        """Run a native zero-eval batch structured DOM extraction."""
        payload = normalize_extract_spec(
            spec,
            fields=fields,
            base_selector=base_selector,
            offset=offset,
            limit=limit,
            frame=frame,
        )
        target = await self._dom_target()
        return await _run(target.extract, payload)

    async def query_text(self, selector: str) -> Optional[str]:
        return await _run((await self._dom_target()).query_text, selector)

    async def click(
        self, selector: str, *, button: str = "left", click_count: int = 1,
        humanize: bool = True, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(
            target.click, selector, button=button, click_count=click_count,
            humanize=humanize, timeout_ms=timeout_ms,
        )

    async def type_text(
        self, selector: str, text: str, *, clear: bool = False, press_enter: bool = False,
        humanize: bool = True, wpm: Optional[float] = None, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(
            target.type_text, selector, text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )

    async def type(
        self, selector: str, text: str, *, clear: bool = False, press_enter: bool = False,
        humanize: bool = True, wpm: Optional[float] = None, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return await self.type_text(
            selector, text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )

    async def scroll(
        self, *, selector: Optional[str] = None, delta_x: float = 0.0, delta_y: float = 0.0,
        to_top: bool = False, to_bottom: bool = False, humanize: bool = True,
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(
            target.scroll, selector=selector, delta_x=delta_x, delta_y=delta_y,
            to_top=to_top, to_bottom=to_bottom, humanize=humanize,
        )

    async def wait_for(
        self,
        *,
        selector: Optional[str] = None,
        function: Optional[str] = None,
        network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(
            target.wait_for, selector=selector, function=function,
            network_idle_ms=network_idle_ms,
            network_idle_max_inflight=network_idle_max_inflight, timeout_ms=timeout_ms,
        )

    async def hover(
        self, selector: str, *, humanize: bool = True, timeout_ms: Optional[int] = None
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(target.hover, selector, humanize=humanize, timeout_ms=timeout_ms)

    async def press(
        self,
        key: str,
        *,
        selector: Optional[str] = None,
        modifiers: Optional[Sequence[str]] = None,
        repeat: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(
            target.press, key, selector=selector, modifiers=modifiers,
            repeat=repeat, humanize=humanize, timeout_ms=timeout_ms,
        )

    async def select_option(
        self,
        selector: str,
        *,
        value: Optional[str] = None,
        values: Optional[Sequence[str]] = None,
        label: Optional[str] = None,
        labels: Optional[Sequence[str]] = None,
        index: Optional[int] = None,
        indices: Optional[Sequence[int]] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(
            target.select_option, selector, value=value, values=values, label=label,
            labels=labels, index=index, indices=indices, timeout_ms=timeout_ms,
        )

    async def set_input_files(
        self,
        selector: str,
        files: InputFilesArg,
        *,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        target = await self._dom_target()
        return await _run(target.set_input_files, selector, files, timeout_ms=timeout_ms)


class AsyncFrame(_AsyncDomMixin):
    """Async wrapper over a `Frame` locator targeting an `<iframe>`."""

    def __init__(self, native: _native.Frame) -> None:
        self._native = native

    async def _dom_target(self) -> _native.Frame:
        return self._native

    def __repr__(self) -> str:
        return f"AsyncFrame({self._native!r})"


class _AsyncFrameHostMixin(_AsyncDomMixin):
    """Shared async iframe enumeration and locator methods."""

    async def frames(self) -> List[_native.FrameInfo]:
        return await _run((await self._dom_target()).frames)

    async def frame(
        self,
        *,
        selector: Optional[str] = None,
        selector_chain: Optional[Sequence[str]] = None,
        name: Optional[str] = None,
        url_substring: Optional[str] = None,
        frame_id: Optional[str] = None,
        index: Optional[int] = None,
    ) -> AsyncFrame:
        target = await self._dom_target()
        chain = list(selector_chain) if selector_chain is not None else None
        native = await _run(
            target.frame,
            selector=selector,
            selector_chain=chain,
            name=name,
            url_substring=url_substring,
            frame_id=frame_id,
            index=index,
        )
        return AsyncFrame(native)


class AsyncPage(_AsyncFrameHostMixin):
    """Async wrapper over a rendered `Page` bound to a live tab."""

    def __init__(self, native: _native.Page) -> None:
        self._native = native

    async def _dom_target(self) -> _native.Page:
        return self._native

    @property
    def url(self) -> str:
        return self._native.url

    @property
    def title(self) -> str:
        return self._native.title

    @property
    def html(self) -> str:
        return self._native.html

    @property
    def text(self) -> str:
        return self._native.text

    @property
    def verdict(self) -> str:
        return self._native.verdict

    @property
    def is_challenge(self) -> bool:
        return self._native.is_challenge

    @property
    def tab_id(self) -> str:
        return self._native.tab_id

    def __repr__(self) -> str:
        return f"AsyncPage({self._native!r})"


class AsyncTab(_AsyncFrameHostMixin):
    """Async wrapper over a single `Tab` inside an `AsyncBrowser`."""

    def __init__(self, native: _native.Tab) -> None:
        self._native = native

    async def _dom_target(self) -> _native.Tab:
        return self._native

    @property
    def tab_id(self) -> str:
        return self._native.tab_id

    async def info(self) -> _native.TabInfo:
        return await _run(self._native.info)

    async def navigate(
        self,
        url: str,
        max_iterations: int = 5,
        *,
        timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None,
        wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        include_html: bool = True,
        include_text: bool = True,
    ) -> AsyncPage:
        page = await _run(
            self._native.navigate, url, max_iterations, timeout_ms=timeout_ms,
            wait_for_selector=wait_for_selector, wait_for_function=wait_for_function,
            wait_for_network_idle_ms=wait_for_network_idle_ms,
            network_idle_max_inflight=network_idle_max_inflight,
            include_html=include_html, include_text=include_text,
        )
        return AsyncPage(page)

    async def snapshot(self) -> AsyncPage:
        return AsyncPage(await _run(self._native.snapshot))

    async def activate(self) -> _native.TabInfo:
        return await _run(self._native.activate)

    async def close(self) -> None:
        await _run(self._native.close)

    def __repr__(self) -> str:
        return f"AsyncTab({self._native!r})"


class AsyncBrowser(_AsyncFrameHostMixin):
    """Asyncio-native stealth browser supporting `async with AsyncBrowser(...) as b:`."""

    def __init__(
        self,
        profile: Optional[_native.Profile] = None,
        *,
        proxy: Optional[str] = None,
        align_geo: bool = False,
        profile_id: Optional[str] = None,
        data_dir: Optional[str] = None,
        max_tabs: int = 32,
        block_resource_types: Optional[Sequence[str]] = None,
        network_rules: Optional[Dict[str, Any]] = None,
        disable_subresource_cache: bool = False,
    ) -> None:
        self._init_kwargs: Dict[str, Any] = {
            "profile": profile, "proxy": proxy, "align_geo": align_geo,
            "profile_id": profile_id, "data_dir": data_dir, "max_tabs": max_tabs,
            "block_resource_types": block_resource_types, "network_rules": network_rules,
            "disable_subresource_cache": disable_subresource_cache,
        }
        self._native: Optional[_native.Browser] = None
        self._closed: bool = False
        self._lock: Optional[asyncio.Lock] = None

    @classmethod
    async def launch(cls, *args: Any, **kwargs: Any) -> AsyncBrowser:
        """Create and eagerly start an `AsyncBrowser` off the event-loop thread."""
        browser = cls(*args, **kwargs)
        await browser._ensure_open()
        return browser

    async def _dom_target(self) -> _native.Browser:
        return await self._ensure_open()

    async def _ensure_open(self) -> _native.Browser:
        if self._closed:
            raise _native.ChromiaError("browser is closed")
        if self._native is not None:
            return self._native
        if self._lock is None:
            self._lock = asyncio.Lock()
        async with self._lock:
            if self._closed:
                raise _native.ChromiaError("browser is closed")
            if self._native is None:
                self._native = await _run(_native.Browser, **self._init_kwargs)
            return self._native

    async def __aenter__(self) -> AsyncBrowser:
        await self._ensure_open()
        return self

    async def __aexit__(
        self,
        exc_type: Optional[Type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
    ) -> None:
        await self.close(save_state=False)

    async def navigate(
        self,
        url: str,
        max_iterations: int = 5,
        *,
        timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None,
        wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        include_html: bool = True,
        include_text: bool = True,
    ) -> AsyncPage:
        b = await self._ensure_open()
        page = await _run(
            b.navigate, url, max_iterations, timeout_ms=timeout_ms,
            wait_for_selector=wait_for_selector, wait_for_function=wait_for_function,
            wait_for_network_idle_ms=wait_for_network_idle_ms,
            network_idle_max_inflight=network_idle_max_inflight,
            include_html=include_html, include_text=include_text,
        )
        return AsyncPage(page)

    async def new_tab(
        self,
        url: Optional[str] = None,
        *,
        name: Optional[str] = None,
        activate: bool = True,
        max_iterations: int = 5,
        timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None,
        wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
    ) -> AsyncTab:
        b = await self._ensure_open()
        tab = await _run(
            b.new_tab, url, name=name, activate=activate, max_iterations=max_iterations,
            timeout_ms=timeout_ms, wait_for_selector=wait_for_selector,
            wait_for_function=wait_for_function,
            wait_for_network_idle_ms=wait_for_network_idle_ms,
            network_idle_max_inflight=network_idle_max_inflight,
        )
        return AsyncTab(tab)

    async def tabs(self) -> List[_native.TabInfo]:
        return await _run((await self._ensure_open()).tabs)

    async def tab(self, tab_id: str) -> AsyncTab:
        return AsyncTab(await _run((await self._ensure_open()).tab, tab_id))

    async def active_tab(self) -> AsyncTab:
        return AsyncTab(await _run((await self._ensure_open()).active_tab))

    async def activate_tab(self, tab_id: str) -> _native.TabInfo:
        return await _run((await self._ensure_open()).activate_tab, tab_id)

    async def close_tab(self, tab_id: str) -> None:
        await _run((await self._ensure_open()).close_tab, tab_id)

    async def set_network_rules(self, rules: Dict[str, Any]) -> None:
        await _run((await self._ensure_open()).set_network_rules, rules)

    async def network_rules(self) -> Dict[str, Any]:
        return await _run((await self._ensure_open()).network_rules)

    def capture(
        self,
        url_pattern: Union[str, Dict[str, str]],
        *,
        methods: Optional[Sequence[str]] = None,
        content_types: Optional[Sequence[str]] = None,
        max_body_bytes: Optional[int] = None,
        capture_request_headers: bool = False,
        capture_request_body: bool = False,
    ) -> AsyncCaptureSession:
        """Return an async context manager installing a temporary HTTP capture rule."""
        return AsyncCaptureSession(
            self,
            url_pattern,
            methods=methods,
            content_types=content_types,
            max_body_bytes=max_body_bytes,
            capture_request_headers=capture_request_headers,
            capture_request_body=capture_request_body,
        )

    def capture_ws(
        self,
        url_pattern: Union[str, Dict[str, str]],
        *,
        direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        include_binary: bool = False,
        max_payload_bytes: Optional[int] = None,
    ) -> AsyncWsCaptureSession:
        """Return an async context manager installing a temporary WebSocket capture rule."""
        return AsyncWsCaptureSession(
            self,
            url_pattern,
            direction=direction,
            payload_pattern=payload_pattern,
            include_binary=include_binary,
            max_payload_bytes=max_payload_bytes,
        )

    async def captured_responses(
        self,
        *,
        rule_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        tab_id: Optional[str] = None,
        drain: bool = False,
        limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        b = await self._ensure_open()
        return await _run(
            b.captured_responses, rule_id=rule_id, since_seq=since_seq,
            tab_id=tab_id, drain=drain, limit=limit,
        )

    async def wait_for_response(
        self,
        *,
        rule_id: Optional[str] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        methods: Optional[Sequence[str]] = None,
        status: Optional[int] = None,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        pat = _opt_pattern(url_pattern)
        b = await self._ensure_open()
        return await _run(
            b.wait_for_response, rule_id=rule_id, url_pattern=pat,
            methods=methods, status=status, tab_id=tab_id,
            since_seq=since_seq, timeout_ms=timeout_ms,
        )

    async def captured_ws_frames(
        self,
        *,
        rule_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        tab_id: Optional[str] = None,
        ws_id: Optional[int] = None,
        direction: Optional[str] = None,
        drain: bool = False,
        limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        b = await self._ensure_open()
        return await _run(
            b.captured_ws_frames, rule_id=rule_id, since_seq=since_seq,
            tab_id=tab_id, ws_id=ws_id, direction=direction,
            drain=drain, limit=limit,
        )

    async def wait_for_ws_frame(
        self,
        *,
        rule_id: Optional[str] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        url_pat = _opt_pattern(url_pattern)
        payload_pat = _opt_pattern(payload_pattern)
        b = await self._ensure_open()
        return await _run(
            b.wait_for_ws_frame, rule_id=rule_id, url_pattern=url_pat,
            direction=direction, payload_pattern=payload_pat,
            tab_id=tab_id, since_seq=since_seq, timeout_ms=timeout_ms,
        )

    async def request(
        self,
        url: str,
        *,
        method: str = "GET",
        headers: Optional[Dict[str, str]] = None,
        body: Optional[str] = None,
        body_base64: Optional[str] = None,
        header_mode: str = "fetch",
        referer: Optional[str] = None,
        follow_redirects: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        b = await self._ensure_open()
        return await _run(
            b.request, url, method=method, headers=headers, body=body,
            body_base64=body_base64, header_mode=header_mode, referer=referer,
            follow_redirects=follow_redirects, timeout_ms=timeout_ms,
        )

    async def bandwidth_stats(self) -> Dict[str, Any]:
        return await _run((await self._ensure_open()).bandwidth_stats)

    async def subresource_cache_stats(self) -> Optional[Dict[str, Any]]:
        return await _run((await self._ensure_open()).subresource_cache_stats)

    async def clear_subresource_cache(self) -> None:
        await _run((await self._ensure_open()).clear_subresource_cache)

    async def downloads(
        self,
        *,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        filename_pattern: Optional[Union[str, Dict[str, str]]] = None,
        drain: bool = False,
        limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        pat = _opt_pattern(filename_pattern)
        b = await self._ensure_open()
        return await _run(
            b.downloads, tab_id=tab_id, since_seq=since_seq,
            filename_pattern=pat, drain=drain, limit=limit,
        )

    async def clear_downloads(self) -> int:
        return await _run((await self._ensure_open()).clear_downloads)

    async def wait_for_download(
        self,
        *,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        filename_pattern: Optional[Union[str, Dict[str, str]]] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        fname_pat = _opt_pattern(filename_pattern)
        url_pat = _opt_pattern(url_pattern)
        b = await self._ensure_open()
        return await _run(
            b.wait_for_download, tab_id=tab_id, since_seq=since_seq,
            filename_pattern=fname_pat, url_pattern=url_pat,
            timeout_ms=timeout_ms,
        )

    async def export_state(self) -> str:
        return await _run((await self._ensure_open()).export_state)

    async def import_state(self, state_json: str) -> None:
        await _run((await self._ensure_open()).import_state, state_json)

    async def save_state(self) -> None:
        await _run((await self._ensure_open()).save_state)

    async def info(self) -> Dict[str, Any]:
        return await _run((await self._ensure_open()).info)

    async def _close_locked(self, save_state: bool) -> None:
        if self._closed:
            return
        self._closed = True
        native = self._native
        self._native = None
        if native is not None:
            await _run(native.close, save_state)

    async def close(self, save_state: bool = False) -> None:
        if self._lock is not None:
            async with self._lock:
                await self._close_locked(save_state)
        else:
            await self._close_locked(save_state)

    def __repr__(self) -> str:
        state = "closed" if self._closed else ("open" if self._native is not None else "pending")
        return f"AsyncBrowser(state={state!r})"
