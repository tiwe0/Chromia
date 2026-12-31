"""Playwright-inspired fluent `Locator` / `AsyncLocator` and ABA-proof
`ElementHandle` / `AsyncElementHandle`.

Every operation delegates natively to Chromia's pure-Rust/V8 engine (zero JS
`eval`, zero `globalThis` leakage, full GIL release in `chromia._native`).
"""

from __future__ import annotations

import asyncio
import copy
import functools
from typing import Any, Callable, Dict, List, Optional, Sequence, TypeVar

from ._locator_opts import (
    build_click_opts,
    build_hover_opts,
    build_press_opts,
    build_select_opts,
    build_type_opts,
    build_wait_opts,
    lookup_attribute,
    make_step,
    normalize_extract_spec,
    validate_int,
    validate_non_empty_str,
)

__all__ = [
    "AsyncElementHandle",
    "AsyncLocator",
    "ElementHandle",
    "Locator",
    "normalize_extract_spec",
]

_T = TypeVar("_T")


async def _run(fn: Callable[..., _T], *args: Any, **kwargs: Any) -> _T:
    loop = asyncio.get_running_loop()
    return await loop.run_in_executor(None, functools.partial(fn, *args, **kwargs))


class _BaseLocator:
    """Shared immutable query builder for `Locator` and `AsyncLocator`."""

    _steps: List[Dict[str, Any]]
    _strict: bool

    def _init_query(
        self,
        steps: List[Dict[str, Any]],
        *,
        strict: bool = False,
    ) -> None:
        self._steps = copy.deepcopy(steps)
        self._strict = bool(strict)

    def _clone(self, steps: List[Dict[str, Any]], strict: bool) -> Any:
        raise NotImplementedError

    def locator(
        self,
        selector: str,
        *,
        nth: Optional[int] = None,
        has_text: Optional[str] = None,
        visible_only: bool = False,
    ) -> Any:
        """Chain a scoped sub-locator relative to each element matched so far."""
        next_steps = copy.deepcopy(self._steps)
        next_steps.append(
            make_step(selector, nth=nth, has_text=has_text, visible_only=visible_only)
        )
        return self._clone(next_steps, self._strict)

    def nth(self, index: int) -> Any:
        """Select the `index`-th match of the current step (negative counts from end)."""
        idx = validate_int(index, "index")
        next_steps = copy.deepcopy(self._steps)
        next_steps[-1]["nth"] = idx
        return self._clone(next_steps, self._strict)

    @property
    def first(self) -> Any:
        """Select the first match (`nth(0)`) of the current step."""
        return self.nth(0)

    @property
    def last(self) -> Any:
        """Select the last match (`nth(-1)`) of the current step."""
        return self.nth(-1)

    def filter(
        self,
        *,
        has_text: Optional[str] = None,
        visible_only: Optional[bool] = None,
    ) -> Any:
        """Attach text or visibility filters to the current locator step."""
        next_steps = copy.deepcopy(self._steps)
        if has_text is not None:
            if not isinstance(has_text, str):
                raise TypeError("has_text must be a str or None")
            next_steps[-1]["has_text"] = has_text
        if visible_only is not None:
            next_steps[-1]["visible_only"] = bool(visible_only)
        return self._clone(next_steps, self._strict)

    def strict(self, enabled: bool = True) -> Any:
        """Return a locator with Playwright-style strict mode enabled or disabled."""
        return self._clone(copy.deepcopy(self._steps), bool(enabled))

    def to_dict(self) -> Dict[str, Any]:
        """Return a deep copy of the serialized `LocatorQuery` payload."""
        return {"steps": copy.deepcopy(self._steps), "strict": self._strict}


class ElementHandle:
    """ABA-proof and navigation-proof synchronous handle to a live DOM element."""

    def __init__(self, native_target: Any, raw: Dict[str, Any]) -> None:
        self._native = native_target
        self._raw = copy.deepcopy(raw)

    @property
    def id(self) -> int:
        return int(self._raw["id"])

    @property
    def node_id(self) -> int:
        return int(self._raw["node_id"])

    @property
    def doc_epoch(self) -> int:
        return int(self._raw["doc_epoch"])

    @property
    def frame(self) -> Optional[Dict[str, Any]]:
        frame = self._raw.get("frame")
        return copy.deepcopy(frame) if frame is not None else None

    def to_dict(self) -> Dict[str, Any]:
        return copy.deepcopy(self._raw)

    def is_valid(self) -> bool:
        return bool(self._native.handle_is_valid(self._raw))

    def inspect(self) -> Dict[str, Any]:
        return self._native.handle_inspect(self._raw)

    def text(self) -> str:
        return str(self.inspect()["text"])

    def get_attribute(self, name: str) -> Optional[str]:
        attr = validate_non_empty_str(name, "attribute name").strip()
        return lookup_attribute(self.inspect(), attr)

    def bounding_box(self) -> Optional[Dict[str, float]]:
        return self.inspect().get("bounding_box")

    def is_visible(self) -> bool:
        return bool(self.inspect()["visible"])

    def scroll_into_view(self) -> Dict[str, Any]:
        return self._native.handle_scroll_into_view(self._raw)

    def click(
        self,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_click_opts(
            button=button, click_count=click_count, humanize=humanize, timeout_ms=timeout_ms
        )
        return self._native.handle_click(self._raw, opts)

    def hover(
        self,
        *,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_hover_opts(humanize=humanize, timeout_ms=timeout_ms)
        return self._native.handle_hover(self._raw, opts)

    def __repr__(self) -> str:
        return f"ElementHandle(id={self.id}, node_id={self.node_id}, doc_epoch={self.doc_epoch})"


class Locator(_BaseLocator):
    """Stateless, chainable synchronous Playwright-style element locator."""

    def __init__(
        self,
        native_target: Any,
        steps: List[Dict[str, Any]],
        *,
        strict: bool = False,
    ) -> None:
        self._native = native_target
        self._init_query(steps, strict=strict)

    @classmethod
    def from_selector(
        cls,
        native_target: Any,
        selector: str,
        *,
        nth: Optional[int] = None,
        has_text: Optional[str] = None,
        visible_only: bool = False,
        strict: bool = False,
    ) -> Locator:
        step = make_step(selector, nth=nth, has_text=has_text, visible_only=visible_only)
        return cls(native_target, [step], strict=strict)

    def _clone(self, steps: List[Dict[str, Any]], strict: bool) -> Locator:
        return Locator(self._native, steps, strict=strict)

    def count(self) -> int:
        return int(self._native.locator_count(self.to_dict()))

    def inspect(self) -> Dict[str, Any]:
        return self._native.locator_inspect(self.to_dict())

    def text(self) -> str:
        return str(self._native.locator_text(self.to_dict()))

    def get_attribute(self, name: str) -> Optional[str]:
        attr = validate_non_empty_str(name, "attribute name").strip()
        return self._native.locator_get_attribute(self.to_dict(), attr)

    def bounding_box(self) -> Optional[Dict[str, float]]:
        return self._native.locator_bounding_box(self.to_dict())

    def is_visible(self) -> bool:
        return bool(self._native.locator_is_visible(self.to_dict()))

    def scroll_into_view(self) -> Dict[str, Any]:
        return self._native.locator_scroll_into_view(self.to_dict())

    def element_handle(self) -> ElementHandle:
        raw = self._native.locator_resolve_handle(self.to_dict())
        return ElementHandle(self._native, raw)

    def click(
        self,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_click_opts(
            button=button, click_count=click_count, humanize=humanize, timeout_ms=timeout_ms
        )
        return self._native.locator_click(self.to_dict(), opts)

    def hover(
        self,
        *,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_hover_opts(humanize=humanize, timeout_ms=timeout_ms)
        return self._native.locator_hover(self.to_dict(), opts)

    def type_text(
        self,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_type_opts(
            text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )
        return self._native.locator_type(self.to_dict(), opts)

    def type(
        self,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self.type_text(
            text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )

    def press(
        self,
        key: str,
        *,
        modifiers: Optional[Sequence[str]] = None,
        repeat: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_press_opts(
            key, modifiers=modifiers, repeat=repeat, humanize=humanize, timeout_ms=timeout_ms
        )
        return self._native.locator_press(self.to_dict(), opts)

    def select_option(
        self,
        *,
        value: Optional[str] = None,
        values: Optional[Sequence[str]] = None,
        label: Optional[str] = None,
        labels: Optional[Sequence[str]] = None,
        index: Optional[int] = None,
        indices: Optional[Sequence[int]] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_select_opts(
            value=value, values=values, label=label, labels=labels,
            index=index, indices=indices, timeout_ms=timeout_ms,
        )
        return self._native.locator_select_option(self.to_dict(), opts)

    def wait_for(
        self,
        *,
        state: str = "attached",
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_wait_opts(state=state, timeout_ms=timeout_ms)
        return self._native.locator_wait_for(self.to_dict(), opts)

    def __repr__(self) -> str:
        return f"Locator(steps={self._steps!r}, strict={self._strict})"


class AsyncElementHandle:
    """ABA-proof and navigation-proof asynchronous handle to a live DOM element."""

    def __init__(self, async_owner: Any, raw: Dict[str, Any]) -> None:
        self._owner = async_owner
        self._raw = copy.deepcopy(raw)

    @property
    def id(self) -> int:
        return int(self._raw["id"])

    @property
    def node_id(self) -> int:
        return int(self._raw["node_id"])

    @property
    def doc_epoch(self) -> int:
        return int(self._raw["doc_epoch"])

    @property
    def frame(self) -> Optional[Dict[str, Any]]:
        frame = self._raw.get("frame")
        return copy.deepcopy(frame) if frame is not None else None

    def to_dict(self) -> Dict[str, Any]:
        return copy.deepcopy(self._raw)

    async def is_valid(self) -> bool:
        target = await self._owner._dom_target()
        return bool(await _run(target.handle_is_valid, self._raw))

    async def inspect(self) -> Dict[str, Any]:
        target = await self._owner._dom_target()
        return await _run(target.handle_inspect, self._raw)

    async def text(self) -> str:
        return str((await self.inspect())["text"])

    async def get_attribute(self, name: str) -> Optional[str]:
        attr = validate_non_empty_str(name, "attribute name").strip()
        return lookup_attribute(await self.inspect(), attr)

    async def bounding_box(self) -> Optional[Dict[str, float]]:
        return (await self.inspect()).get("bounding_box")

    async def is_visible(self) -> bool:
        return bool((await self.inspect())["visible"])

    async def scroll_into_view(self) -> Dict[str, Any]:
        target = await self._owner._dom_target()
        return await _run(target.handle_scroll_into_view, self._raw)

    async def click(
        self,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_click_opts(
            button=button, click_count=click_count, humanize=humanize, timeout_ms=timeout_ms
        )
        target = await self._owner._dom_target()
        return await _run(target.handle_click, self._raw, opts)

    async def hover(
        self,
        *,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_hover_opts(humanize=humanize, timeout_ms=timeout_ms)
        target = await self._owner._dom_target()
        return await _run(target.handle_hover, self._raw, opts)

    def __repr__(self) -> str:
        return (
            f"AsyncElementHandle(id={self.id}, node_id={self.node_id}, doc_epoch={self.doc_epoch})"
        )


class AsyncLocator(_BaseLocator):
    """Stateless, chainable asynchronous Playwright-style element locator."""

    def __init__(
        self,
        async_owner: Any,
        steps: List[Dict[str, Any]],
        *,
        strict: bool = False,
    ) -> None:
        self._owner = async_owner
        self._init_query(steps, strict=strict)

    @classmethod
    def from_selector(
        cls,
        async_owner: Any,
        selector: str,
        *,
        nth: Optional[int] = None,
        has_text: Optional[str] = None,
        visible_only: bool = False,
        strict: bool = False,
    ) -> AsyncLocator:
        step = make_step(selector, nth=nth, has_text=has_text, visible_only=visible_only)
        return cls(async_owner, [step], strict=strict)

    def _clone(self, steps: List[Dict[str, Any]], strict: bool) -> AsyncLocator:
        return AsyncLocator(self._owner, steps, strict=strict)

    async def count(self) -> int:
        target = await self._owner._dom_target()
        return int(await _run(target.locator_count, self.to_dict()))

    async def inspect(self) -> Dict[str, Any]:
        target = await self._owner._dom_target()
        return await _run(target.locator_inspect, self.to_dict())

    async def text(self) -> str:
        target = await self._owner._dom_target()
        return str(await _run(target.locator_text, self.to_dict()))

    async def get_attribute(self, name: str) -> Optional[str]:
        attr = validate_non_empty_str(name, "attribute name").strip()
        target = await self._owner._dom_target()
        return await _run(target.locator_get_attribute, self.to_dict(), attr)

    async def bounding_box(self) -> Optional[Dict[str, float]]:
        target = await self._owner._dom_target()
        return await _run(target.locator_bounding_box, self.to_dict())

    async def is_visible(self) -> bool:
        target = await self._owner._dom_target()
        return bool(await _run(target.locator_is_visible, self.to_dict()))

    async def scroll_into_view(self) -> Dict[str, Any]:
        target = await self._owner._dom_target()
        return await _run(target.locator_scroll_into_view, self.to_dict())

    async def element_handle(self) -> AsyncElementHandle:
        target = await self._owner._dom_target()
        raw = await _run(target.locator_resolve_handle, self.to_dict())
        return AsyncElementHandle(self._owner, raw)

    async def click(
        self,
        *,
        button: str = "left",
        click_count: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_click_opts(
            button=button, click_count=click_count, humanize=humanize, timeout_ms=timeout_ms
        )
        target = await self._owner._dom_target()
        return await _run(target.locator_click, self.to_dict(), opts)

    async def hover(
        self,
        *,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_hover_opts(humanize=humanize, timeout_ms=timeout_ms)
        target = await self._owner._dom_target()
        return await _run(target.locator_hover, self.to_dict(), opts)

    async def type_text(
        self,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_type_opts(
            text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )
        target = await self._owner._dom_target()
        return await _run(target.locator_type, self.to_dict(), opts)

    async def type(
        self,
        text: str,
        *,
        clear: bool = False,
        press_enter: bool = False,
        humanize: bool = True,
        wpm: Optional[float] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return await self.type_text(
            text, clear=clear, press_enter=press_enter,
            humanize=humanize, wpm=wpm, timeout_ms=timeout_ms,
        )

    async def press(
        self,
        key: str,
        *,
        modifiers: Optional[Sequence[str]] = None,
        repeat: int = 1,
        humanize: bool = True,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_press_opts(
            key, modifiers=modifiers, repeat=repeat, humanize=humanize, timeout_ms=timeout_ms
        )
        target = await self._owner._dom_target()
        return await _run(target.locator_press, self.to_dict(), opts)

    async def select_option(
        self,
        *,
        value: Optional[str] = None,
        values: Optional[Sequence[str]] = None,
        label: Optional[str] = None,
        labels: Optional[Sequence[str]] = None,
        index: Optional[int] = None,
        indices: Optional[Sequence[int]] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_select_opts(
            value=value, values=values, label=label, labels=labels,
            index=index, indices=indices, timeout_ms=timeout_ms,
        )
        target = await self._owner._dom_target()
        return await _run(target.locator_select_option, self.to_dict(), opts)

    async def wait_for(
        self,
        *,
        state: str = "attached",
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        opts = build_wait_opts(state=state, timeout_ms=timeout_ms)
        target = await self._owner._dom_target()
        return await _run(target.locator_wait_for, self.to_dict(), opts)

    def __repr__(self) -> str:
        return f"AsyncLocator(steps={self._steps!r}, strict={self._strict})"
