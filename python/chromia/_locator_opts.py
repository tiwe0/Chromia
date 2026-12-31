"""Option builders, validation helpers, and `extract()` normalization shared by
`chromia.locator`, `chromia.sync_api`, and `chromia.async_api`.
"""

from __future__ import annotations

import copy
from typing import Any, Dict, List, Optional, Sequence

_VALID_WAIT_STATES = ("attached", "detached", "visible", "hidden")
_VALID_MOUSE_BUTTONS = ("left", "middle", "right")


def validate_non_empty_str(value: str, label: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{label} must be a non-empty string")
    return value


def validate_int(value: int, label: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise TypeError(f"{label} must be an int")
    return value


def validate_optional_int(value: Optional[int], label: str) -> Optional[int]:
    if value is None:
        return None
    return validate_int(value, label)


def _validate_str_seq(items: Sequence[str], label: str) -> List[str]:
    if isinstance(items, (str, bytes, bytearray)):
        raise TypeError(f"{label} must be a sequence of str, not {type(items).__name__}")
    out: List[str] = []
    for item in items:
        if not isinstance(item, str):
            raise TypeError(f"{label} entries must be str")
        out.append(item)
    return out


def validate_optional_timeout(timeout_ms: Optional[int]) -> Optional[int]:
    val = validate_optional_int(timeout_ms, "timeout_ms")
    if val is not None and val <= 0:
        raise ValueError("timeout_ms must be greater than 0")
    return val


def make_step(
    selector: str,
    *,
    nth: Optional[int] = None,
    has_text: Optional[str] = None,
    visible_only: bool = False,
) -> Dict[str, Any]:
    sel = validate_non_empty_str(selector, "selector")
    step: Dict[str, Any] = {"selector": sel}
    idx = validate_optional_int(nth, "nth")
    if idx is not None:
        step["nth"] = idx
    if has_text is not None:
        if not isinstance(has_text, str):
            raise TypeError("has_text must be a str or None")
        step["has_text"] = has_text
    if visible_only:
        step["visible_only"] = True
    return step


def build_click_opts(
    *,
    button: str = "left",
    click_count: int = 1,
    humanize: bool = True,
    timeout_ms: Optional[int] = None,
) -> Dict[str, Any]:
    if not isinstance(button, str):
        raise TypeError("button must be a str")
    norm_button = button.strip().lower()
    if norm_button not in _VALID_MOUSE_BUTTONS:
        raise ValueError(
            f"invalid mouse button {button!r}: expected one of {_VALID_MOUSE_BUTTONS}"
        )
    if isinstance(click_count, bool) or not isinstance(click_count, int):
        raise TypeError("click_count must be an int")
    opts: Dict[str, Any] = {
        "button": norm_button,
        "click_count": click_count,
        "humanize": bool(humanize),
    }
    validated = validate_optional_timeout(timeout_ms)
    if validated is not None:
        opts["timeout_ms"] = validated
    return opts


def build_hover_opts(
    *,
    humanize: bool = True,
    timeout_ms: Optional[int] = None,
) -> Dict[str, Any]:
    opts: Dict[str, Any] = {"humanize": bool(humanize)}
    validated = validate_optional_timeout(timeout_ms)
    if validated is not None:
        opts["timeout_ms"] = validated
    return opts


def build_type_opts(
    text: str,
    *,
    clear: bool = False,
    press_enter: bool = False,
    humanize: bool = True,
    wpm: Optional[float] = None,
    timeout_ms: Optional[int] = None,
) -> Dict[str, Any]:
    if not isinstance(text, str):
        raise TypeError("text must be a str")
    opts: Dict[str, Any] = {
        "text": text,
        "clear": bool(clear),
        "press_enter": bool(press_enter),
        "humanize": bool(humanize),
    }
    if wpm is not None:
        if isinstance(wpm, bool) or not isinstance(wpm, (int, float)):
            raise TypeError("wpm must be a float or None")
        opts["wpm"] = float(wpm)
    validated = validate_optional_timeout(timeout_ms)
    if validated is not None:
        opts["timeout_ms"] = validated
    return opts


def build_press_opts(
    key: str,
    *,
    modifiers: Optional[Sequence[str]] = None,
    repeat: int = 1,
    humanize: bool = True,
    timeout_ms: Optional[int] = None,
) -> Dict[str, Any]:
    if not isinstance(key, str) or (key != " " and not key.strip()):
        raise ValueError("key must be a non-empty string")
    if isinstance(repeat, bool) or not isinstance(repeat, int):
        raise TypeError("repeat must be an int")
    opts: Dict[str, Any] = {
        "key": key,
        "repeat": repeat,
        "humanize": bool(humanize),
    }
    if modifiers is not None:
        opts["modifiers"] = _validate_str_seq(modifiers, "modifiers")
    validated = validate_optional_timeout(timeout_ms)
    if validated is not None:
        opts["timeout_ms"] = validated
    return opts


def build_select_opts(
    *,
    value: Optional[str] = None,
    values: Optional[Sequence[str]] = None,
    label: Optional[str] = None,
    labels: Optional[Sequence[str]] = None,
    index: Optional[int] = None,
    indices: Optional[Sequence[int]] = None,
    timeout_ms: Optional[int] = None,
) -> Dict[str, Any]:
    val_list: List[str] = []
    if value is not None:
        if not isinstance(value, str):
            raise TypeError("value must be a str or None")
        val_list.append(value)
    if values is not None:
        val_list.extend(_validate_str_seq(values, "values"))

    lbl_list: List[str] = []
    if label is not None:
        if not isinstance(label, str):
            raise TypeError("label must be a str or None")
        lbl_list.append(label)
    if labels is not None:
        lbl_list.extend(_validate_str_seq(labels, "labels"))

    idx_list: List[int] = []
    if index is not None:
        if isinstance(index, bool) or not isinstance(index, int) or index < 0:
            raise ValueError("index must be a non-negative integer")
        idx_list.append(index)
    if indices is not None:
        if isinstance(indices, (str, bytes, bytearray)):
            raise TypeError(f"indices must be a sequence of int, not {type(indices).__name__}")
        for i in indices:
            if isinstance(i, bool) or not isinstance(i, int) or i < 0:
                raise ValueError("indices entries must be non-negative integers")
            idx_list.append(i)

    if not val_list and not lbl_list and not idx_list:
        raise ValueError(
            "select_option requires at least one of value/values, label/labels, or index/indices"
        )

    opts: Dict[str, Any] = {
        "values": val_list,
        "labels": lbl_list,
        "indices": idx_list,
    }
    validated = validate_optional_timeout(timeout_ms)
    if validated is not None:
        opts["timeout_ms"] = validated
    return opts


def build_wait_opts(
    *,
    state: str = "attached",
    timeout_ms: Optional[int] = None,
) -> Dict[str, Any]:
    if not isinstance(state, str):
        raise TypeError("state must be a str")
    norm = state.strip().lower()
    if norm not in _VALID_WAIT_STATES:
        raise ValueError(f"invalid wait state {state!r}; expected one of {_VALID_WAIT_STATES}")
    opts: Dict[str, Any] = {"state": norm}
    validated = validate_optional_timeout(timeout_ms)
    if validated is not None:
        opts["timeout_ms"] = validated
    return opts


def normalize_extract_spec(
    spec: Optional[Dict[str, Any]] = None,
    *,
    fields: Optional[Dict[str, Any]] = None,
    base_selector: Optional[str] = None,
    offset: int = 0,
    limit: Optional[int] = None,
    frame: Optional[Dict[str, Any]] = None,
) -> Dict[str, Any]:
    """Normalize either a dict `spec` or keyword shorthand into an `ExtractSpec` dict."""
    has_kwargs = (
        fields is not None
        or base_selector is not None
        or offset != 0
        or limit is not None
        or frame is not None
    )
    if spec is not None:
        if has_kwargs:
            raise ValueError(
                "pass either a spec dict or keyword arguments "
                "(fields/base_selector/offset/limit/frame), not both"
            )
        if not isinstance(spec, dict):
            raise TypeError("extract spec must be a dict")
        return copy.deepcopy(spec)

    if fields is None:
        raise ValueError("extract requires either a spec dict or a 'fields' mapping")
    if not isinstance(fields, dict) or not fields:
        raise ValueError("extract 'fields' must be a non-empty dict")
    if isinstance(offset, bool) or not isinstance(offset, int) or offset < 0:
        raise ValueError("extract 'offset' must be a non-negative integer")
    if limit is not None and (isinstance(limit, bool) or not isinstance(limit, int) or limit < 0):
        raise ValueError("extract 'limit' must be a non-negative integer or None")

    out: Dict[str, Any] = {"fields": copy.deepcopy(fields), "offset": offset}
    if base_selector is not None:
        out["base_selector"] = validate_non_empty_str(base_selector, "base_selector")
    if limit is not None:
        out["limit"] = limit
    if frame is not None:
        if not isinstance(frame, dict):
            raise TypeError("extract 'frame' must be a dict or None")
        out["frame"] = copy.deepcopy(frame)
    return out


def lookup_attribute(info: Dict[str, Any], name: str) -> Optional[str]:
    key = validate_non_empty_str(name, "attribute name").strip()
    attrs = info.get("attributes") or {}
    if key in attrs:
        return attrs[key]
    return attrs.get(key.lower())
