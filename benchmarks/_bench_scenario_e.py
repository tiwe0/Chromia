"""Optional Scenario E: Live Authenticated SPA Benchmark (``--x-profile``).

Strict privacy & isolation contract:
  - Runs ONLY when the user explicitly supplies ``--x-profile <dir>`` (never
    hardcodes any user path).
  - Copies the source profile directory into an isolated ``tempfile.mkdtemp()``
    under an anonymized internal profile ID (``bench-profile``) so the source
    directory name is never written to logs or JSON outputs.
  - Always removes the temporary copy in ``finally:`` and via ``CLEANUP``.
  - Records strictly numeric/structural metrics and ``/proc`` resource stats:
    zero cookies, tokens, handles, emails, tweet text, or status URLs.
"""

from __future__ import annotations

import json
import shutil
import time
from pathlib import Path
from typing import Any, Dict, List, Optional

from _bench_clients import ChromeInstance, ChromiaManagerClient
from _bench_proc import CLEANUP, PeakSampler, median_val

_X_METRICS_JS = """(() => {
    const articles = document.querySelectorAll('article');
    const statusSet = new Set();
    for (const a of document.querySelectorAll('article a[href*="/status/"]')) {
        const m = (a.getAttribute('href') || '').match(/\\/status\\/(\\d+)/);
        if (m) statusSet.add(m[1]);
    }
    return {
        is_home: location.pathname.startsWith('/home'),
        is_login: location.pathname.includes('/login') || location.pathname.includes('/i/flow'),
        dom_nodes: document.querySelectorAll('*').length,
        article_count: articles.length,
        unique_status_count: statusSet.size,
        tab_count: document.querySelectorAll('[role="tab"]').length,
        scroll_y: Math.round(window.scrollY || 0),
        max_scroll_y: Math.max(0, Math.round((document.documentElement.scrollHeight || 0) - window.innerHeight)),
    };
})()"""

_MUT_GBCR_JS = """(() => {
    const host = document.querySelector('main') || document.body;
    const el = document.createElement('div');
    el.setAttribute('data-bench-probe', '1');
    el.style.cssText = 'height:12px;width:100px;';
    const t0 = performance.now();
    host.appendChild(el);
    const r = el.getBoundingClientRect();
    const dt = performance.now() - t0;
    el.remove();
    return { js_ms: Number(dt.toFixed(3)), height: Math.round(r.height), dom_nodes: document.querySelectorAll('*').length };
})()"""

_INTERNAL_PROFILE_ID = "bench-profile"


def _run_e_chrome(chrome_bin: Path, raw_cookies: List[Dict[str, Any]]) -> Dict[str, Any]:
    ch = ChromeInstance(chrome_bin)
    try:
        ch.start()
        assert ch.proc is not None
        tid, sess = ch.new_tab("about:blank")
        try:
            sess.call("Network.enable", {})
            sess.call("Network.setCacheDisabled", {"cacheDisabled": True})
            sess.call(
                "Emulation.setUserAgentOverride",
                {
                    "userAgent": (
                        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 "
                        "(KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36"
                    )
                },
            )
            injected_ok = 0
            for ck in raw_cookies:
                dom = str(ck.get("domain", "")).lstrip(".")
                if not dom:
                    continue
                params: Dict[str, Any] = {
                    "name": ck["name"],
                    "value": ck["value"],
                    "url": f"https://{dom}/",
                    "path": ck.get("path") or "/",
                    "secure": bool(ck.get("secure", False)),
                    "httpOnly": bool(ck.get("http_only", False)),
                }
                if not bool(ck.get("host_only", False)):
                    params["domain"] = f".{dom}"
                exp = ck.get("expires")
                if isinstance(exp, (int, float)) and exp > 0:
                    params["expires"] = float(exp)
                ss = str(ck.get("same_site") or "")
                if ss in ("Lax", "Strict", "None"):
                    params["sameSite"] = ss
                if sess.call("Network.setCookie", params).get("success"):
                    injected_ok += 1

            with PeakSampler(ch.proc.pid) as ps_nav:
                t0 = time.perf_counter()
                sess.clear_events()
                nav = sess.call("Page.navigate", {"url": "https://x.com/home"}, timeout=45.0)
                if nav.get("errorText"):
                    return {
                        "status": "nav_error",
                        "error": str(nav["errorText"])[:120],
                        "cookies_injected": injected_ok,
                    }
                hydrated: Dict[str, Any] = {}
                deadline = time.perf_counter() + 40.0
                while time.perf_counter() < deadline:
                    try:
                        m = sess.eval_json(_X_METRICS_JS, timeout=10.0)
                        if isinstance(m, dict):
                            hydrated = m
                            if m.get("is_login") or (m.get("article_count", 0) > 0 and m.get("tab_count", 0) > 0):
                                break
                    except Exception:
                        pass
                    time.sleep(0.15)
                nav_wall_ms = round((time.perf_counter() - t0) * 1000.0, 2)
            nav_proc = ps_nav.summary()

            if hydrated.get("is_login") or hydrated.get("article_count", 0) == 0:
                return {
                    "status": "auth_or_hydration_failed",
                    "cookies_injected": injected_ok,
                    "nav_wall_ms": nav_wall_ms,
                    "metrics": hydrated,
                    "proc": nav_proc,
                }

            before_s1 = hydrated["scroll_y"]
            with PeakSampler(ch.proc.pid) as ps_single:
                t_s = time.perf_counter()
                sess.call(
                    "Input.dispatchMouseEvent",
                    {"type": "mouseWheel", "x": 756, "y": 420, "deltaX": 0, "deltaY": 700},
                )
                after_s1 = hydrated
                dl = time.perf_counter() + 0.35
                while time.perf_counter() < dl:
                    after_s1 = sess.eval_json(_X_METRICS_JS)
                    if after_s1["scroll_y"] >= before_s1 + 200:
                        break
                    time.sleep(0.015)
                single_wall_ms = round((time.perf_counter() - t_s) * 1000.0, 2)
            single_proc = ps_single.summary()

            paced_scrolls = []
            for s_idx in range(2):
                pre = sess.eval_json(_X_METRICS_JS)
                with PeakSampler(ch.proc.pid) as ps_sc:
                    t_a = time.perf_counter()
                    for tick in range(12):
                        sess.call(
                            "Input.dispatchMouseEvent",
                            {"type": "mouseWheel", "x": 756, "y": 420, "deltaX": 0, "deltaY": 75},
                        )
                        if tick < 11:
                            time.sleep(0.04)
                    action_ms = round((time.perf_counter() - t_a) * 1000.0, 2)
                    time.sleep(0.4)
                    post = sess.eval_json(_X_METRICS_JS)
                    total_ms = round((time.perf_counter() - t_a) * 1000.0, 2)
                paced_scrolls.append({
                    "scroll_num": s_idx + 1,
                    "action_ms": action_ms,
                    "total_with_pause_ms": total_ms,
                    "scroll_y_delta": post["scroll_y"] - pre["scroll_y"],
                    "dom_nodes_after": post["dom_nodes"],
                    "articles_after": post["article_count"],
                    "proc": ps_sc.summary(),
                })

            probe_runs = []
            for _ in range(5):
                with PeakSampler(ch.proc.pid) as ps_pr:
                    tp = time.perf_counter()
                    pr = sess.eval_json(_MUT_GBCR_JS)
                    rpc_ms = round((time.perf_counter() - tp) * 1000.0, 2)
                probe_runs.append({
                    "js_ms": pr["js_ms"],
                    "rpc_ms": rpc_ms,
                    "dom_nodes": pr["dom_nodes"],
                    "height": pr["height"],
                    "cpu_ms": ps_pr.summary()["cpu_total_ms"],
                })

            return {
                "status": "ok",
                "cookies_injected": injected_ok,
                "navigate_hydrate": {"wall_ms": nav_wall_ms, "metrics": hydrated, "proc": nav_proc},
                "single_scroll_700": {
                    "wall_ms": single_wall_ms,
                    "scroll_y_delta": after_s1["scroll_y"] - before_s1,
                    "proc": single_proc,
                },
                "paced_scrolls_900": paced_scrolls,
                "mut_gbcr_probe": {
                    "runs": probe_runs,
                    "median_js_ms": median_val([r["js_ms"] for r in probe_runs]),
                    "median_rpc_ms": median_val([r["rpc_ms"] for r in probe_runs]),
                    "dom_nodes": probe_runs[-1]["dom_nodes"],
                },
            }
        finally:
            ch.close_tab(tid, sess)
    finally:
        ch.stop()


def run_scenario_e(
    mode: str,
    chromia_bin: Path,
    chrome_bin: Optional[Path],
    x_profile_path: Path,
    enable_profile: bool = False,
) -> Dict[str, Any]:
    """Run live ``x.com/home`` benchmark against an ephemeral copy of ``x_profile_path``."""
    print("\n=== Scenario E: Live Authenticated SPA (ephemeral profile copy) ===", flush=True)
    cookies_file = x_profile_path / "cookies.json"
    if not cookies_file.is_file():
        raise RuntimeError(
            "Invalid --x-profile directory: expected a profile directory containing cookies.json"
        )

    tmp_root = CLEANUP.make_temp_dir(prefix="chromia_bench_xprof_")
    tmp_profiles = tmp_root / "profiles"
    tmp_prof_dir = tmp_profiles / _INTERNAL_PROFILE_ID
    out: Dict[str, Any] = {}
    try:
        shutil.copytree(x_profile_path, tmp_prof_dir)
        raw_cookies = json.loads((tmp_prof_dir / "cookies.json").read_text(encoding="utf-8"))

        if mode == "compare-chrome" and chrome_bin is not None:
            out["chrome159"] = _run_e_chrome(chrome_bin, raw_cookies)

        cs = ChromiaManagerClient(
            chromia_bin,
            max_instances=4,
            data_dir=tmp_profiles,
            nav_timeout_ms=60000,
            enable_profile=enable_profile,
        )
        try:
            cs.start()
            assert cs.proc is not None
            iid = cs.create_instance(disable_cache=True, profile_id=_INTERNAL_PROFILE_ID)
            try:
                with PeakSampler(cs.proc.pid) as ps_nav:
                    t0 = time.perf_counter()
                    st, nav = cs.api(
                        "POST",
                        f"/api/v1/instances/{iid}/navigate",
                        {
                            "url": "https://x.com/home",
                            "max_iterations": 4,
                            "timeout_ms": 45000,
                            "wait_for_selector": "article",
                        },
                        timeout=60.0,
                    )
                    if st != 200:
                        raise RuntimeError(f"Scenario E navigate failed: HTTP {st}")
                    hydrated: Dict[str, Any] = {}
                    deadline = time.perf_counter() + 20.0
                    while time.perf_counter() < deadline:
                        st_m, rm = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": _X_METRICS_JS}, timeout=20.0)
                        if st_m == 200 and isinstance(rm.get("result"), dict):
                            hydrated = rm["result"]
                            if hydrated.get("is_login") or (hydrated.get("article_count", 0) > 0 and hydrated.get("tab_count", 0) > 0):
                                break
                        time.sleep(0.15)
                    nav_wall_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                nav_proc = ps_nav.summary()

                if hydrated.get("is_login") or hydrated.get("article_count", 0) == 0:
                    out["chromia_manager"] = {
                        "status": "auth_or_hydration_failed",
                        "nav_wall_ms": nav_wall_ms,
                        "verdict": nav.get("verdict"),
                        "metrics": hydrated,
                        "proc": nav_proc,
                    }
                else:
                    before_s1 = hydrated["scroll_y"]
                    with PeakSampler(cs.proc.pid) as ps_single:
                        t_s = time.perf_counter()
                        st_sc, sc_res = cs.api(
                            "POST",
                            f"/api/v1/instances/{iid}/scroll",
                            {"delta_y": 700.0, "humanize": False},
                            timeout=30.0,
                        )
                        if st_sc != 200:
                            raise RuntimeError(f"Scenario E single scroll failed: HTTP {st_sc}")
                        single_wall_ms = round((time.perf_counter() - t_s) * 1000.0, 2)
                        _, rm1 = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": _X_METRICS_JS}, timeout=20.0)
                        after_s1 = rm1["result"]
                    single_proc = ps_single.summary()

                    paced_scrolls = []
                    for s_idx in range(2):
                        _, rm_pre = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": _X_METRICS_JS}, timeout=20.0)
                        pre = rm_pre["result"]
                        with PeakSampler(cs.proc.pid) as ps_sc:
                            t_a = time.perf_counter()
                            st_p, sp_res = cs.api(
                                "POST",
                                f"/api/v1/instances/{iid}/scroll",
                                {"delta_y": 900.0, "humanize": True},
                                timeout=30.0,
                            )
                            if st_p != 200:
                                raise RuntimeError(f"Scenario E paced scroll failed: HTTP {st_p}")
                            action_ms = round((time.perf_counter() - t_a) * 1000.0, 2)
                            time.sleep(0.4)
                            _, rm_post = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": _X_METRICS_JS}, timeout=20.0)
                            post = rm_post["result"]
                            total_ms = round((time.perf_counter() - t_a) * 1000.0, 2)
                        paced_scrolls.append({
                            "scroll_num": s_idx + 1,
                            "action_ms": action_ms,
                            "engine_steps": sp_res.get("steps"),
                            "engine_duration_ms": sp_res.get("duration_ms"),
                            "total_with_pause_ms": total_ms,
                            "scroll_y_delta": post["scroll_y"] - pre["scroll_y"],
                            "dom_nodes_after": post["dom_nodes"],
                            "articles_after": post["article_count"],
                            "proc": ps_sc.summary(),
                        })

                    probe_runs = []
                    for _ in range(5):
                        with PeakSampler(cs.proc.pid) as ps_pr:
                            tp = time.perf_counter()
                            st_pr, r_pr = cs.api("POST", f"/api/v1/instances/{iid}/evaluate_json", {"script": _MUT_GBCR_JS}, timeout=20.0)
                            if st_pr != 200:
                                raise RuntimeError(f"Scenario E gBCR probe failed: HTTP {st_pr}")
                            rpc_ms = round((time.perf_counter() - tp) * 1000.0, 2)
                            pr = r_pr["result"]
                        probe_runs.append({
                            "js_ms": pr["js_ms"],
                            "rpc_ms": rpc_ms,
                            "dom_nodes": pr["dom_nodes"],
                            "height": pr["height"],
                            "cpu_ms": ps_pr.summary()["cpu_total_ms"],
                        })

                    out["chromia_manager"] = {
                        "status": "ok",
                        "verdict": nav.get("verdict"),
                        "navigate_hydrate": {"wall_ms": nav_wall_ms, "metrics": hydrated, "proc": nav_proc},
                        "single_scroll_700": {
                            "wall_ms": single_wall_ms,
                            "engine_steps": sc_res.get("steps"),
                            "scroll_y_delta": after_s1["scroll_y"] - before_s1,
                            "proc": single_proc,
                        },
                        "paced_scrolls_900": paced_scrolls,
                        "mut_gbcr_probe": {
                            "runs": probe_runs,
                            "median_js_ms": median_val([r["js_ms"] for r in probe_runs]),
                            "median_rpc_ms": median_val([r["rpc_ms"] for r in probe_runs]),
                            "dom_nodes": probe_runs[-1]["dom_nodes"],
                        },
                    }
            finally:
                cs.destroy_instance(iid)
        finally:
            cs.stop()

        for eng, payload in out.items():
            if payload.get("status") == "ok":
                print(
                    f"  E {eng:15s}: nav={payload['navigate_hydrate']['wall_ms']}ms "
                    f"pss={payload['navigate_hydrate']['proc']['peak_sampled_pss_mb']}MB "
                    f"s700={payload['single_scroll_700']['wall_ms']}ms "
                    f"s900=[{payload['paced_scrolls_900'][0]['action_ms']},{payload['paced_scrolls_900'][1]['action_ms']}]ms "
                    f"gbcr_js={payload['mut_gbcr_probe']['median_js_ms']}ms "
                    f"gbcr_rpc={payload['mut_gbcr_probe']['median_rpc_ms']}ms",
                    flush=True,
                )
            else:
                print(f"  E {eng:15s}: status={payload.get('status')}", flush=True)
        return out
    finally:
        CLEANUP.remove_temp_dir(tmp_root)
