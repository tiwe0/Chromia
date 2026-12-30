"""Pure-Python ergonomic sugar for Chromia (`eval_json`, `capture()`, `capture_ws()`).

Provides JSON evaluation wrappers (zero `globalThis` leakage) and scoped
HTTP (`CaptureSession`/`AsyncCaptureSession`) and WebSocket
(`WsCaptureSession`/`AsyncWsCaptureSession`) capture context managers
compatible with Python 3.8+. Sync facades live in `chromia.sync_api` and
async wrappers live in `chromia.async_api`.
"""

from __future__ import annotations

import base64
import copy
import json
import uuid
from types import TracebackType
from typing import Any, Dict, List, Optional, Sequence, Type, Union

_UNDEFINED_SENTINEL = "__CHROMIA_UNDEFINED__"
_VALID_PATTERN_KEYS = ("substring", "glob", "regex")
_VALID_WS_DIRECTIONS = ("both", "inbound", "outbound")


def wrap_eval_json_js(js: str, *, await_promise: bool = False) -> str:
    """Wrap a JS expression in a scope-isolated IIFE returning JSON or a sentinel.

    Never writes to `globalThis`. A newline precedes the closing parenthesis so
    expressions ending in `//` comments remain syntactically valid.
    """
    if not isinstance(js, str) or not js.strip():
        raise ValueError("js expression must be a non-empty string")
    prefix = "(async () => { const __r = await (\n" if await_promise else "(() => { const __r = (\n"
    return (
        f"{prefix}{js}\n"
        f'); if (__r === undefined) return "{_UNDEFINED_SENTINEL}"; '
        "const __s = JSON.stringify(__r); "
        f'return __s === undefined ? "{_UNDEFINED_SENTINEL}" : __s; }})()'
    )


def decode_eval_json_result(raw: str) -> Any:
    """Decode the string returned by `evaluate(wrap_eval_json_js(...))` into Python."""
    if raw == _UNDEFINED_SENTINEL:
        return None
    return json.loads(raw)


def normalize_url_pattern(url_pattern: Union[str, Dict[str, str]]) -> Dict[str, str]:
    """Normalize a string or tagged dict into Chromia's `UrlPattern` dict shape.

    Plain strings containing `*` become `{"glob": s}`; other strings become
    `{"substring": s}`. Tagged dicts must contain exactly one key in
    `{"substring", "glob", "regex"}` mapped to a non-empty string.
    """
    if isinstance(url_pattern, str):
        if not url_pattern:
            raise ValueError("url_pattern cannot be empty")
        return {"glob": url_pattern} if "*" in url_pattern else {"substring": url_pattern}
    if isinstance(url_pattern, dict):
        if len(url_pattern) != 1:
            raise ValueError(
                "tagged url_pattern dict must contain exactly one key in "
                "{'substring', 'glob', 'regex'}"
            )
        key, val = next(iter(url_pattern.items()))
        if key not in _VALID_PATTERN_KEYS:
            raise ValueError(
                f"invalid url_pattern key {key!r}; expected one of {_VALID_PATTERN_KEYS}"
            )
        if not isinstance(val, str) or not val:
            raise ValueError(f"url_pattern[{key!r}] must be a non-empty string")
        return {key: val}
    raise TypeError("url_pattern must be a str or tagged pattern dict")


def _normalize_ws_direction(direction: Optional[str]) -> str:
    if direction is None:
        return "both"
    if not isinstance(direction, str):
        raise TypeError("direction must be a str or None")
    norm = direction.strip().lower()
    if norm not in _VALID_WS_DIRECTIONS:
        raise ValueError(f"invalid direction {direction!r}; expected one of {_VALID_WS_DIRECTIONS}")
    return norm


def _validate_positive_int(name: str, value: Optional[int]) -> Optional[int]:
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        raise ValueError(f"{name} must be a positive integer")
    return value


def _build_capture_rule(
    rule_id: str,
    pattern: Dict[str, str],
    *,
    methods: Optional[Sequence[str]],
    content_types: Optional[Sequence[str]],
    max_body_bytes: Optional[int],
    capture_request_headers: bool,
    capture_request_body: bool,
) -> Dict[str, Any]:
    rule: Dict[str, Any] = {
        "id": rule_id,
        "url_pattern": dict(pattern),
        "methods": [str(m) for m in methods] if methods else [],
        "content_types": [str(ct) for ct in content_types] if content_types else [],
        "capture_request_headers": bool(capture_request_headers),
        "capture_request_body": bool(capture_request_body),
    }
    validated_max = _validate_positive_int("max_body_bytes", max_body_bytes)
    if validated_max is not None:
        rule["max_body_bytes"] = validated_max
    return rule


def _build_ws_capture_rule(
    rule_id: str,
    pattern: Dict[str, str],
    *,
    direction: Optional[str],
    payload_pattern: Optional[Union[str, Dict[str, str]]],
    include_binary: bool,
    max_payload_bytes: Optional[int],
) -> Dict[str, Any]:
    rule: Dict[str, Any] = {
        "id": rule_id,
        "url_pattern": dict(pattern),
        "direction": _normalize_ws_direction(direction),
        "include_binary": bool(include_binary),
    }
    if payload_pattern is not None:
        rule["payload_pattern"] = normalize_url_pattern(payload_pattern)
    validated_max = _validate_positive_int("max_payload_bytes", max_payload_bytes)
    if validated_max is not None:
        rule["max_payload_bytes"] = validated_max
    return rule


def _append_rule_in_key(current: Dict[str, Any], key: str, rule: Dict[str, Any]) -> Dict[str, Any]:
    updated = copy.deepcopy(current) if isinstance(current, dict) else {}
    rules = list(updated.get(key) or [])
    rules.append(rule)
    updated[key] = rules
    if not isinstance(updated.get("policy"), dict):
        updated["policy"] = {}
    return updated


def _remove_rule_in_key(current: Dict[str, Any], key: str, rule_id: str) -> Dict[str, Any]:
    updated = copy.deepcopy(current) if isinstance(current, dict) else {}
    updated[key] = [r for r in (updated.get(key) or []) if r.get("id") != rule_id]
    if not isinstance(updated.get("policy"), dict):
        updated["policy"] = {}
    return updated


def _parse_json_items(
    items: Sequence[Dict[str, Any]], text_key: str, b64_key: str, *, strict: bool = False
) -> List[Any]:
    parsed: List[Any] = []
    for item in items:
        text = item.get(text_key)
        if text is None and item.get(b64_key) is not None:
            try:
                text = base64.b64decode(item[b64_key]).decode("utf-8")
            except (ValueError, UnicodeDecodeError):
                if strict:
                    raise
                continue
        if not text:
            if strict:
                raise ValueError("captured entry has an empty payload")
            continue
        try:
            parsed.append(json.loads(text))
        except ValueError:
            if strict:
                raise
    return parsed


class _BaseCaptureSession:
    """Shared state and HTTP capture rule builder."""

    _rules_key = "capture_rules"

    def __init__(
        self,
        browser: Any,
        url_pattern: Union[str, Dict[str, str]],
        *,
        methods: Optional[Sequence[str]] = None,
        content_types: Optional[Sequence[str]] = None,
        max_body_bytes: Optional[int] = None,
        capture_request_headers: bool = False,
        capture_request_body: bool = False,
    ) -> None:
        self._browser = browser
        self._pattern = normalize_url_pattern(url_pattern)
        self._rule_id = f"__chromia_cap_{uuid.uuid4().hex[:12]}"
        self._rule = _build_capture_rule(
            self._rule_id, self._pattern, methods=methods, content_types=content_types,
            max_body_bytes=max_body_bytes, capture_request_headers=capture_request_headers,
            capture_request_body=capture_request_body,
        )
        self._active = False

    @property
    def rule_id(self) -> str:
        return self._rule_id

    @property
    def url_pattern(self) -> Dict[str, str]:
        return dict(self._pattern)


class _BaseWsCaptureSession:
    """Shared state and WebSocket capture rule builder."""

    _rules_key = "ws_capture_rules"

    def __init__(
        self,
        browser: Any,
        url_pattern: Union[str, Dict[str, str]],
        *,
        direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        include_binary: bool = False,
        max_payload_bytes: Optional[int] = None,
    ) -> None:
        self._browser = browser
        self._pattern = normalize_url_pattern(url_pattern)
        self._rule_id = f"__chromia_wscap_{uuid.uuid4().hex[:12]}"
        self._rule = _build_ws_capture_rule(
            self._rule_id, self._pattern, direction=direction, payload_pattern=payload_pattern,
            include_binary=include_binary, max_payload_bytes=max_payload_bytes,
        )
        self._active = False

    @property
    def rule_id(self) -> str:
        return self._rule_id

    @property
    def url_pattern(self) -> Dict[str, str]:
        return dict(self._pattern)


class CaptureSession(_BaseCaptureSession):
    """Scoped synchronous HTTP capture rule installed for a `with` block."""

    def __enter__(self) -> CaptureSession:
        current = self._browser.network_rules()
        self._browser.set_network_rules(_append_rule_in_key(current, self._rules_key, self._rule))
        self._active = True
        return self

    def __exit__(
        self,
        exc_type: Optional[Type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
    ) -> bool:
        if not self._active:
            return False
        self._active = False
        try:
            current = self._browser.network_rules()
            self._browser.set_network_rules(
                _remove_rule_in_key(current, self._rules_key, self._rule_id)
            )
        except Exception:
            if exc_type is None:
                raise
        return False

    def responses(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return self._browser.captured_responses(
            rule_id=self._rule_id, since_seq=since_seq, tab_id=tab_id, drain=drain, limit=limit
        )

    def json_responses(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, limit: Optional[int] = None, strict: bool = False,
    ) -> List[Any]:
        exchanges = self.responses(drain=drain, since_seq=since_seq, tab_id=tab_id, limit=limit)
        return _parse_json_items(exchanges, "body_text", "body_base64", strict=strict)

    def wait(
        self, *, status: Optional[int] = None, tab_id: Optional[str] = None,
        since_seq: Optional[int] = None, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self._browser.wait_for_response(
            rule_id=self._rule_id, status=status, tab_id=tab_id,
            since_seq=since_seq, timeout_ms=timeout_ms,
        )


class AsyncCaptureSession(_BaseCaptureSession):
    """Scoped asynchronous HTTP capture rule installed for an `async with` block."""

    async def __aenter__(self) -> AsyncCaptureSession:
        current = await self._browser.network_rules()
        await self._browser.set_network_rules(
            _append_rule_in_key(current, self._rules_key, self._rule)
        )
        self._active = True
        return self

    async def __aexit__(
        self,
        exc_type: Optional[Type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
    ) -> bool:
        if not self._active:
            return False
        self._active = False
        try:
            current = await self._browser.network_rules()
            await self._browser.set_network_rules(
                _remove_rule_in_key(current, self._rules_key, self._rule_id)
            )
        except Exception:
            if exc_type is None:
                raise
        return False

    async def responses(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return await self._browser.captured_responses(
            rule_id=self._rule_id, since_seq=since_seq, tab_id=tab_id, drain=drain, limit=limit
        )

    async def json_responses(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, limit: Optional[int] = None, strict: bool = False,
    ) -> List[Any]:
        exchanges = await self.responses(
            drain=drain, since_seq=since_seq, tab_id=tab_id, limit=limit
        )
        return _parse_json_items(exchanges, "body_text", "body_base64", strict=strict)

    async def wait(
        self, *, status: Optional[int] = None, tab_id: Optional[str] = None,
        since_seq: Optional[int] = None, timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return await self._browser.wait_for_response(
            rule_id=self._rule_id, status=status, tab_id=tab_id,
            since_seq=since_seq, timeout_ms=timeout_ms,
        )


class WsCaptureSession(_BaseWsCaptureSession):
    """Scoped synchronous WebSocket capture rule installed for a `with` block."""

    def __enter__(self) -> WsCaptureSession:
        current = self._browser.network_rules()
        self._browser.set_network_rules(_append_rule_in_key(current, self._rules_key, self._rule))
        self._active = True
        return self

    def __exit__(
        self,
        exc_type: Optional[Type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
    ) -> bool:
        if not self._active:
            return False
        self._active = False
        try:
            current = self._browser.network_rules()
            self._browser.set_network_rules(
                _remove_rule_in_key(current, self._rules_key, self._rule_id)
            )
        except Exception:
            if exc_type is None:
                raise
        return False

    def frames(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        direction: Optional[str] = None, tab_id: Optional[str] = None,
        ws_id: Optional[int] = None, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return self._browser.captured_ws_frames(
            rule_id=self._rule_id, since_seq=since_seq, tab_id=tab_id,
            ws_id=ws_id, direction=direction, drain=drain, limit=limit,
        )

    def json_frames(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        direction: Optional[str] = None, tab_id: Optional[str] = None,
        ws_id: Optional[int] = None, limit: Optional[int] = None, strict: bool = False,
    ) -> List[Any]:
        items = self.frames(
            drain=drain, since_seq=since_seq, direction=direction,
            tab_id=tab_id, ws_id=ws_id, limit=limit,
        )
        return _parse_json_items(items, "payload_text", "payload_base64", strict=strict)

    def wait(
        self, *, direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        tab_id: Optional[str] = None, since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        pat = normalize_url_pattern(payload_pattern) if payload_pattern is not None else None
        return self._browser.wait_for_ws_frame(
            rule_id=self._rule_id, direction=direction, payload_pattern=pat,
            tab_id=tab_id, since_seq=since_seq, timeout_ms=timeout_ms,
        )


class AsyncWsCaptureSession(_BaseWsCaptureSession):
    """Scoped asynchronous WebSocket capture rule installed for an `async with` block."""

    async def __aenter__(self) -> AsyncWsCaptureSession:
        current = await self._browser.network_rules()
        await self._browser.set_network_rules(
            _append_rule_in_key(current, self._rules_key, self._rule)
        )
        self._active = True
        return self

    async def __aexit__(
        self,
        exc_type: Optional[Type[BaseException]],
        exc: Optional[BaseException],
        tb: Optional[TracebackType],
    ) -> bool:
        if not self._active:
            return False
        self._active = False
        try:
            current = await self._browser.network_rules()
            await self._browser.set_network_rules(
                _remove_rule_in_key(current, self._rules_key, self._rule_id)
            )
        except Exception:
            if exc_type is None:
                raise
        return False

    async def frames(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        direction: Optional[str] = None, tab_id: Optional[str] = None,
        ws_id: Optional[int] = None, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return await self._browser.captured_ws_frames(
            rule_id=self._rule_id, since_seq=since_seq, tab_id=tab_id,
            ws_id=ws_id, direction=direction, drain=drain, limit=limit,
        )

    async def json_frames(
        self, *, drain: bool = False, since_seq: Optional[int] = None,
        direction: Optional[str] = None, tab_id: Optional[str] = None,
        ws_id: Optional[int] = None, limit: Optional[int] = None, strict: bool = False,
    ) -> List[Any]:
        items = await self.frames(
            drain=drain, since_seq=since_seq, direction=direction,
            tab_id=tab_id, ws_id=ws_id, limit=limit,
        )
        return _parse_json_items(items, "payload_text", "payload_base64", strict=strict)

    async def wait(
        self, *, direction: Optional[str] = None,
        payload_pattern: Optional[Union[str, Dict[str, str]]] = None,
        tab_id: Optional[str] = None, since_seq: Optional[int] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        pat = normalize_url_pattern(payload_pattern) if payload_pattern is not None else None
        return await self._browser.wait_for_ws_frame(
            rule_id=self._rule_id, direction=direction, payload_pattern=pat,
            tab_id=tab_id, since_seq=since_seq, timeout_ms=timeout_ms,
        )
