"""Scenarios A, B, C, and D for ``benchmarks/chromia_bench.py``.

Supports both ``--mode chromia-only`` and ``--mode compare-chrome``.
Every child process runs in its own POSIX session and is torn down cleanly in
``finally:`` blocks even on error or signal interruption.
"""

from __future__ import annotations

import concurrent.futures
import threading
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

from _bench_clients import CdpSession, ChromeInstance, ChromiaManagerClient
from _bench_proc import PeakSampler, median_val, percentile, snapshot_tree

B3_EXTRACT_JS = """(() => [...document.querySelectorAll('.product-card')].map(c => ({
    sku: c.getAttribute('data-sku'),
    title: c.querySelector('.title')?.textContent?.trim(),
    price: c.querySelector('.price')?.textContent?.trim(),
    rating: c.querySelector('.rating')?.textContent?.trim(),
    href: c.querySelector('.buy-link')?.getAttribute('href'),
})))()"""

B3_EXTRACT_SPEC: Dict[str, Any] = {
    "base_selector": ".product-card",
    "fields": {
        "sku": {"kind": "attr", "attribute": "data-sku"},
        "title": {"selector": ".title", "kind": "text"},
        "price": {"selector": ".price", "kind": "text"},
        "rating": {"selector": ".rating", "kind": "text"},
        "href": {"selector": ".buy-link", "kind": "attr", "attribute": "href"},
    },
}

PUBLIC_META_JS = (
    "({title: document.title, nodes: document.querySelectorAll('*').length, "
    "textLen: (document.body?.innerText || '').length})"
)


def _max_pss(runs: List[Dict[str, Any]]) -> Optional[float]:
    vals = [r["proc"]["peak_sampled_pss_mb"] for r in runs if r["proc"].get("peak_sampled_pss_mb") is not None]
    return max(vals) if vals else None


def _looks_gated(title: str) -> bool:
    lower = (title or "").lower()
    return any(tok in lower for tok in ("just a moment", "attention required", "captcha", "verify you are human"))


# =============================================================================
# Scenario A: Cold Start & Idle
# =============================================================================

def run_scenario_a(
    mode: str,
    chromia_bin: Path,
    chrome_bin: Optional[Path],
    base_url: str,
    runs: int = 3,
    enable_profile: bool = False,
) -> Dict[str, Any]:
    print("\n=== Scenario A: Cold Start & Idle ===", flush=True)
    out: Dict[str, Any] = {"chromia_manager": {"runs": []}}
    engines = ["chromia_manager"]

    if mode == "compare-chrome" and chrome_bin is not None:
        out["chrome159"] = {"runs": []}
        engines.insert(0, "chrome159")
        for _ in range(runs):
            ch = ChromeInstance(chrome_bin)
            try:
                t_start = time.perf_counter()
                launch_ms = ch.start()
                sess = ch.default_page_session()
                try:
                    nav_ms = sess.navigate(f"{base_url}/blank")
                    first_ready_ms = round((time.perf_counter() - t_start) * 1000.0, 2)
                    time.sleep(0.3)
                    assert ch.proc is not None
                    snap = snapshot_tree(ch.proc.pid)
                finally:
                    sess.close()
                out["chrome159"]["runs"].append({
                    "launch_ready_ms": launch_ms,
                    "first_blank_nav_ms": nav_ms,
                    "cold_to_first_page_ms": first_ready_ms,
                    "idle": snap,
                })
            finally:
                ch.stop()

    for _ in range(runs):
        cs = ChromiaManagerClient(
            chromia_bin,
            max_instances=4,
            no_system_proxy=True,
            enable_profile=enable_profile,
        )
        try:
            t_start = time.perf_counter()
            launch_ms = cs.start()
            iid = cs.create_instance()
            try:
                t_n = time.perf_counter()
                st, _ = cs.api("POST", f"/api/v1/instances/{iid}/navigate", {"url": f"{base_url}/blank", "max_iterations": 2})
                if st != 200:
                    raise RuntimeError(f"Scenario A navigate failed: HTTP {st}")
                nav_ms = round((time.perf_counter() - t_n) * 1000.0, 2)
                first_ready_ms = round((time.perf_counter() - t_start) * 1000.0, 2)
                time.sleep(0.3)
                assert cs.proc is not None
                snap = snapshot_tree(cs.proc.pid)
            finally:
                cs.destroy_instance(iid)
            entry: Dict[str, Any] = {
                "launch_ready_ms": launch_ms,
                "first_blank_nav_ms": nav_ms,
                "cold_to_first_page_ms": first_ready_ms,
                "idle": snap,
            }
            if enable_profile:
                entry["profile_lines"] = cs.emit_sanitized_profile_summary("A")
            out["chromia_manager"]["runs"].append(entry)
        finally:
            cs.stop()

    for eng in engines:
        eruns = out[eng]["runs"]
        pss_vals = [r["idle"]["pss_mb"] for r in eruns if r["idle"].get("pss_mb") is not None]
        out[eng]["summary"] = {
            "launch_ready_ms": median_val([r["launch_ready_ms"] for r in eruns]),
            "cold_to_first_page_ms": median_val([r["cold_to_first_page_ms"] for r in eruns]),
            "idle_rss_mb": median_val([r["idle"]["rss_mb"] for r in eruns]),
            "idle_pss_mb": median_val(pss_vals) if pss_vals else None,
            "idle_procs": int(median_val([r["idle"]["proc_count"] for r in eruns])),
            "idle_threads": int(median_val([r["idle"]["thread_count"] for r in eruns])),
            "startup_cpu_ms": median_val([r["idle"]["cpu_total_ms"] for r in eruns]),
        }
        print(f"  A {eng:15s}: {out[eng]['summary']}", flush=True)
    return out


# =============================================================================
# Scenario B: Deterministic Local HTTP (B1, B2, B3)
# =============================================================================

def _run_b_chrome(chrome_bin: Path, base_url: str, runs: int, out: Dict[str, Any]) -> None:
    # B1
    ch = ChromeInstance(chrome_bin)
    try:
        ch.start()
        assert ch.proc is not None
        b1_runs = []
        for _ in range(runs):
            tid, sess = ch.new_tab("about:blank")
            try:
                with PeakSampler(ch.proc.pid) as ps:
                    nav_ms = sess.navigate(f"{base_url}/b1", disable_cache=True)
                    t_ex = time.perf_counter()
                    info = sess.eval_json(
                        "({title: document.title, nodes: document.querySelectorAll('*').length, "
                        "textLen: document.body.innerText.length})"
                    )
                    ex_ms = round((time.perf_counter() - t_ex) * 1000.0, 2)
                b1_runs.append({"nav_ms": nav_ms, "extract_ms": ex_ms, "info": info, "proc": ps.summary()})
            finally:
                ch.close_tab(tid, sess)
        out["B1"]["chrome159"] = {
            "runs": b1_runs,
            "summary": {
                "nav_ms": median_val([r["nav_ms"] for r in b1_runs]),
                "extract_ms": median_val([r["extract_ms"] for r in b1_runs]),
                "cpu_ms": median_val([r["proc"]["cpu_total_ms"] for r in b1_runs]),
                "peak_rss_mb": max(r["proc"]["peak_sampled_rss_mb"] for r in b1_runs),
                "peak_pss_mb": _max_pss(b1_runs),
                "nodes": b1_runs[0]["info"]["nodes"],
                "text_len": b1_runs[0]["info"]["textLen"],
            },
        }
    finally:
        ch.stop()

    # B2
    ch = ChromeInstance(chrome_bin)
    try:
        ch.start()
        assert ch.proc is not None
        b2_runs = []
        for _ in range(runs):
            tid, sess = ch.new_tab("about:blank")
            try:
                with PeakSampler(ch.proc.pid) as ps:
                    nav_ms = sess.navigate(f"{base_url}/b2", disable_cache=True)
                    meta = sess.eval_json(
                        "({nodes: document.querySelectorAll('*').length, "
                        "rules: document.styleSheets[0].cssRules.length, "
                        "cards: document.querySelectorAll('article').length})"
                    )
                    step_times: List[float] = []
                    step_res: Any = None
                    t_loop = time.perf_counter()
                    for i in range(20):
                        ts = time.perf_counter()
                        sess.call(
                            "Input.dispatchMouseEvent",
                            {"type": "mouseWheel", "x": 500, "y": 400, "deltaX": 0, "deltaY": 600},
                        )
                        step_res = sess.eval_json(f"window.__benchStep({i})")
                        step_times.append(round((time.perf_counter() - ts) * 1000.0, 2))
                    loop_ms = round((time.perf_counter() - t_loop) * 1000.0, 2)
                b2_runs.append({
                    "nav_ms": nav_ms,
                    "loop_20x_ms": loop_ms,
                    "total_ms": round(nav_ms + loop_ms, 2),
                    "step_p50_ms": percentile(step_times, 50),
                    "step_p95_ms": percentile(step_times, 95),
                    "meta": meta,
                    "last_step": step_res,
                    "proc": ps.summary(),
                })
            finally:
                ch.close_tab(tid, sess)
        out["B2"]["chrome159"] = {
            "runs": b2_runs,
            "summary": {
                "nav_ms": median_val([r["nav_ms"] for r in b2_runs]),
                "loop_20x_ms": median_val([r["loop_20x_ms"] for r in b2_runs]),
                "total_ms": median_val([r["total_ms"] for r in b2_runs]),
                "step_p50_ms": median_val([r["step_p50_ms"] for r in b2_runs]),
                "step_p95_ms": median_val([r["step_p95_ms"] for r in b2_runs]),
                "cpu_ms": median_val([r["proc"]["cpu_total_ms"] for r in b2_runs]),
                "peak_rss_mb": max(r["proc"]["peak_sampled_rss_mb"] for r in b2_runs),
                "peak_pss_mb": _max_pss(b2_runs),
                "meta": b2_runs[0]["meta"],
            },
        }
    finally:
        ch.stop()

    # B3
    ch = ChromeInstance(chrome_bin)
    try:
        ch.start()
        assert ch.proc is not None
        b3_runs = []
        for _ in range(runs):
            tid, sess = ch.new_tab("about:blank")
            try:
                with PeakSampler(ch.proc.pid) as ps:
                    nav_ms = sess.navigate(f"{base_url}/b3", disable_cache=True)
                    t_ex = time.perf_counter()
                    items = sess.eval_json(B3_EXTRACT_JS)
                    ex_ms = round((time.perf_counter() - t_ex) * 1000.0, 2)
                if len(items) != 500:
                    raise RuntimeError(f"Expected 500 B3 cards, got {len(items)}")
                b3_runs.append({"nav_ms": nav_ms, "extract_js_ms": ex_ms, "count": 500, "proc": ps.summary()})
            finally:
                ch.close_tab(tid, sess)
        out["B3"]["chrome159"] = {
            "runs": b3_runs,
            "summary": {
                "nav_ms": median_val([r["nav_ms"] for r in b3_runs]),
                "extract_js_ms": median_val([r["extract_js_ms"] for r in b3_runs]),
                "total_ms": median_val([r["nav_ms"] + r["extract_js_ms"] for r in b3_runs]),
                "cpu_ms": median_val([r["proc"]["cpu_total_ms"] for r in b3_runs]),
                "peak_rss_mb": max(r["proc"]["peak_sampled_rss_mb"] for r in b3_runs),
                "peak_pss_mb": _max_pss(b3_runs),
                "count": 500,
            },
        }
    finally:
        ch.stop()


def run_scenario_b(
    mode: str,
    chromia_bin: Path,
    chrome_bin: Optional[Path],
    base_url: str,
    runs: int = 3,
    enable_profile: bool = False,
) -> Dict[str, Any]:
    print("\n=== Scenario B: Deterministic Local HTTP (B1 / B2 / B3) ===", flush=True)
    out: Dict[str, Any] = {"B1": {}, "B2": {}, "B3": {}}

    if mode == "compare-chrome" and chrome_bin is not None:
        _run_b_chrome(chrome_bin, base_url, runs, out)

    # Chromia B1
    cs = ChromiaManagerClient(chromia_bin, max_instances=8, no_system_proxy=True, enable_profile=enable_profile)
    try:
        cs.start()
        assert cs.proc is not None
        b1_runs = []
        for _ in range(runs):
            iid = cs.create_instance(disable_cache=True)
            try:
                with PeakSampler(cs.proc.pid) as ps:
                    t_n = time.perf_counter()
                    st, _ = cs.api("POST", f"/api/v1/instances/{iid}/navigate", {"url": f"{base_url}/b1", "max_iterations": 2})
                    if st != 200:
                        raise RuntimeError(f"B1 navigate failed: HTTP {st}")
                    nav_ms = round((time.perf_counter() - t_n) * 1000.0, 2)
                    t_ex = time.perf_counter()
                    st2, r2 = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {
                        "script": "({title: document.title, nodes: document.querySelectorAll('*').length, textLen: document.body.innerText.length})"
                    })
                    if st2 != 200:
                        raise RuntimeError(f"B1 evaluate_json failed: HTTP {st2}")
                    ex_ms = round((time.perf_counter() - t_ex) * 1000.0, 2)
                b1_runs.append({"nav_ms": nav_ms, "extract_ms": ex_ms, "info": r2["result"], "proc": ps.summary()})
            finally:
                cs.destroy_instance(iid)
        out["B1"]["chromia_manager"] = {
            "runs": b1_runs,
            "summary": {
                "nav_ms": median_val([r["nav_ms"] for r in b1_runs]),
                "extract_ms": median_val([r["extract_ms"] for r in b1_runs]),
                "cpu_ms": median_val([r["proc"]["cpu_total_ms"] for r in b1_runs]),
                "peak_rss_mb": max(r["proc"]["peak_sampled_rss_mb"] for r in b1_runs),
                "peak_pss_mb": _max_pss(b1_runs),
                "nodes": b1_runs[0]["info"]["nodes"],
                "text_len": b1_runs[0]["info"]["textLen"],
            },
        }
    finally:
        cs.stop()

    # Chromia B2
    cs = ChromiaManagerClient(chromia_bin, max_instances=8, no_system_proxy=True, enable_profile=enable_profile)
    try:
        cs.start()
        assert cs.proc is not None
        b2_runs = []
        for _ in range(runs):
            iid = cs.create_instance(disable_cache=True)
            try:
                with PeakSampler(cs.proc.pid) as ps:
                    t_n = time.perf_counter()
                    st, _ = cs.api("POST", f"/api/v1/instances/{iid}/navigate", {"url": f"{base_url}/b2", "max_iterations": 2})
                    if st != 200:
                        raise RuntimeError(f"B2 navigate failed: HTTP {st}")
                    nav_ms = round((time.perf_counter() - t_n) * 1000.0, 2)
                    _, mr = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {
                        "script": "({nodes: document.querySelectorAll('*').length, rules: document.styleSheets[0].cssRules.length, cards: document.querySelectorAll('article').length})"
                    })
                    meta = mr["result"]
                    step_times: List[float] = []
                    step_res: Any = None
                    t_loop = time.perf_counter()
                    for i in range(20):
                        ts = time.perf_counter()
                        st_s, _ = cs.api("POST", f"/api/v1/instances/{iid}/scroll", {"delta_y": 600.0, "humanize": False})
                        if st_s != 200:
                            raise RuntimeError(f"B2 scroll failed: HTTP {st_s}")
                        st_e, er = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": f"window.__benchStep({i})"})
                        if st_e != 200:
                            raise RuntimeError(f"B2 step eval failed: HTTP {st_e}")
                        step_res = er["result"]
                        step_times.append(round((time.perf_counter() - ts) * 1000.0, 2))
                    loop_ms = round((time.perf_counter() - t_loop) * 1000.0, 2)
                b2_runs.append({
                    "nav_ms": nav_ms,
                    "loop_20x_ms": loop_ms,
                    "total_ms": round(nav_ms + loop_ms, 2),
                    "step_p50_ms": percentile(step_times, 50),
                    "step_p95_ms": percentile(step_times, 95),
                    "meta": meta,
                    "last_step": step_res,
                    "proc": ps.summary(),
                })
            finally:
                cs.destroy_instance(iid)
        out["B2"]["chromia_manager"] = {
            "runs": b2_runs,
            "summary": {
                "nav_ms": median_val([r["nav_ms"] for r in b2_runs]),
                "loop_20x_ms": median_val([r["loop_20x_ms"] for r in b2_runs]),
                "total_ms": median_val([r["total_ms"] for r in b2_runs]),
                "step_p50_ms": median_val([r["step_p50_ms"] for r in b2_runs]),
                "step_p95_ms": median_val([r["step_p95_ms"] for r in b2_runs]),
                "cpu_ms": median_val([r["proc"]["cpu_total_ms"] for r in b2_runs]),
                "peak_rss_mb": max(r["proc"]["peak_sampled_rss_mb"] for r in b2_runs),
                "peak_pss_mb": _max_pss(b2_runs),
                "meta": b2_runs[0]["meta"],
            },
        }
        if enable_profile:
            cs.emit_sanitized_profile_summary("B2")
    finally:
        cs.stop()

    # Chromia B3 (evaluate_json + native /extract)
    cs = ChromiaManagerClient(chromia_bin, max_instances=8, no_system_proxy=True, enable_profile=enable_profile)
    try:
        cs.start()
        assert cs.proc is not None
        b3_js_runs = []
        for _ in range(runs):
            iid = cs.create_instance(disable_cache=True)
            try:
                with PeakSampler(cs.proc.pid) as ps:
                    t_n = time.perf_counter()
                    st, _ = cs.api("POST", f"/api/v1/instances/{iid}/navigate", {"url": f"{base_url}/b3", "max_iterations": 2})
                    if st != 200:
                        raise RuntimeError(f"B3 navigate failed: HTTP {st}")
                    nav_ms = round((time.perf_counter() - t_n) * 1000.0, 2)
                    t_js = time.perf_counter()
                    st_j, rj = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": B3_EXTRACT_JS})
                    if st_j != 200 or len(rj.get("result", [])) != 500:
                        raise RuntimeError(f"B3 evaluate_json failed: HTTP {st_j}")
                    ex_js_ms = round((time.perf_counter() - t_js) * 1000.0, 2)
                b3_js_runs.append({"nav_ms": nav_ms, "extract_js_ms": ex_js_ms, "count": 500, "proc": ps.summary()})
            finally:
                cs.destroy_instance(iid)

        b3_nat_runs = []
        for _ in range(runs):
            iid = cs.create_instance(disable_cache=True)
            try:
                with PeakSampler(cs.proc.pid) as ps:
                    t_n = time.perf_counter()
                    st, _ = cs.api("POST", f"/api/v1/instances/{iid}/navigate", {"url": f"{base_url}/b3", "max_iterations": 2})
                    if st != 200:
                        raise RuntimeError(f"B3 native navigate failed: HTTP {st}")
                    nav_ms = round((time.perf_counter() - t_n) * 1000.0, 2)
                    t_nat = time.perf_counter()
                    st_x, rx = cs.api("POST", f"/api/v1/instances/{iid}/extract", B3_EXTRACT_SPEC)
                    if st_x != 200 or len(rx.get("items", [])) != 500:
                        raise RuntimeError(f"B3 /extract failed: HTTP {st_x}")
                    ex_nat_ms = round((time.perf_counter() - t_nat) * 1000.0, 2)
                b3_nat_runs.append({"nav_ms": nav_ms, "extract_native_ms": ex_nat_ms, "count": 500, "proc": ps.summary()})
            finally:
                cs.destroy_instance(iid)

        out["B3"]["chromia_manager"] = {
            "js_runs": b3_js_runs,
            "native_runs": b3_nat_runs,
            "summary": {
                "nav_ms": median_val([r["nav_ms"] for r in b3_js_runs]),
                "extract_js_ms": median_val([r["extract_js_ms"] for r in b3_js_runs]),
                "extract_native_ms": median_val([r["extract_native_ms"] for r in b3_nat_runs]),
                "total_js_ms": median_val([r["nav_ms"] + r["extract_js_ms"] for r in b3_js_runs]),
                "total_native_ms": median_val([r["nav_ms"] + r["extract_native_ms"] for r in b3_nat_runs]),
                "cpu_js_ms": median_val([r["proc"]["cpu_total_ms"] for r in b3_js_runs]),
                "cpu_native_ms": median_val([r["proc"]["cpu_total_ms"] for r in b3_nat_runs]),
                "peak_rss_mb": max(r["proc"]["peak_sampled_rss_mb"] for r in (b3_js_runs + b3_nat_runs)),
                "peak_pss_mb": _max_pss(b3_js_runs + b3_nat_runs),
                "count": 500,
            },
        }
    finally:
        cs.stop()

    for sub in ("B1", "B2", "B3"):
        for eng in out[sub]:
            print(f"  {sub} {eng:15s}: {out[sub][eng]['summary']}", flush=True)
    return out


# =============================================================================
# Scenario C: Real Public Web Pages (C1 / C2 / C3)
# =============================================================================

def run_scenario_c(
    mode: str,
    chromia_bin: Path,
    chrome_bin: Optional[Path],
    runs: int = 3,
    enable_profile: bool = False,
) -> Dict[str, Any]:
    print("\n=== Scenario C: Real Public Web Pages (C1 / C2 / C3) ===", flush=True)
    sites = [
        ("C1_example", "https://example.com"),
        ("C2_hn", "https://news.ycombinator.com"),
        ("C3_wikipedia_rust", "https://en.wikipedia.org/wiki/Rust_(programming_language)"),
    ]
    out: Dict[str, Any] = {}

    for key, url in sites:
        out[key] = {"url": url, "chromia_manager": {"runs": []}}
        engines = ["chromia_manager"]

        if mode == "compare-chrome" and chrome_bin is not None:
            out[key]["chrome159"] = {"runs": []}
            engines.insert(0, "chrome159")
            ch = ChromeInstance(chrome_bin)
            try:
                ch.start()
                assert ch.proc is not None
                for _ in range(runs):
                    tid, sess = ch.new_tab("about:blank")
                    try:
                        with PeakSampler(ch.proc.pid) as ps:
                            nav_ms = sess.navigate(url, timeout=45.0, disable_cache=True)
                            info = sess.eval_json(PUBLIC_META_JS)
                        gated = _looks_gated(info.get("title", ""))
                        out[key]["chrome159"]["runs"].append({
                            "wall_ms": nav_ms,
                            "gated": gated,
                            "info": info,
                            "proc": ps.summary(),
                        })
                        if gated:
                            break
                    finally:
                        ch.close_tab(tid, sess)
            finally:
                ch.stop()

        cs = ChromiaManagerClient(chromia_bin, max_instances=4, enable_profile=enable_profile)
        try:
            cs.start()
            assert cs.proc is not None
            for _ in range(runs):
                iid = cs.create_instance(disable_cache=True)
                try:
                    with PeakSampler(cs.proc.pid) as ps:
                        t_n = time.perf_counter()
                        st, nav = cs.api(
                            "POST",
                            f"/api/v1/instances/{iid}/navigate",
                            {"url": url, "max_iterations": 3, "timeout_ms": 40000},
                            timeout=50.0,
                        )
                        wall_ms = round((time.perf_counter() - t_n) * 1000.0, 2)
                        if st != 200:
                            out[key]["chromia_manager"]["runs"].append({
                                "wall_ms": wall_ms,
                                "gated": True,
                                "error": f"HTTP {st}",
                                "proc": ps.summary(),
                            })
                            break
                        _, r_m = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": PUBLIC_META_JS})
                    info = r_m.get("result") or {"title": "", "nodes": 0, "textLen": 0}
                    gated = bool(nav.get("is_challenge")) or _looks_gated(info.get("title", ""))
                    out[key]["chromia_manager"]["runs"].append({
                        "wall_ms": wall_ms,
                        "verdict": nav.get("verdict"),
                        "gated": gated,
                        "info": info,
                        "proc": ps.summary(),
                    })
                    if gated:
                        break
                finally:
                    cs.destroy_instance(iid)
        finally:
            cs.stop()

        for eng in engines:
            eruns = out[key][eng]["runs"]
            if any(r.get("gated") for r in eruns):
                out[key][eng]["summary"] = {"gated": True, "runs_collected": len(eruns)}
            else:
                out[key][eng]["summary"] = {
                    "wall_ms": median_val([r["wall_ms"] for r in eruns]),
                    "cpu_ms": median_val([r["proc"]["cpu_total_ms"] for r in eruns]),
                    "peak_rss_mb": max(r["proc"]["peak_sampled_rss_mb"] for r in eruns),
                    "peak_pss_mb": _max_pss(eruns),
                    "nodes": eruns[0]["info"]["nodes"],
                    "text_len": eruns[0]["info"]["textLen"],
                    "title": eruns[0]["info"]["title"][:60],
                }
            print(f"  {key} {eng:15s}: {out[key][eng]['summary']}", flush=True)
    return out


# =============================================================================
# Scenario D: Multi-Tab Concurrency Scaling (N = 1, 5, 10, 20)
# =============================================================================

def run_scenario_d(
    mode: str,
    chromia_bin: Path,
    chrome_bin: Optional[Path],
    base_url: str,
    enable_profile: bool = False,
) -> Dict[str, Any]:
    print("\n=== Scenario D: Multi-Tab Concurrency Scaling (N = 1, 5, 10, 20) ===", flush=True)
    ns = [1, 5, 10, 20]
    out: Dict[str, Any] = {
        "chromia_manager_tabs": {},
        "chromia_manager_instances": {},
    }

    if mode == "compare-chrome" and chrome_bin is not None:
        out["chrome159"] = {}
        for n in ns:
            ch = ChromeInstance(chrome_bin)
            try:
                ch.start()
                assert ch.proc is not None
                base_snap = snapshot_tree(ch.proc.pid)
                created: List[Tuple[str, CdpSession]] = []
                urls = [f"{base_url}/tab_mix?id={i}" for i in range(n)]
                lock = threading.Lock()

                def open_and_nav_chrome(u: str) -> int:
                    with lock:
                        tid, sess = ch.new_tab("about:blank")
                        created.append((tid, sess))
                    sess.navigate(u, timeout=45.0, disable_cache=True)
                    return int(sess.eval_json("document.querySelectorAll('*').length"))

                with PeakSampler(ch.proc.pid) as ps:
                    t0 = time.perf_counter()
                    with concurrent.futures.ThreadPoolExecutor(max_workers=n) as ex:
                        node_counts = list(ex.map(open_and_nav_chrome, urls))
                    wall_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                    time.sleep(0.3)
                    steady = snapshot_tree(ch.proc.pid)
                ps_sum = ps.summary()
                out["chrome159"][str(n)] = {
                    "n": n,
                    "wall_ms": wall_ms,
                    "pages_per_sec": round(n / max(0.001, wall_ms / 1000.0), 2),
                    "total_nodes": sum(node_counts),
                    "base_rss_mb": base_snap["rss_mb"],
                    "steady_rss_mb": steady["rss_mb"],
                    "steady_pss_mb": steady["pss_mb"],
                    "peak_rss_mb": ps_sum["peak_sampled_rss_mb"],
                    "peak_pss_mb": ps_sum["peak_sampled_pss_mb"],
                    "delta_rss_per_tab_mb": round(max(0.0, steady["rss_mb"] - base_snap["rss_mb"]) / n, 2),
                    "proc_count": steady["proc_count"],
                    "thread_count": steady["thread_count"],
                    "cpu_total_ms": ps_sum["cpu_total_ms"],
                }
                print(f"  D chrome159           N={n:2d}: {out['chrome159'][str(n)]}", flush=True)
                for tid, sess in created:
                    ch.close_tab(tid, sess)
            finally:
                ch.stop()

    # Chromia Manager Multi-Tab (1 instance, N open tabs)
    for n in ns:
        cs = ChromiaManagerClient(chromia_bin, max_instances=4, no_system_proxy=True, enable_profile=enable_profile)
        try:
            cs.start()
            assert cs.proc is not None
            iid = cs.create_instance(disable_cache=True)
            base_snap = snapshot_tree(cs.proc.pid)
            urls = [f"{base_url}/tab_mix?id={i}" for i in range(n)]

            def open_and_nav_tab(idx_u: Tuple[int, str]) -> int:
                idx, u = idx_u
                if idx == 0:
                    st, _ = cs.api("POST", f"/api/v1/instances/{iid}/navigate", {"url": u, "max_iterations": 2}, timeout=120.0)
                    if st != 200:
                        raise RuntimeError(f"D tab0 navigate failed: HTTP {st}")
                    st2, r2 = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": "document.querySelectorAll('*').length"}, timeout=120.0)
                    if st2 != 200:
                        raise RuntimeError(f"D tab0 eval failed: HTTP {st2}")
                    return int(r2["result"])
                st, tr = cs.api("POST", f"/api/v1/instances/{iid}/tabs", {"url": u, "activate": False, "max_iterations": 2}, timeout=120.0)
                if st not in (200, 201):
                    raise RuntimeError(f"D create_tab failed: HTTP {st}")
                tid = tr["tab"]["id"] if isinstance(tr.get("tab"), dict) else tr.get("id") or tr.get("tab_id")
                st2, r2 = cs.api("POST", f"/api/v1/instances/{iid}/tabs/{tid}/evaluate_json", {"script": "document.querySelectorAll('*').length"}, timeout=120.0)
                if st2 != 200:
                    raise RuntimeError(f"D tab eval failed: HTTP {st2}")
                return int(r2["result"])

            with PeakSampler(cs.proc.pid) as ps:
                t0 = time.perf_counter()
                with concurrent.futures.ThreadPoolExecutor(max_workers=n) as ex:
                    node_counts = list(ex.map(open_and_nav_tab, enumerate(urls)))
                wall_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                time.sleep(0.3)
                steady = snapshot_tree(cs.proc.pid)
            ps_sum = ps.summary()
            out["chromia_manager_tabs"][str(n)] = {
                "n": n,
                "wall_ms": wall_ms,
                "pages_per_sec": round(n / max(0.001, wall_ms / 1000.0), 2),
                "total_nodes": sum(node_counts),
                "base_rss_mb": base_snap["rss_mb"],
                "steady_rss_mb": steady["rss_mb"],
                "steady_pss_mb": steady["pss_mb"],
                "peak_rss_mb": ps_sum["peak_sampled_rss_mb"],
                "peak_pss_mb": ps_sum["peak_sampled_pss_mb"],
                "delta_rss_per_tab_mb": round(max(0.0, steady["rss_mb"] - base_snap["rss_mb"]) / n, 2),
                "proc_count": steady["proc_count"],
                "thread_count": steady["thread_count"],
                "cpu_total_ms": ps_sum["cpu_total_ms"],
            }
            print(f"  D chromia_manager_tabs N={n:2d}: {out['chromia_manager_tabs'][str(n)]}", flush=True)
            cs.destroy_instance(iid)
        finally:
            cs.stop()

    # Chromia Manager Multi-Instance (N isolated V8 instances in 1 manager process)
    for n in ns:
        cs = ChromiaManagerClient(
            chromia_bin,
            max_instances=max(24, n + 4),
            no_system_proxy=True,
            enable_profile=enable_profile,
        )
        try:
            cs.start()
            assert cs.proc is not None
            base_snap = snapshot_tree(cs.proc.pid)
            urls = [f"{base_url}/tab_mix?id={i}" for i in range(n)]
            iids: List[str] = []
            lock = threading.Lock()

            def open_and_nav_inst(u: str) -> int:
                iid = cs.create_instance(disable_cache=True)
                with lock:
                    iids.append(iid)
                st, _ = cs.api("POST", f"/api/v1/instances/{iid}/navigate", {"url": u, "max_iterations": 2})
                if st != 200:
                    raise RuntimeError(f"D inst navigate failed: HTTP {st}")
                st2, r2 = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": "document.querySelectorAll('*').length"})
                if st2 != 200:
                    raise RuntimeError(f"D inst eval failed: HTTP {st2}")
                return int(r2["result"])

            with PeakSampler(cs.proc.pid) as ps:
                t0 = time.perf_counter()
                with concurrent.futures.ThreadPoolExecutor(max_workers=n) as ex:
                    node_counts = list(ex.map(open_and_nav_inst, urls))
                wall_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                time.sleep(0.3)
                steady = snapshot_tree(cs.proc.pid)
            ps_sum = ps.summary()
            out["chromia_manager_instances"][str(n)] = {
                "n": n,
                "wall_ms": wall_ms,
                "pages_per_sec": round(n / max(0.001, wall_ms / 1000.0), 2),
                "total_nodes": sum(node_counts),
                "base_rss_mb": base_snap["rss_mb"],
                "steady_rss_mb": steady["rss_mb"],
                "steady_pss_mb": steady["pss_mb"],
                "peak_rss_mb": ps_sum["peak_sampled_rss_mb"],
                "peak_pss_mb": ps_sum["peak_sampled_pss_mb"],
                "delta_rss_per_tab_mb": round(max(0.0, steady["rss_mb"] - base_snap["rss_mb"]) / n, 2),
                "proc_count": steady["proc_count"],
                "thread_count": steady["thread_count"],
                "cpu_total_ms": ps_sum["cpu_total_ms"],
            }
            print(f"  D chromia_manager_inst N={n:2d}: {out['chromia_manager_instances'][str(n)]}", flush=True)
            for iid in iids:
                cs.destroy_instance(iid)
        finally:
            cs.stop()

    return out
