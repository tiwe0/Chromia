"""Pure-Python offline unit tests for `chromia.sugar` (`eval_json`, `capture`,
`capture_ws`) and Wave I–IV `Browser`/`Tab`/`Page`/`Frame` facades.

Runs cleanly with `python3 -m unittest python/tests/test_sugar.py` without a
compiled Rust `_native` wheel, and coexists safely with `pytest python/tests/`
when `_native` is installed (zero global `sys.modules` leakage).
"""

from __future__ import annotations

import asyncio
import base64
import copy
import importlib
import json
import os
import sys
import types
import typing
import unittest
from typing import Any, Dict, List, Optional, Tuple

_PYTHON_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))


class _MockChromiaError(RuntimeError):
    pass


class _MockFrame:
    def __init__(self, target: Dict[str, Any], page: _MockPage) -> None:
        self.target, self._page = target, page
        self.actions: List[Tuple[str, Any]] = []

    def evaluate(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> str:
        return self._page.evaluate(js, await_promise=await_promise, timeout_ms=timeout_ms)

    def __getattr__(self, name: str) -> Any:
        if name.startswith(("locator_", "handle_")) or name in ("evaluate_json", "extract"):
            return getattr(self._page, name)
        raise AttributeError(name)

    def query_text(self, selector: str) -> Optional[str]:
        return f"frame:{selector}"

    def click(self, selector: str, **kw: Any) -> Dict[str, Any]:
        self.actions.append(("click", selector))
        return {"clicked": True, "selector": selector, **kw}

    def type_text(self, selector: str, text: str, **kw: Any) -> Dict[str, Any]:
        return {"typed_chars": len(text), "selector": selector}

    def type(self, selector: str, text: str, **kw: Any) -> Dict[str, Any]:
        return self.type_text(selector, text, **kw)

    def scroll(self, **kw: Any) -> Dict[str, Any]:
        return {"scroll_x": 0.0, "scroll_y": kw.get("delta_y", 0.0)}

    def wait_for(self, **kw: Any) -> Dict[str, Any]:
        return {"matched": True, "elapsed_ms": 1, "reason": "selector"}

    def hover(self, selector: str, **kw: Any) -> Dict[str, Any]:
        return {"hovered": True, "selector": selector}

    def press(self, key: str, **kw: Any) -> Dict[str, Any]:
        return {"key": key, "code": "Space" if key == " " else key}

    def select_option(self, selector: str, **kw: Any) -> Dict[str, Any]:
        return {"selector": selector, "selected_values": [kw.get("value", "a")]}

    def set_input_files(self, selector: str, files: Any, **kw: Any) -> Dict[str, Any]:
        count = len(files) if isinstance(files, (list, tuple)) else 1
        return {"selector": selector, "file_count": count, "file_names": [], "total_bytes": 0}


class _MockPage(_MockFrame):
    def __init__(self, tab_id: str = "tab-1", eval_map: Optional[Dict[str, Any]] = None) -> None:
        self.url, self.title, self.html, self.text = "https://example.test/", "Example", "<html/>", "ok"
        self.verdict, self.is_challenge, self.tab_id = "pass", False, tab_id
        self.eval_calls: List[Tuple[str, bool, Optional[int]]] = []
        self.eval_json_calls: List[Tuple[str, bool, Optional[int]]] = []
        self.extract_calls: List[Dict[str, Any]] = []
        self.locator_calls: List[Tuple[str, Any, Any]] = []
        self._eval_map: Dict[str, Any] = dict(eval_map or {})
        self.actions: List[Tuple[str, Any]] = []

    def evaluate(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> str:
        self.eval_calls.append((js, await_promise, timeout_ms))
        for needle, result in self._eval_map.items():
            if needle in js:
                return str(result)
        raise AssertionError(f"unexpected evaluate payload: {js!r}")

    def evaluate_json(
        self, js: str, *, await_promise: bool = False, timeout_ms: Optional[int] = None
    ) -> Any:
        self.eval_json_calls.append((js, await_promise, timeout_ms))
        if js in self._eval_map:
            return self._eval_map[js]
        raise AssertionError(f"unexpected evaluate_json payload: {js!r}")

    def extract(self, spec: Dict[str, Any]) -> Dict[str, Any]:
        self.extract_calls.append(copy.deepcopy(spec))
        return {"items": [{"ok": True}], "matched_count": 1, "returned_count": 1, "truncated": False}

    def locator_count(self, query: Any) -> int:
        self.locator_calls.append(("count", query, None))
        return 2

    def locator_inspect(self, query: Any) -> Dict[str, Any]:
        self.locator_calls.append(("inspect", query, None))
        return {
            "tag_name": "BUTTON", "text": "Go", "raw_text": "Go", "html": "Go",
            "outer_html": "<button data-id='42'>Go</button>", "value": None,
            "attributes": {"data-id": "42"}, "visible": True, "attached": True,
            "enabled": True, "checked": None,
            "bounding_box": {"x": 10.0, "y": 20.0, "width": 80.0, "height": 30.0},
        }

    def locator_text(self, query: Any) -> str:
        self.locator_calls.append(("text", query, None))
        return "Go"

    def locator_get_attribute(self, query: Any, name: str) -> Optional[str]:
        self.locator_calls.append(("attr", query, name))
        return "42" if name == "data-id" else None

    def locator_bounding_box(self, query: Any) -> Optional[Dict[str, float]]:
        self.locator_calls.append(("bbox", query, None))
        return {"x": 10.0, "y": 20.0, "width": 80.0, "height": 30.0}

    def locator_is_visible(self, query: Any) -> bool:
        self.locator_calls.append(("visible", query, None))
        return True

    def locator_scroll_into_view(self, query: Any) -> Dict[str, Any]:
        self.locator_calls.append(("scroll", query, None))
        return {"scrolled": True, "bounding_box": {"x": 10.0, "y": 20.0, "width": 80.0, "height": 30.0}}

    def locator_click(self, query: Any, opts: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        self.locator_calls.append(("click", query, opts))
        return {"clicked": True, "selector": "mock", "x": 50.0, "y": 35.0, "tag_name": "BUTTON"}

    def locator_hover(self, query: Any, opts: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        self.locator_calls.append(("hover", query, opts))
        return {"hovered": True, "selector": "mock", "x": 50.0, "y": 35.0, "tag_name": "BUTTON"}

    def locator_type(self, query: Any, opts: Dict[str, Any]) -> Dict[str, Any]:
        self.locator_calls.append(("type", query, opts))
        return {"typed_chars": len(opts["text"]), "value_length": len(opts["text"]), "submitted": False}

    def locator_press(self, query: Any, opts: Dict[str, Any]) -> Dict[str, Any]:
        self.locator_calls.append(("press", query, opts))
        return {"key": opts["key"], "code": opts["key"], "repeat": opts.get("repeat", 1)}

    def locator_select_option(self, query: Any, opts: Dict[str, Any]) -> Dict[str, Any]:
        self.locator_calls.append(("select", query, opts))
        return {"selected_values": opts.get("values") or opts.get("labels") or ["opt"]}

    def locator_wait_for(self, query: Any, opts: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        self.locator_calls.append(("wait_for", query, opts))
        return {"matched": True, "elapsed_ms": 1, "reason": "satisfied"}

    def locator_resolve_handle(self, query: Any) -> Dict[str, Any]:
        self.locator_calls.append(("resolve_handle", query, None))
        return {"id": 7, "node_id": 11, "doc_epoch": 1, "frame": None}

    def handle_is_valid(self, handle: Dict[str, Any]) -> bool:
        self.locator_calls.append(("handle_valid", handle, None))
        return True

    def handle_inspect(self, handle: Dict[str, Any]) -> Dict[str, Any]:
        self.locator_calls.append(("handle_inspect", handle, None))
        return self.locator_inspect(handle)

    def handle_scroll_into_view(self, handle: Dict[str, Any]) -> Dict[str, Any]:
        self.locator_calls.append(("handle_scroll", handle, None))
        return self.locator_scroll_into_view(handle)

    def handle_click(self, handle: Dict[str, Any], opts: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        self.locator_calls.append(("handle_click", handle, opts))
        return self.locator_click(handle, opts)

    def handle_hover(self, handle: Dict[str, Any], opts: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
        self.locator_calls.append(("handle_hover", handle, opts))
        return self.locator_hover(handle, opts)

    def query_text(self, selector: str) -> Optional[str]:
        return f"text:{selector}"

    def frames(self) -> List[Any]:
        return [{"frame_id": "frame-1", "name": "child"}]

    def frame(self, **kw: Any) -> _MockFrame:
        return _MockFrame(kw, self)


class _MockTab:
    def __init__(self, tab_id: str, page: _MockPage) -> None:
        self.tab_id, self._page = tab_id, page

    def info(self) -> Dict[str, Any]:
        return {"tab_id": self.tab_id, "active": True}

    def navigate(self, url: str, *args: Any, **kwargs: Any) -> _MockPage:
        self._page.url = url
        return self._page

    def snapshot(self) -> _MockPage:
        return self._page

    def activate(self) -> Dict[str, Any]:
        return self.info()

    def close(self) -> None:
        return None

    def __getattr__(self, name: str) -> Any:
        return getattr(self._page, name)


class _MockBrowser:
    def __init__(self, **kwargs: Any) -> None:
        self.closed = False
        self._page = _MockPage(eval_map=kwargs.get("_eval_map"))
        self._rules: Dict[str, Any] = copy.deepcopy(
            kwargs.get("network_rules")
            or {
                "capture_rules": [{"id": "existing", "url_pattern": {"substring": "/keep-me"}}],
                "ws_capture_rules": [{"id": "existing-ws", "url_pattern": {"substring": "/keep-ws"}}],
                "policy": {"block_resource_types": ["image"]},
            }
        )
        self._exchanges: List[Dict[str, Any]] = []
        self._ws_frames: List[Dict[str, Any]] = []
        self._downloads: List[Dict[str, Any]] = []
        self.wait_calls: List[Dict[str, Any]] = []
        self.ws_wait_calls: List[Dict[str, Any]] = []
        self.download_calls: List[Dict[str, Any]] = []
        self.download_wait_calls: List[Dict[str, Any]] = []

    def navigate(self, url: str, *args: Any, **kwargs: Any) -> _MockPage:
        self._page.url = url
        return self._page

    def new_tab(self, url: Optional[str] = None, **kwargs: Any) -> _MockTab:
        return _MockTab("tab-2", self._page)

    def tab(self, tab_id: str) -> _MockTab:
        return _MockTab(tab_id, self._page)

    def active_tab(self) -> _MockTab:
        return _MockTab("tab-1", self._page)

    def network_rules(self) -> Dict[str, Any]:
        if self.closed:
            raise _MockChromiaError("browser is closed")
        return copy.deepcopy(self._rules)

    def set_network_rules(self, rules: Dict[str, Any]) -> None:
        if self.closed:
            raise _MockChromiaError("browser is closed")
        self._rules = copy.deepcopy(rules)

    def push_exchange(self, ex: Dict[str, Any]) -> None:
        self._exchanges.append(copy.deepcopy(ex))

    def push_ws_frame(self, fr: Dict[str, Any]) -> None:
        self._ws_frames.append(copy.deepcopy(fr))

    def captured_responses(
        self, *, rule_id: Optional[str] = None, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, drain: bool = False, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        matched = [
            ex for ex in self._exchanges
            if (rule_id is None or ex.get("rule_id") == rule_id)
            and (since_seq is None or ex.get("seq", 0) > since_seq)
            and (tab_id is None or ex.get("tab_id") == tab_id)
        ]
        if limit is not None:
            matched = matched[:limit]
        if drain:
            seqs = {ex.get("seq") for ex in matched}
            self._exchanges = [ex for ex in self._exchanges if ex.get("seq") not in seqs]
        return copy.deepcopy(matched)

    def wait_for_response(self, **kwargs: Any) -> Dict[str, Any]:
        self.wait_calls.append(dict(kwargs))
        rule_id = kwargs.get("rule_id")
        for ex in self._exchanges:
            if rule_id is None or ex.get("rule_id") == rule_id:
                return copy.deepcopy(ex)
        return {"seq": 99, "rule_id": rule_id, "status": kwargs.get("status", 200), "body_text": '{"ok":true}'}

    def captured_ws_frames(
        self, *, rule_id: Optional[str] = None, since_seq: Optional[int] = None,
        tab_id: Optional[str] = None, ws_id: Optional[int] = None,
        direction: Optional[str] = None, drain: bool = False, limit: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        matched = [
            fr for fr in self._ws_frames
            if (rule_id is None or fr.get("rule_id") == rule_id)
            and (since_seq is None or fr.get("seq", 0) > since_seq)
            and (tab_id is None or fr.get("tab_id") == tab_id)
            and (ws_id is None or fr.get("ws_id") == ws_id)
            and (direction is None or direction == "both" or fr.get("direction") == direction)
        ]
        if limit is not None:
            matched = matched[:limit]
        if drain:
            seqs = {fr.get("seq") for fr in matched}
            self._ws_frames = [fr for fr in self._ws_frames if fr.get("seq") not in seqs]
        return copy.deepcopy(matched)

    def wait_for_ws_frame(self, **kwargs: Any) -> Dict[str, Any]:
        self.ws_wait_calls.append(dict(kwargs))
        rule_id = kwargs.get("rule_id")
        for fr in self._ws_frames:
            if rule_id is None or fr.get("rule_id") == rule_id:
                return copy.deepcopy(fr)
        return {"seq": 55, "rule_id": rule_id, "direction": "inbound", "payload_text": '{"tick":1}'}

    def downloads(self, **kwargs: Any) -> List[Dict[str, Any]]:
        self.download_calls.append(dict(kwargs))
        return copy.deepcopy(self._downloads)

    def clear_downloads(self) -> int:
        n = len(self._downloads)
        self._downloads.clear()
        return n

    def wait_for_download(self, **kwargs: Any) -> Dict[str, Any]:
        self.download_wait_calls.append(dict(kwargs))
        return {"seq": 1, "suggested_filename": "report.csv", "body_base64": "YSwx"}

    def close(self, save_state: bool = False) -> None:
        self.closed = True

    def __getattr__(self, name: str) -> Any:
        return getattr(self._page, name)


def _make_mock_native_module() -> types.ModuleType:
    mod = types.ModuleType("chromia._native")
    mod.ChromiaError = _MockChromiaError  # type: ignore[attr-defined]
    for name in (
        "NavigationTimeoutError", "EvaluateTimeoutError", "WaitTimeoutError",
        "ElementNotFoundError", "FrameNotFoundError", "TabNotFoundError",
        "StrictModeError", "StaleElementError",
    ):
        setattr(mod, name, type(name, (_MockChromiaError,), {}))
    mod.Profile = type("Profile", (), {"chrome": staticmethod(lambda: object())})  # type: ignore[attr-defined]
    mod.TabInfo = type("TabInfo", (), {})  # type: ignore[attr-defined]
    mod.FrameInfo = type("FrameInfo", (), {})  # type: ignore[attr-defined]
    mod.Frame, mod.Page, mod.Tab, mod.Browser = _MockFrame, _MockPage, _MockTab, _MockBrowser  # type: ignore[attr-defined]
    return mod


class SugarTestCase(unittest.TestCase):
    """Tests `eval_json`, `capture`, `capture_ws`, and Wave I–IV facades."""

    def setUp(self) -> None:
        self._saved = {
            k: sys.modules[k] for k in list(sys.modules)
            if k == "chromia" or k.startswith("chromia.")
        }
        self._added_python_root = False
        if _PYTHON_ROOT not in sys.path:
            sys.path.append(_PYTHON_ROOT)
            self._added_python_root = True
        for k in list(self._saved):
            del sys.modules[k]
        sys.modules["chromia._native"] = _make_mock_native_module()
        self.chromia = importlib.import_module("chromia")
        self.sugar = importlib.import_module("chromia.sugar")

    def tearDown(self) -> None:
        for k in list(sys.modules):
            if k == "chromia" or k.startswith("chromia."):
                del sys.modules[k]
        sys.modules.update(self._saved)
        if self._added_python_root and _PYTHON_ROOT in sys.path:
            sys.path.remove(_PYTHON_ROOT)

    def test_module_exports_and_wave1_to_4_facade_alignment(self) -> None:
        expected = {
            "Browser", "Tab", "Page", "Frame", "FrameInfo", "FrameNotFoundError",
            "AsyncBrowser", "AsyncTab", "AsyncPage", "AsyncFrame",
            "Locator", "AsyncLocator", "ElementHandle", "AsyncElementHandle",
            "StrictModeError", "StaleElementError",
            "CaptureSession", "AsyncCaptureSession", "WsCaptureSession", "AsyncWsCaptureSession",
            "Profile", "Verdict",
        }
        self.assertTrue(expected.issubset(set(self.chromia.__all__)))
        with self.chromia.Browser() as b:
            tab = b.active_tab()
            self.assertIsInstance(tab, self.chromia.Tab)
            page = tab.navigate("https://example.test/t")
            self.assertIsInstance(page, self.chromia.Page)
            self.assertIsInstance(tab.snapshot(), self.chromia.Page)
            self.assertIsInstance(b.tab("tab-1"), self.chromia.Tab)
            self.assertEqual(b.hover(".menu")["hovered"], True)
            self.assertEqual(b.press(" ")["code"], "Space")
            self.assertEqual(b.select_option("#sel", value="jp")["selected_values"], ["jp"])
            self.assertEqual(b.set_input_files("#up", ["a.txt"])["file_count"], 1)
            self.assertEqual(b.wait_for_download()["suggested_filename"], "report.csv")
            self.assertEqual(b.clear_downloads(), 0)
            self.assertEqual(len(b.frames()), 1)
            frame = page.frame(name="child")
            self.assertIsInstance(frame, self.chromia.Frame)
            self.assertEqual(frame.hover("#x")["hovered"], True)
            self.assertEqual(frame.set_input_files("#f", [])["file_count"], 0)

    def test_eval_json_on_browser_page_tab_and_frame(self) -> None:
        raw_browser = _MockBrowser(
            _eval_map={
                "OBJ_EXPR": {"a": 1, "b": [True, None, "hi"]},
                "UNDEF_EXPR": None,
                "LITERAL_SENTINEL": "__CHROMIA_UNDEFINED__",
                "NULL_EXPR": None,
                "ASYNC_EXPR": [10, 20, 30],
                "FRAME_EXPR": {"in_frame": True},
            }
        )
        browser = self.chromia.Browser._from_native(raw_browser)
        page = browser.navigate("https://example.test/app")
        tab = browser.new_tab("https://example.test/tab2")
        frame = page.frame(selector="iframe#child")

        # Native V8 evaluate_json is called directly (no JS IIFE wrapper!).
        self.assertEqual(browser.eval_json("OBJ_EXPR"), {"a": 1, "b": [True, None, "hi"]})
        self.assertIsNone(page.eval_json("UNDEF_EXPR"))
        self.assertEqual(page.eval_json("LITERAL_SENTINEL"), "__CHROMIA_UNDEFINED__")
        self.assertIsNone(tab.eval_json("NULL_EXPR"))
        self.assertEqual(frame.eval_json("FRAME_EXPR"), {"in_frame": True})
        self.assertEqual(
            frame.eval_json("ASYNC_EXPR", await_promise=True, timeout_ms=4500), [10, 20, 30]
        )

        js_sent, await_flag, timeout = raw_browser._page.eval_json_calls[-1]
        self.assertEqual(js_sent, "ASYNC_EXPR")
        self.assertEqual(raw_browser._page.eval_calls, [])
        self.assertTrue(await_flag)
        self.assertEqual(timeout, 4500)
        with self.assertRaises(ValueError):
            frame.eval_json("   ")

        # Backwards-compat sugar helpers remain intact.
        wrapped = self.sugar.wrap_eval_json_js("1 + 2", await_promise=True)
        self.assertTrue(wrapped.startswith("(async () =>"))
        self.assertNotIn("globalThis", wrapped)
        self.assertIsNone(self.sugar.decode_eval_json_result("__CHROMIA_UNDEFINED__"))
        self.assertEqual(self.sugar.decode_eval_json_result('{"x":1}'), {"x": 1})

        # Fluent Locator + ElementHandle + extract smoke checks on mock target.
        loc = page.locator(".card").filter(has_text="Pro", visible_only=True).last.locator("button").strict()
        self.assertEqual(
            loc.to_dict(),
            {
                "steps": [
                    {"selector": ".card", "has_text": "Pro", "visible_only": True, "nth": -1},
                    {"selector": "button"},
                ],
                "strict": True,
            },
        )
        self.assertEqual(loc.count(), 2)
        self.assertEqual(loc.text(), "Go")
        self.assertEqual(loc.get_attribute("data-id"), "42")
        self.assertTrue(loc.is_visible())
        h = loc.element_handle()
        self.assertIsInstance(h, self.chromia.ElementHandle)
        self.assertEqual(h.id, 7)
        self.assertTrue(h.is_valid())
        self.assertEqual(h.get_attribute("DATA-ID"), "42")
        self.assertEqual(h.get_attribute(" data-id "), "42")
        self.assertEqual(h.click(button=" RIGHT ", humanize=False)["clicked"], True)
        self.assertEqual(raw_browser._page.locator_calls[-1][2]["button"], "right")

        # Round 1 P2 validation guards: bare str sequences, nth(None/bool),
        # upfront attribute validation before handle_inspect, button validation.
        with self.assertRaises(TypeError):
            loc.select_option(values="us")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            loc.select_option(labels="Option")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            loc.select_option(indices="01")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            loc.press("a", modifiers="ctrl")  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            loc.nth(None)  # type: ignore[arg-type]
        with self.assertRaises(TypeError):
            loc.nth(True)
        with self.assertRaises(ValueError):
            loc.click(button="sideways")
        with self.assertRaises(TypeError):
            loc.click(button=1)  # type: ignore[arg-type]
        calls_before = len(raw_browser._page.locator_calls)
        with self.assertRaises(ValueError):
            h.get_attribute("   ")
        self.assertEqual(len(raw_browser._page.locator_calls), calls_before)

        self.assertEqual(
            page.extract(fields={"title": {"selector": "h1"}}, base_selector=".card", limit=5)["returned_count"],
            1,
        )
        self.assertEqual(
            raw_browser._page.extract_calls[-1],
            {"base_selector": ".card", "offset": 0, "limit": 5, "fields": {"title": {"selector": "h1"}}},
        )

    def test_url_pattern_normalization(self) -> None:
        norm = self.sugar.normalize_url_pattern
        self.assertEqual(norm("/api/items?page=1"), {"substring": "/api/items?page=1"})
        self.assertEqual(norm("*/api/*.json"), {"glob": "*/api/*.json"})
        self.assertEqual(norm({"regex": r"/v[0-9]+/feed"}), {"regex": r"/v[0-9]+/feed"})
        for bad in ("", {"unknown": "x"}, {"glob": "a", "substring": "b"}):
            with self.assertRaises(ValueError):
                norm(bad)
        with self.assertRaises(TypeError):
            norm(123)  # type: ignore[arg-type]

    def test_sync_http_and_ws_capture_sessions(self) -> None:
        browser = self.chromia.Browser()
        raw = browser._native

        with browser.capture(
            "*/api/items*", methods=["GET"], content_types=["application/json"],
            max_body_bytes=65536, capture_request_headers=True, capture_request_body=True,
        ) as cap:
            active = browser.network_rules()
            self.assertIn(cap.rule_id, [r["id"] for r in active["capture_rules"]])
            active["capture_rules"].append({"id": "added-inside", "url_pattern": {"substring": "/x"}})
            browser.set_network_rules(active)
            b64_json = base64.b64encode(b'{"items":[3]}').decode("ascii")
            for ex in (
                {"seq": 1, "rule_id": cap.rule_id, "status": 200, "body_text": '{"items":[1,2]}'},
                {"seq": 2, "rule_id": cap.rule_id, "status": 204, "body_text": ""},
                {"seq": 3, "rule_id": cap.rule_id, "status": 200, "body_base64": b64_json},
            ):
                raw.push_exchange(ex)
            self.assertEqual(cap.json_responses(), [{"items": [1, 2]}, {"items": [3]}])
            with self.assertRaises(ValueError):
                cap.json_responses(strict=True)
            self.assertEqual(cap.wait(status=200, timeout_ms=2500)["rule_id"], cap.rule_id)
            self.assertEqual(len(cap.json_responses(drain=True)), 2)
            self.assertEqual(cap.responses(), [])

        after = browser.network_rules()
        self.assertEqual([r["id"] for r in after["capture_rules"]], ["existing", "added-inside"])
        self.assertEqual([r["id"] for r in after["ws_capture_rules"]], ["existing-ws"])

        # Scoped WebSocket capture session (`capture_ws`)
        with browser.capture_ws(
            "*/ws/ticker*", direction="inbound", payload_pattern="price",
            include_binary=True, max_payload_bytes=4096,
        ) as ws_cap:
            self.assertEqual(ws_cap.url_pattern, {"glob": "*/ws/ticker*"})
            rules = browser.network_rules()
            self.assertIn(ws_cap.rule_id, [r["id"] for r in rules["ws_capture_rules"]])
            raw.push_ws_frame(
                {"seq": 10, "rule_id": ws_cap.rule_id, "direction": "inbound", "payload_text": '{"price":42}'}
            )
            raw.push_ws_frame(
                {"seq": 11, "rule_id": ws_cap.rule_id, "direction": "inbound", "payload_text": "not-json"}
            )
            self.assertEqual(len(ws_cap.frames()), 2)
            self.assertEqual(ws_cap.json_frames(), [{"price": 42}])
            self.assertEqual(ws_cap.wait(direction="inbound", payload_pattern="price", timeout_ms=1500)["seq"], 10)
            self.assertEqual(raw.ws_wait_calls[-1]["payload_pattern"], {"substring": "price"})

        after_ws = browser.network_rules()
        self.assertEqual([r["id"] for r in after_ws["ws_capture_rules"]], ["existing-ws"])
        self.assertEqual([r["id"] for r in after_ws["capture_rules"]], ["existing", "added-inside"])

        with self.assertRaises(ValueError):
            browser.capture_ws("/ws", direction="sideways")

    def test_sync_capture_exception_cleanup_never_masks_error(self) -> None:
        browser = self.chromia.Browser()
        with self.assertRaisesRegex(RuntimeError, "ws-boom"):
            with browser.capture_ws("/ws/fail"):
                self.assertEqual(len(browser.network_rules()["ws_capture_rules"]), 2)
                raise RuntimeError("ws-boom")
        self.assertEqual([r["id"] for r in browser.network_rules()["ws_capture_rules"]], ["existing-ws"])

        with self.assertRaisesRegex(ValueError, "inner-failure"):
            with browser.capture({"regex": "/api/.*"}):
                browser.close()
                raise ValueError("inner-failure")

    def test_async_eval_json_frame_and_ws_capture(self) -> None:
        async def _run() -> None:
            async with self.chromia.AsyncBrowser() as browser:
                browser._native._page._eval_map.update(
                    {
                        "USER_DATA": {"user": "ada"},
                        "NONE_VAL": None,
                        "ASYNC_FRAME": {"ok": 1},
                    }
                )
                self.assertEqual(await browser.eval_json("USER_DATA", await_promise=True), {"user": "ada"})
                page = await browser.navigate("https://example.test/async")
                self.assertIsNone(await page.eval_json("NONE_VAL"))
                af = await page.frame(name="child")
                self.assertIsInstance(af, self.chromia.AsyncFrame)
                self.assertEqual(await af.eval_json("ASYNC_FRAME"), {"ok": 1})
                aloc = af.locator(".item").first
                self.assertIsInstance(aloc, self.chromia.AsyncLocator)
                self.assertEqual(await aloc.count(), 2)
                ah = await aloc.element_handle()
                self.assertIsInstance(ah, self.chromia.AsyncElementHandle)
                self.assertEqual(await ah.text(), "Go")
                self.assertEqual(
                    (await af.extract({"fields": {"t": {"selector": "h1"}}}))["returned_count"],
                    1,
                )

                async with browser.capture("*/graphql*", methods=["POST"]) as cap:
                    browser._native.push_exchange(
                        {"seq": 7, "rule_id": cap.rule_id, "status": 200, "body_text": '{"data":1}'}
                    )
                    self.assertEqual(await cap.json_responses(), [{"data": 1}])

                async with browser.capture_ws("*/ws/live*", direction="outbound") as ws_cap:
                    browser._native.push_ws_frame(
                        {"seq": 8, "rule_id": ws_cap.rule_id, "direction": "outbound", "payload_text": '{"sub":true}'}
                    )
                    self.assertEqual(await ws_cap.json_frames(), [{"sub": True}])
                    self.assertEqual((await ws_cap.wait(timeout_ms=1000))["seq"], 8)

                rules = await browser.network_rules()
                self.assertEqual([r["id"] for r in rules["capture_rules"]], ["existing"])
                self.assertEqual([r["id"] for r in rules["ws_capture_rules"]], ["existing-ws"])

                with self.assertRaisesRegex(RuntimeError, "async-ws-err"):
                    async with browser.capture_ws("/ws/err"):
                        raise RuntimeError("async-ws-err")
                self.assertEqual(
                    [r["id"] for r in (await browser.network_rules())["ws_capture_rules"]],
                    ["existing-ws"],
                )

        asyncio.run(_run())

    def test_glob_and_substring_pattern_normalization_sync_and_async(self) -> None:
        browser = self.chromia.Browser()
        raw = browser._native

        # Sync Browser: glob wildcards, plain substrings, explicit tagged dicts, and None
        browser.wait_for_response(url_pattern="*/api/*", timeout_ms=500)
        self.assertEqual(raw.wait_calls[-1]["url_pattern"], {"glob": "*/api/*"})
        browser.wait_for_response(url_pattern="/api/items")
        self.assertEqual(raw.wait_calls[-1]["url_pattern"], {"substring": "/api/items"})
        browser.wait_for_response(url_pattern={"substring": "a*b"})
        self.assertEqual(raw.wait_calls[-1]["url_pattern"], {"substring": "a*b"})
        browser.wait_for_response(rule_id="existing")
        self.assertIsNone(raw.wait_calls[-1]["url_pattern"])

        browser.wait_for_ws_frame(url_pattern="*/ws/*", payload_pattern="*tick*")
        self.assertEqual(raw.ws_wait_calls[-1]["url_pattern"], {"glob": "*/ws/*"})
        self.assertEqual(raw.ws_wait_calls[-1]["payload_pattern"], {"glob": "*tick*"})
        browser.wait_for_ws_frame(url_pattern="/ws/chat", payload_pattern="ping")
        self.assertEqual(raw.ws_wait_calls[-1]["url_pattern"], {"substring": "/ws/chat"})
        self.assertEqual(raw.ws_wait_calls[-1]["payload_pattern"], {"substring": "ping"})

        browser.downloads(filename_pattern="*.csv")
        self.assertEqual(raw.download_calls[-1]["filename_pattern"], {"glob": "*.csv"})
        browser.downloads(filename_pattern="report.csv")
        self.assertEqual(raw.download_calls[-1]["filename_pattern"], {"substring": "report.csv"})
        browser.downloads()
        self.assertIsNone(raw.download_calls[-1]["filename_pattern"])

        browser.wait_for_download(filename_pattern="*.csv", url_pattern="*/export/*")
        self.assertEqual(raw.download_wait_calls[-1]["filename_pattern"], {"glob": "*.csv"})
        self.assertEqual(raw.download_wait_calls[-1]["url_pattern"], {"glob": "*/export/*"})
        browser.wait_for_download(filename_pattern={"regex": r"^rep.*\.csv$"}, url_pattern="/dl")
        self.assertEqual(
            raw.download_wait_calls[-1]["filename_pattern"], {"regex": r"^rep.*\.csv$"}
        )
        self.assertEqual(raw.download_wait_calls[-1]["url_pattern"], {"substring": "/dl"})

        with self.assertRaises(ValueError):
            browser.wait_for_response(url_pattern="")

        # AsyncBrowser: identical normalization across all 4 methods
        async def _run_async() -> None:
            async with self.chromia.AsyncBrowser() as ab:
                araw = ab._native
                await ab.wait_for_response(url_pattern="*/api/*")
                self.assertEqual(araw.wait_calls[-1]["url_pattern"], {"glob": "*/api/*"})
                await ab.wait_for_response(url_pattern="/api/v1")
                self.assertEqual(araw.wait_calls[-1]["url_pattern"], {"substring": "/api/v1"})

                await ab.wait_for_ws_frame(url_pattern="*/ws*", payload_pattern="*hello*")
                self.assertEqual(araw.ws_wait_calls[-1]["url_pattern"], {"glob": "*/ws*"})
                self.assertEqual(araw.ws_wait_calls[-1]["payload_pattern"], {"glob": "*hello*"})
                await ab.wait_for_ws_frame(url_pattern="/ws/feed", payload_pattern="hello")
                self.assertEqual(araw.ws_wait_calls[-1]["url_pattern"], {"substring": "/ws/feed"})
                self.assertEqual(araw.ws_wait_calls[-1]["payload_pattern"], {"substring": "hello"})

                await ab.downloads(filename_pattern="*.bin")
                self.assertEqual(araw.download_calls[-1]["filename_pattern"], {"glob": "*.bin"})
                await ab.downloads(filename_pattern="archive.bin")
                self.assertEqual(
                    araw.download_calls[-1]["filename_pattern"], {"substring": "archive.bin"}
                )

                await ab.wait_for_download(filename_pattern="*.csv", url_pattern="*/files/*")
                self.assertEqual(
                    araw.download_wait_calls[-1]["filename_pattern"], {"glob": "*.csv"}
                )
                self.assertEqual(
                    araw.download_wait_calls[-1]["url_pattern"], {"glob": "*/files/*"}
                )
                await ab.wait_for_download(filename_pattern="a.csv", url_pattern={"regex": "/dl$"})
                self.assertEqual(
                    araw.download_wait_calls[-1]["filename_pattern"], {"substring": "a.csv"}
                )
                self.assertEqual(
                    araw.download_wait_calls[-1]["url_pattern"], {"regex": "/dl$"}
                )

        asyncio.run(_run_async())

    def test_all_public_type_hints_resolve(self) -> None:
        classes = (
            self.chromia.Browser, self.chromia.Tab, self.chromia.Page, self.chromia.Frame,
            self.chromia.AsyncBrowser, self.chromia.AsyncTab, self.chromia.AsyncPage,
            self.chromia.AsyncFrame, self.chromia.Locator, self.chromia.AsyncLocator,
            self.chromia.ElementHandle, self.chromia.AsyncElementHandle,
            self.chromia.CaptureSession, self.chromia.AsyncCaptureSession,
            self.chromia.WsCaptureSession, self.chromia.AsyncWsCaptureSession,
        )
        for cls in classes:
            for name, member in cls.__dict__.items():
                if name.startswith("_") and name not in ("__init__", "__enter__", "__exit__", "__aenter__", "__aexit__"):
                    continue
                target = member.fget if isinstance(member, property) else member
                if isinstance(target, classmethod):
                    target = target.__func__
                if callable(target):
                    typing.get_type_hints(target)
        for fn in (
            self.sugar.wrap_eval_json_js,
            self.sugar.decode_eval_json_result,
            self.sugar.normalize_url_pattern,
        ):
            typing.get_type_hints(fn)


if __name__ == "__main__":
    unittest.main()
