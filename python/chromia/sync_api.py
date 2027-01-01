"""Transparent synchronous Python facades (`Browser`, `Tab`, `Page`, `Frame`).

Because PyO3 extension classes without `subclass` cannot have Python methods
attached directly, these thin wrappers delegate 100% transparently to `_native`
while adding `eval_json(...)`, `with browser.capture(...)`, and
`with browser.capture_ws(...)` with zero Rust changes (Waves I–IV aligned).
"""

from __future__ import annotations

import os
from types import TracebackType
from typing import Any, Dict, List, Optional, Sequence, Type, Union

from . import _native
from .locator import Locator, normalize_extract_spec
from .sugar import (
    CaptureSession,
    WsCaptureSession,
    normalize_url_pattern,
)

InputFileSpec = Union[str, os.PathLike, Dict[str, Any]]
InputFilesArg = Union[InputFileSpec, Sequence[InputFileSpec]]


def _opt_pattern(pattern: Optional[Union[str, Dict[str, str]]]) -> Optional[Dict[str, str]]:
    return normalize_url_pattern(pattern) if pattern is not None else None


class _SyncDomMixin:
    """Shared sync DOM, Wave I/III interaction, and `eval_json` delegation."""

    _native: Any

    def evaluate(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> str:
        return self._native.evaluate(js, await_promise=await_promise, timeout_ms=timeout_ms)

    def evaluate_json(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> Any:
        """Evaluate `js` and serialize natively in V8 C++ (`v8::json::stringify`)."""
        if not isinstance(js, str) or not js.strip():
            raise ValueError("js expression must be a non-empty string")
        return self._native.evaluate_json(
            js, await_promise=await_promise, timeout_ms=timeout_ms
        )

    def eval_json(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> Any:
        """Evaluate `js` natively via V8 `v8::json::stringify` (immune to tampered `JSON`)."""
        return self.evaluate_json(js, await_promise=await_promise, timeout_ms=timeout_ms)

    def locator(
        self,
        selector: str,
        *,
        nth: Optional[int] = None,
        has_text: Optional[str] = None,
        visible_only: bool = False,
        strict: bool = False,
    ) -> Locator:
        """Return a stateless, chainable Playwright-style `Locator` for `selector`."""
        return Locator.from_selector(
            self._native,
            selector,
            nth=nth,
            has_text=has_text,
            visible_only=visible_only,
            strict=strict,
        )

    def extract(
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
        return self._native.extract(payload)

    def query_text(self, selector: str) -> Optional[str]:
        return self._native.query_text(selector)

    def click(
        self, selector: str, *, button: str = "left", click_count: int = 1,
        humanize: bool = True, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.click(
            selector, button=button, click_count=click_count,
            humanize=humanize, timeout_ms=timeout_ms,
        )

    def type_text(
        self, selector: str, text: str, *, clear: bool = False, press_enter: bool = False,
        humanize: bool = True, wpm: Optional[float] = None, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.type_text(
            selector, text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )

    def type(
        self, selector: str, text: str, *, clear: bool = False, press_enter: bool = False,
        humanize: bool = True, wpm: Optional[float] = None, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.type(
            selector, text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )

    def scroll(
        self, *, selector: Optional[str] = None, delta_x: float = 0.0, delta_y: float = 0.0,
        to_top: bool = False, to_bottom: bool = False, humanize: bool = True,
    ) -> Dict[str, Any]:
        return self._native.scroll(
            selector=selector, delta_x=delta_x, delta_y=delta_y,
            to_top=to_top, to_bottom=to_bottom, humanize=humanize,
        )

    def wait_for(
        self, *, selector: Optional[str] = None, function: Optional[str] = None,
        network_idle_ms: Optional[int] = None, network_idle_max_inflight: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.wait_for(
            selector=selector, function=function, network_idle_ms=network_idle_ms,
            network_idle_max_inflight=network_idle_max_inflight, timeout_ms=timeout_ms,
        )

    def hover(
        self, selector: str, *, humanize: bool = True, timeout_ms: Optional[int] = None
    ) -> Dict[str, Any]:
        return self._native.hover(selector, humanize=humanize, timeout_ms=timeout_ms)

    def press(
        self, key: str, *, selector: Optional[str] = None,
        modifiers: Optional[Sequence[str]] = None, repeat: int = 1,
        humanize: bool = True, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.press(
            key, selector=selector, modifiers=modifiers,
            repeat=repeat, humanize=humanize, timeout_ms=timeout_ms,
        )

    def select_option(
        self, selector: str, *, value: Optional[str] = None,
        values: Optional[Sequence[str]] = None, label: Optional[str] = None,
        labels: Optional[Sequence[str]] = None, index: Optional[int] = None,
        indices: Optional[Sequence[int]] = None, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.select_option(
            selector, value=value, values=values, label=label,
            labels=labels, index=index, indices=indices, timeout_ms=timeout_ms,
        )

    def set_input_files(
        self, selector: str, files: InputFilesArg, *, timeout_ms: Optional[int] = None
    ) -> Dict[str, Any]:
        return self._native.set_input_files(selector, files, timeout_ms=timeout_ms)

    def __getattr__(self, name: str) -> Any:
        return getattr(self._native, name)

    def __repr__(self) -> str:
        return repr(self._native)


class Frame(_SyncDomMixin):
    """Locator targeting a same-origin, nested, srcdoc, or cross-origin `<iframe>`."""

    def __init__(self, native: _native.Frame) -> None:
        self._native = native


class _SyncFrameHostMixin(_SyncDomMixin):
    """Shared sync iframe enumeration and locator helpers for `Page`, `Tab`, `Browser`."""

    def frames(self) -> List[_native.FrameInfo]:
        return self._native.frames()

    def frame(
        self, *, selector: Optional[str] = None, selector_chain: Optional[Sequence[str]] = None,
        name: Optional[str] = None, url_substring: Optional[str] = None,
        frame_id: Optional[str] = None, index: Optional[int] = None,
    ) -> Frame:
        chain = list(selector_chain) if selector_chain is not None else None
        return Frame(
            self._native.frame(
                selector=selector, selector_chain=chain, name=name,
                url_substring=url_substring, frame_id=frame_id, index=index,
            )
        )


class Page(_SyncFrameHostMixin):
    """Rendered page snapshot bound to a live tab inside a `Browser`."""

    def __init__(self, native: _native.Page) -> None:
        self._native = native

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


class Tab(_SyncFrameHostMixin):
    """Handle to a specific tab inside a `Browser`'s shared `BrowserContext`."""

    def __init__(self, native: _native.Tab) -> None:
        self._native = native

    @property
    def tab_id(self) -> str:
        return self._native.tab_id

    def info(self) -> _native.TabInfo:
        return self._native.info()

    def navigate(
        self, url: str, max_iterations: int = 5, *, timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None, wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        include_html: bool = True, include_text: bool = True,
    ) -> Page:
        return Page(
            self._native.navigate(
                url, max_iterations, timeout_ms=timeout_ms,
                wait_for_selector=wait_for_selector, wait_for_function=wait_for_function,
                wait_for_network_idle_ms=wait_for_network_idle_ms,
                network_idle_max_inflight=network_idle_max_inflight,
                include_html=include_html, include_text=include_text,
            )
        )

    def snapshot(self) -> Page:
        return Page(self._native.snapshot())

    def activate(self) -> _native.TabInfo:
        return self._native.activate()

    def close(self) -> None:
        self._native.close()


class Browser(_SyncFrameHostMixin):
    """Isolated stealth browser instance with `eval_json`, `capture()`, and `capture_ws()`."""

    def __init__(
        self, profile: Optional[_native.Profile] = None, *, proxy: Optional[str] = None,
        align_geo: bool = False, profile_id: Optional[str] = None,
        data_dir: Optional[str] = None, max_tabs: int = 32,
        block_resource_types: Optional[Sequence[str]] = None,
        network_rules: Optional[Dict[str, Any]] = None,
        disable_subresource_cache: bool = False,
    ) -> None:
        self._native = _native.Browser(
            profile=profile, proxy=proxy, align_geo=align_geo,
            profile_id=profile_id, data_dir=data_dir, max_tabs=max_tabs,
            block_resource_types=block_resource_types, network_rules=network_rules,
            disable_subresource_cache=disable_subresource_cache,
        )

    @classmethod
    def _from_native(cls, native: Any) -> Browser:
        inst = cls.__new__(cls)
        inst._native = native
        return inst

    def navigate(
        self, url: str, max_iterations: int = 5, *, timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None, wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        include_html: bool = True, include_text: bool = True,
    ) -> Page:
        return Page(
            self._native.navigate(
                url, max_iterations, timeout_ms=timeout_ms,
                wait_for_selector=wait_for_selector, wait_for_function=wait_for_function,
                wait_for_network_idle_ms=wait_for_network_idle_ms,
                network_idle_max_inflight=network_idle_max_inflight,
                include_html=include_html, include_text=include_text,
            )
        )

    def new_tab(
        self, url: Optional[str] = None, *, name: Optional[str] = None,
        activate: bool = True, max_iterations: int = 5, timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None, wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
    ) -> Tab:
        return Tab(
            self._native.new_tab(
                url, name=name, activate=activate, max_iterations=max_iterations,
                timeout_ms=timeout_ms, wait_for_selector=wait_for_selector,
                wait_for_function=wait_for_function,
                wait_for_network_idle_ms=wait_for_network_idle_ms,
                network_idle_max_inflight=network_idle_max_inflight,
            )
        )

    def tabs(self) -> List[_native.TabInfo]:
        return self._native.tabs()

    def tab(self, tab_id: str) -> Tab:
        return Tab(self._native.tab(tab_id))

    def active_tab(self) -> Tab:
        return Tab(self._native.active_tab())

    def activate_tab(self, tab_id: str) -> _native.TabInfo:
        return self._native.activate_tab(tab_id)

    def close_tab(self, tab_id: str) -> None:
        self._native.close_tab(tab_id)

    def set_network_rules(self, rules: Dict[str, Any]) -> None:
        self._native.set_network_rules(rules)

    def network_rules(self) -> Dict[str, Any]:
        return self._native.network_rules()

    def capture(
        self, url_pattern: Union[str, Dict[str, str]], *,
        methods: Optional[Sequence[str]] = None, content_types: Optional[Sequence[str]] = None,
        max_body_bytes: Optional[int] = None, capture_request_headers: bool = False,
        capture_request_body: bool = False,
    ) -> CaptureSession:
        """Return a context manager installing a temporary HTTP capture rule."""
        return CaptureSession(
            self, url_pattern, methods=methods, content_types=content_types,
            max_body_bytes=max_body_bytes, capture_request_headers=capture_request_headers,
            capture_request_body=capture_request_body,
        )

    def capture_ws(
        self, url_pattern: Union[str, Dict[str, str]], *,
        direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        include_binary: bool = False, max_payload_bytes: Optional[int] = None,
    ) -> WsCaptureSession:
        """Return a context manager installing a temporary WebSocket capture rule."""
        return WsCaptureSession(
            self, url_pattern, direction=direction, payload_pattern=payload_pattern,
            include_binary=include_binary, max_payload_bytes=max_payload_bytes,
        )

    def captured_responses(
        self, *, rule_id: Optional[str] = None, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, drain: bool = False, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return self._native.captured_responses(
            rule_id=rule_id, since_seq=since_seq, tab_id=tab_id, drain=drain, limit=limit
        )

    def wait_for_response(
        self, *, rule_id: Optional[str] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        methods: Optional[Sequence[str]] = None, status: Optional[int] = None,
        tab_id: Optional[str] = None, since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.wait_for_response(
            rule_id=rule_id, url_pattern=_opt_pattern(url_pattern), methods=methods,
            status=status, tab_id=tab_id, since_seq=since_seq, timeout_ms=timeout_ms,
        )

    def captured_ws_frames(
        self, *, rule_id: Optional[str] = None, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, ws_id: Optional[int] = None,
        direction: Optional[str] = None, drain: bool = False, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return self._native.captured_ws_frames(
            rule_id=rule_id, since_seq=since_seq, tab_id=tab_id,
            ws_id=ws_id, direction=direction, drain=drain, limit=limit,
        )

    def wait_for_ws_frame(
        self, *, rule_id: Optional[str] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        tab_id: Optional[str] = None, since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.wait_for_ws_frame(
            rule_id=rule_id, url_pattern=_opt_pattern(url_pattern), direction=direction,
            payload_pattern=_opt_pattern(payload_pattern), tab_id=tab_id,
            since_seq=since_seq, timeout_ms=timeout_ms,
        )

    def request(
        self, url: str, *, method: str = "GET", headers: Optional[Dict[str, str]] = None,
        body: Optional[str] = None, body_base64: Optional[str] = None,
        header_mode: str = "fetch", referer: Optional[str] = None,
        follow_redirects: bool = True, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.request(
            url, method=method, headers=headers, body=body, body_base64=body_base64,
            header_mode=header_mode, referer=referer,
            follow_redirects=follow_redirects, timeout_ms=timeout_ms,
        )

    def bandwidth_stats(self) -> Dict[str, Any]:
        return self._native.bandwidth_stats()

    def subresource_cache_stats(self) -> Optional[Dict[str, Any]]:
        return self._native.subresource_cache_stats()

    def clear_subresource_cache(self) -> None:
        self._native.clear_subresource_cache()

    def downloads(
        self, *, tab_id: Optional[str] = None, since_seq: Optional[int] = None,
        filename_pattern: Optional[Union[str, Dict[str, str]]] = None,
        drain: bool = False, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return self._native.downloads(
            tab_id=tab_id, since_seq=since_seq, filename_pattern=_opt_pattern(filename_pattern),
            drain=drain, limit=limit,
        )

    def clear_downloads(self) -> int:
        return self._native.clear_downloads()

    def wait_for_download(
        self, *, tab_id: Optional[str] = None, since_seq: Optional[int] = None,
        filename_pattern: Optional[Union[str, Dict[str, str]]] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._native.wait_for_download(
            tab_id=tab_id, since_seq=since_seq, filename_pattern=_opt_pattern(filename_pattern),
            url_pattern=_opt_pattern(url_pattern), timeout_ms=timeout_ms,
        )

    def export_state(self) -> str:
        return self._native.export_state()

    def import_state(self, state_json: str) -> None:
        self._native.import_state(state_json)

    def save_state(self) -> None:
        self._native.save_state()

    def info(self) -> Dict[str, Any]:
        return self._native.info()

    def close(self, save_state: bool = False) -> None:
        self._native.close(save_state)

    def __enter__(self) -> Browser:
        return self

    def __exit__(
        self, exc_type: Optional[Type[BaseException]], exc: Optional[BaseException],
        tb: Optional[TracebackType],
    ) -> bool:
        self.close(save_state=False)
        return False
