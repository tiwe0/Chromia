"""PEP 561 type stubs for the compiled `chromia._native` PyO3 extension.

Public `chromia.Browser`, `chromia.Tab`, `chromia.Page`, and `chromia.Frame`
(exported from `chromia/__init__.py` via `chromia.sync_api` and `chromia.sugar`)
transparently wrap these native classes and add `eval_json(...)`,
`browser.capture(...)`, and `browser.capture_ws(...)`.
"""

from __future__ import annotations

import os
from types import TracebackType
from typing import Any, Dict, List, Optional, Sequence, Type, Union

InputFileSpec = Union[str, os.PathLike, Dict[str, Any]]
InputFilesArg = Union[InputFileSpec, Sequence[InputFileSpec]]

class ChromiaError(RuntimeError): ...
class NavigationTimeoutError(ChromiaError): ...
class EvaluateTimeoutError(ChromiaError): ...
class WaitTimeoutError(ChromiaError): ...
class ElementNotFoundError(ChromiaError): ...
class FrameNotFoundError(ChromiaError): ...
class TabNotFoundError(ChromiaError): ...

class Profile:
    """Coherent browser identity (BoringSSL TLS/JA4, HTTP/2, navigator, GPU, seeds)."""

    @staticmethod
    def chrome() -> Profile: ...
    @staticmethod
    def chrome_160_macos() -> Profile: ...
    @staticmethod
    def chrome_160_windows() -> Profile: ...
    @staticmethod
    def chrome_160_linux() -> Profile: ...
    @staticmethod
    def chrome_160_ru() -> Profile: ...
    @staticmethod
    def chrome_160_cn() -> Profile: ...
    @staticmethod
    def chrome_160_de() -> Profile: ...
    @staticmethod
    def chrome_160_jp() -> Profile: ...
    @staticmethod
    def firefox() -> Profile: ...
    @staticmethod
    def iphone() -> Profile: ...
    @staticmethod
    def pixel() -> Profile: ...
    @staticmethod
    def pixel_9_pro_chrome_160() -> Profile: ...
    @staticmethod
    def chrome_148_macos() -> Profile: ...
    @staticmethod
    def chrome_148_windows() -> Profile: ...
    @staticmethod
    def chrome_148_linux() -> Profile: ...
    @staticmethod
    def chrome_148_ru() -> Profile: ...
    @staticmethod
    def chrome_148_cn() -> Profile: ...
    @staticmethod
    def chrome_148_de() -> Profile: ...
    @staticmethod
    def chrome_148_jp() -> Profile: ...
    @staticmethod
    def pixel_9_pro_chrome_148() -> Profile: ...
    @staticmethod
    def from_preset(name: str) -> Profile: ...
    @staticmethod
    def from_file(path: str) -> Profile: ...
    def __repr__(self) -> str: ...

class TabInfo:
    """Metadata snapshot for a single tab inside a `Browser`."""

    @property
    def tab_id(self) -> str: ...
    @property
    def url(self) -> Optional[str]: ...
    @property
    def title(self) -> Optional[str]: ...
    @property
    def verdict(self) -> Optional[str]: ...
    @property
    def name(self) -> Optional[str]: ...
    @property
    def opener_tab_id(self) -> Optional[str]: ...
    @property
    def active(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    @property
    def created_at(self) -> str: ...
    def to_dict(self) -> Dict[str, Any]: ...
    def __repr__(self) -> str: ...

class FrameInfo:
    """Metadata snapshot for an active `<iframe>` on a page."""

    @property
    def frame_id(self) -> str: ...
    @property
    def index(self) -> int: ...
    @property
    def name(self) -> Optional[str]: ...
    @property
    def id_attr(self) -> Optional[str]: ...
    @property
    def url(self) -> str: ...
    @property
    def src(self) -> Optional[str]: ...
    @property
    def same_origin(self) -> bool: ...
    @property
    def parent_frame_id(self) -> Optional[str]: ...
    @property
    def element_count(self) -> int: ...
    @property
    def rect(self) -> Dict[str, float]: ...
    def to_dict(self) -> Dict[str, Any]: ...
    def __repr__(self) -> str: ...

class Frame:
    """Locator targeting a same-origin, nested, srcdoc, or cross-origin `<iframe>`."""

    def evaluate(
        self,
        js: str,
        *,
        await_promise: bool = False,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
    def query_text(self, selector: str) -> Optional[str]: ...
    def click(
        self,
        selector: str,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type_text(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def scroll(
        self,
        *,
        selector: Optional[str] = None,
        delta_x: float = 0.0,
        delta_y: float = 0.0,
        to_top: bool = False,
        to_bottom: bool = False,
        humanize: bool = True,
    ) -> Dict[str, Any]: ...
    def wait_for(
        self,
        *,
        selector: Optional[str] = None,
        function: Optional[str] = None,
        network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def hover(
        self, selector: str, *, humanize: bool = True, timeout_ms: Optional[int] = None
    ) -> Dict[str, Any]: ...
    def press(
        self,
        key: str,
        *,
        selector: Optional[str] = None,
        modifiers: Optional[Sequence[str]] = None,
        repeat: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def select_option(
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
    ) -> Dict[str, Any]: ...
    def set_input_files(
        self,
        selector: str,
        files: InputFilesArg,
        *,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def __repr__(self) -> str: ...

class Page:
    """Rendered page snapshot bound to a live tab inside a `Browser`."""

    @property
    def url(self) -> str: ...
    @property
    def title(self) -> str: ...
    @property
    def html(self) -> str: ...
    @property
    def text(self) -> str: ...
    @property
    def verdict(self) -> str: ...
    @property
    def is_challenge(self) -> bool: ...
    @property
    def tab_id(self) -> str: ...
    def evaluate(
        self,
        js: str,
        *,
        await_promise: bool = False,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
    def query_text(self, selector: str) -> Optional[str]: ...
    def click(
        self,
        selector: str,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type_text(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def scroll(
        self,
        *,
        selector: Optional[str] = None,
        delta_x: float = 0.0,
        delta_y: float = 0.0,
        to_top: bool = False,
        to_bottom: bool = False,
        humanize: bool = True,
    ) -> Dict[str, Any]: ...
    def wait_for(
        self,
        *,
        selector: Optional[str] = None,
        function: Optional[str] = None,
        network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def hover(
        self, selector: str, *, humanize: bool = True, timeout_ms: Optional[int] = None
    ) -> Dict[str, Any]: ...
    def press(
        self,
        key: str,
        *,
        selector: Optional[str] = None,
        modifiers: Optional[Sequence[str]] = None,
        repeat: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def select_option(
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
    ) -> Dict[str, Any]: ...
    def set_input_files(
        self,
        selector: str,
        files: InputFilesArg,
        *,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def frames(self) -> List[FrameInfo]: ...
    def frame(
        self,
        *,
        selector: Optional[str] = None,
        selector_chain: Optional[Sequence[str]] = None,
        name: Optional[str] = None,
        url_substring: Optional[str] = None,
        frame_id: Optional[str] = None,
        index: Optional[int] = None,
    ) -> Frame: ...
    def __repr__(self) -> str: ...

class Tab:
    """Handle to a specific tab inside a `Browser`'s shared `BrowserContext`."""

    @property
    def tab_id(self) -> str: ...
    def info(self) -> TabInfo: ...
    def navigate(
        self,
        url: str,
        max_iterations: int = 5,
        *,
        timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None,
        wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
    ) -> Page: ...
    def snapshot(self) -> Page: ...
    def evaluate(
        self,
        js: str,
        *,
        await_promise: bool = False,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
    def query_text(self, selector: str) -> Optional[str]: ...
    def click(
        self,
        selector: str,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type_text(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def scroll(
        self,
        *,
        selector: Optional[str] = None,
        delta_x: float = 0.0,
        delta_y: float = 0.0,
        to_top: bool = False,
        to_bottom: bool = False,
        humanize: bool = True,
    ) -> Dict[str, Any]: ...
    def wait_for(
        self,
        *,
        selector: Optional[str] = None,
        function: Optional[str] = None,
        network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def hover(
        self, selector: str, *, humanize: bool = True, timeout_ms: Optional[int] = None
    ) -> Dict[str, Any]: ...
    def press(
        self,
        key: str,
        *,
        selector: Optional[str] = None,
        modifiers: Optional[Sequence[str]] = None,
        repeat: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def select_option(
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
    ) -> Dict[str, Any]: ...
    def set_input_files(
        self,
        selector: str,
        files: InputFilesArg,
        *,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def frames(self) -> List[FrameInfo]: ...
    def frame(
        self,
        *,
        selector: Optional[str] = None,
        selector_chain: Optional[Sequence[str]] = None,
        name: Optional[str] = None,
        url_substring: Optional[str] = None,
        frame_id: Optional[str] = None,
        index: Optional[int] = None,
    ) -> Frame: ...
    def activate(self) -> TabInfo: ...
    def close(self) -> None: ...
    def __repr__(self) -> str: ...

class Browser:
    """Isolated stealth browser instance backed by a multi-tab `SharedBrowserContext`."""

    def __init__(
        self,
        profile: Optional[Profile] = None,
        *,
        proxy: Optional[str] = None,
        align_geo: bool = False,
        profile_id: Optional[str] = None,
        data_dir: Optional[str] = None,
        max_tabs: int = 32,
        block_resource_types: Optional[Sequence[str]] = None,
        network_rules: Optional[Dict[str, Any]] = None,
        disable_subresource_cache: bool = False,
    ) -> None: ...
    def navigate(
        self,
        url: str,
        max_iterations: int = 5,
        *,
        timeout_ms: Optional[int] = None,
        wait_for_selector: Optional[str] = None,
        wait_for_function: Optional[str] = None,
        wait_for_network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
    ) -> Page: ...
    def evaluate(
        self,
        js: str,
        *,
        await_promise: bool = False,
        timeout_ms: Optional[int] = None,
    ) -> str: ...
    def query_text(self, selector: str) -> Optional[str]: ...
    def click(
        self,
        selector: str,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type_text(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def type(
        self,
        selector: str,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def scroll(
        self,
        *,
        selector: Optional[str] = None,
        delta_x: float = 0.0,
        delta_y: float = 0.0,
        to_top: bool = False,
        to_bottom: bool = False,
        humanize: bool = True,
    ) -> Dict[str, Any]: ...
    def wait_for(
        self,
        *,
        selector: Optional[str] = None,
        function: Optional[str] = None,
        network_idle_ms: Optional[int] = None,
        network_idle_max_inflight: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def hover(
        self, selector: str, *, humanize: bool = True, timeout_ms: Optional[int] = None
    ) -> Dict[str, Any]: ...
    def press(
        self,
        key: str,
        *,
        selector: Optional[str] = None,
        modifiers: Optional[Sequence[str]] = None,
        repeat: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def select_option(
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
    ) -> Dict[str, Any]: ...
    def set_input_files(
        self,
        selector: str,
        files: InputFilesArg,
        *,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def frames(self) -> List[FrameInfo]: ...
    def frame(
        self,
        *,
        selector: Optional[str] = None,
        selector_chain: Optional[Sequence[str]] = None,
        name: Optional[str] = None,
        url_substring: Optional[str] = None,
        frame_id: Optional[str] = None,
        index: Optional[int] = None,
    ) -> Frame: ...
    def new_tab(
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
    ) -> Tab: ...
    def tabs(self) -> List[TabInfo]: ...
    def tab(self, tab_id: str) -> Tab: ...
    def active_tab(self) -> Tab: ...
    def activate_tab(self, tab_id: str) -> TabInfo: ...
    def close_tab(self, tab_id: str) -> None: ...
    def set_network_rules(self, rules: Dict[str, Any]) -> None: ...
    def network_rules(self) -> Dict[str, Any]: ...
    def captured_responses(
        self,
        *,
        rule_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        tab_id: Optional[str] = None,
        drain: bool = False,
        limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]: ...
    def wait_for_response(
        self,
        *,
        rule_id: Optional[str] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        methods: Optional[Sequence[str]] = None,
        status: Optional[int] = None,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def captured_ws_frames(
        self,
        *,
        rule_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        tab_id: Optional[str] = None,
        ws_id: Optional[int] = None,
        direction: Optional[str] = None,
        drain: bool = False,
        limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]: ...
    def wait_for_ws_frame(
        self,
        *,
        rule_id: Optional[str] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def request(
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
    ) -> Dict[str, Any]: ...
    def bandwidth_stats(self) -> Dict[str, Any]: ...
    def subresource_cache_stats(self) -> Optional[Dict[str, Any]]: ...
    def clear_subresource_cache(self) -> None: ...
    def downloads(
        self,
        *,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        filename_pattern: Optional[Union[str, Dict[str, str]]] = None,
        drain: bool = False,
        limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]: ...
    def clear_downloads(self) -> int: ...
    def wait_for_download(
        self,
        *,
        tab_id: Optional[str] = None,
        since_seq: Optional[int] = None,
        filename_pattern: Optional[Union[str, Dict[str, str]]] = None,
        url_pattern: Optional[Union[str, Dict[str, str]]] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]: ...
    def export_state(self) -> str: ...
    def import_state(self, state_json: str) -> None: ...
    def save_state(self) -> None: ...
    def info(self) -> Dict[str, Any]: ...
    def close(self, save_state: bool = False) -> None: ...
    def __enter__(self) -> Browser: ...
    def __exit__(
        self,
        exc_type: Optional[Type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
    ) -> bool: ...
    def __repr__(self) -> str: ...
