"""Baseline comparison, Markdown delta tables, and regression gate checks."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Tuple


@dataclass(frozen=True)
class MetricSpec:
    key: str
    label: str
    unit: str
    higher_is_better: bool = False
    is_wan: bool = False


METRIC_SPECS: List[MetricSpec] = [
    # Scenario A
    MetricSpec("A.launch_ready_ms", "A: Launch Ready", "ms"),
    MetricSpec("A.cold_to_first_page_ms", "A: Cold -> 1st Page", "ms"),
    MetricSpec("A.idle_pss_mb", "A: Idle PSS", "MB"),
    MetricSpec("A.startup_cpu_ms", "A: Startup CPU", "ms"),
    # Scenario B1
    MetricSpec("B1.nav_ms", "B1: Static Nav", "ms"),
    MetricSpec("B1.extract_ms", "B1: Extract", "ms"),
    MetricSpec("B1.peak_pss_mb", "B1: Peak PSS", "MB"),
    # Scenario B2
    MetricSpec("B2.nav_ms", "B2: Heavy SPA Nav", "ms"),
    MetricSpec("B2.loop_20x_ms", "B2: 20x Scroll+Mut+gBCR", "ms"),
    MetricSpec("B2.total_ms", "B2: Total (Nav+20x)", "ms"),
    MetricSpec("B2.step_p50_ms", "B2: Step p50", "ms"),
    MetricSpec("B2.step_p95_ms", "B2: Step p95", "ms"),
    MetricSpec("B2.cpu_ms", "B2: CPU", "ms"),
    MetricSpec("B2.peak_pss_mb", "B2: Peak PSS", "MB"),
    # Scenario B3
    MetricSpec("B3.nav_ms", "B3: 500-Card Nav", "ms"),
    MetricSpec("B3.extract_js_ms", "B3: Extract (JS)", "ms"),
    MetricSpec("B3.extract_native_ms", "B3: Extract (Native)", "ms"),
    MetricSpec("B3.peak_pss_mb", "B3: Peak PSS", "MB"),
    # Scenario C (WAN)
    MetricSpec("C1.wall_ms", "C1: example.com Wall (WAN)", "ms", is_wan=True),
    MetricSpec("C2.wall_ms", "C2: HN Wall (WAN)", "ms", is_wan=True),
    MetricSpec("C3.wall_ms", "C3: Wikipedia Rust Wall (WAN)", "ms", is_wan=True),
    MetricSpec("C3.cpu_ms", "C3: Wikipedia Rust CPU", "ms", is_wan=True),
    MetricSpec("C3.peak_pss_mb", "C3: Wikipedia Rust Peak PSS", "MB", is_wan=True),
    # Scenario D
    MetricSpec("D.tabs_N10.wall_ms", "D: 10 Tabs Wall", "ms"),
    MetricSpec("D.tabs_N10.pages_per_sec", "D: 10 Tabs Throughput", "p/s", higher_is_better=True),
    MetricSpec("D.tabs_N10.peak_pss_mb", "D: 10 Tabs Peak PSS", "MB"),
    MetricSpec("D.tabs_N20.wall_ms", "D: 20 Tabs Wall", "ms"),
    MetricSpec("D.tabs_N20.pages_per_sec", "D: 20 Tabs Throughput", "p/s", higher_is_better=True),
    MetricSpec("D.tabs_N20.peak_pss_mb", "D: 20 Tabs Peak PSS", "MB"),
    MetricSpec("D.insts_N20.wall_ms", "D: 20 Instances Wall", "ms"),
    MetricSpec("D.insts_N20.pages_per_sec", "D: 20 Instances Throughput", "p/s", higher_is_better=True),
    MetricSpec("D.insts_N20.peak_pss_mb", "D: 20 Instances Peak PSS", "MB"),
    # Scenario E (WAN / live SPA)
    MetricSpec("E.nav_wall_ms", "E: Live SPA Nav Wall (WAN)", "ms", is_wan=True),
    MetricSpec("E.nav_pss_mb", "E: Live SPA Nav PSS", "MB", is_wan=True),
    MetricSpec("E.single_scroll_700_ms", "E: Single Scroll 700px", "ms", is_wan=True),
    MetricSpec("E.paced_scroll_1_ms", "E: Paced Scroll #1 (900px)", "ms", is_wan=True),
    MetricSpec("E.paced_scroll_2_ms", "E: Paced Scroll #2 (900px)", "ms", is_wan=True),
    MetricSpec("E.mut_gbcr_js_ms", "E: 1 DOM Mut + gBCR (JS)", "ms", is_wan=True),
    MetricSpec("E.mut_gbcr_rpc_ms", "E: 1 DOM Mut + gBCR (RPC)", "ms", is_wan=True),
]


def _get(obj: Any, *keys: str) -> Optional[float]:
    cur = obj
    for k in keys:
        if not isinstance(cur, dict) or k not in cur:
            return None
        cur = cur[k]
    if isinstance(cur, (int, float)) and not isinstance(cur, bool):
        return float(cur)
    return None


def _chromia_section(container: Dict[str, Any], kind: str = "") -> Dict[str, Any]:
    """Return the Chromia section from a result dict, falling back to legacy pre-rename baseline keys."""
    suffix = f"_{kind}" if kind else ""
    primary = container.get(f"chromia_manager{suffix}")
    if isinstance(primary, dict):
        return primary
    # Backward compatibility for historical baseline_v0.3.3.json snapshots.
    legacy = container.get(f"chromia_server{suffix}")
    return legacy if isinstance(legacy, dict) else {}


def extract_chromia_metrics(results: Dict[str, Any]) -> Dict[str, float]:
    """Flatten ``chromia_manager`` (or legacy baseline) metrics from a benchmark result dict."""
    m: Dict[str, Optional[float]] = {}

    a = _chromia_section(results.get("scenario_a_cold_start", {})).get("summary", {})
    m["A.launch_ready_ms"] = _get(a, "launch_ready_ms")
    m["A.cold_to_first_page_ms"] = _get(a, "cold_to_first_page_ms")
    m["A.idle_pss_mb"] = _get(a, "idle_pss_mb")
    m["A.startup_cpu_ms"] = _get(a, "startup_cpu_ms")

    b = results.get("scenario_b_local_http", {})
    b1 = _chromia_section(b.get("B1", {})).get("summary", {})
    m["B1.nav_ms"] = _get(b1, "nav_ms")
    m["B1.extract_ms"] = _get(b1, "extract_ms")
    m["B1.peak_pss_mb"] = _get(b1, "peak_pss_mb")

    b2 = _chromia_section(b.get("B2", {})).get("summary", {})
    m["B2.nav_ms"] = _get(b2, "nav_ms")
    m["B2.loop_20x_ms"] = _get(b2, "loop_20x_ms")
    m["B2.total_ms"] = _get(b2, "total_ms")
    m["B2.step_p50_ms"] = _get(b2, "step_p50_ms")
    m["B2.step_p95_ms"] = _get(b2, "step_p95_ms")
    m["B2.cpu_ms"] = _get(b2, "cpu_ms")
    m["B2.peak_pss_mb"] = _get(b2, "peak_pss_mb")

    b3 = _chromia_section(b.get("B3", {})).get("summary", {})
    m["B3.nav_ms"] = _get(b3, "nav_ms")
    m["B3.extract_js_ms"] = _get(b3, "extract_js_ms")
    m["B3.extract_native_ms"] = _get(b3, "extract_native_ms")
    m["B3.peak_pss_mb"] = _get(b3, "peak_pss_mb")

    c = results.get("scenario_c_public_web", {})
    c1 = _chromia_section(c.get("C1_example", {})).get("summary", {})
    c2 = _chromia_section(c.get("C2_hn", {})).get("summary", {})
    c3 = _chromia_section(c.get("C3_wikipedia_rust", {})).get("summary", {})
    m["C1.wall_ms"] = _get(c1, "wall_ms")
    m["C2.wall_ms"] = _get(c2, "wall_ms")
    m["C3.wall_ms"] = _get(c3, "wall_ms")
    m["C3.cpu_ms"] = _get(c3, "cpu_ms")
    m["C3.peak_pss_mb"] = _get(c3, "peak_pss_mb")

    d = results.get("scenario_d_multitab", {})
    dt10 = _chromia_section(d, "tabs").get("10", {})
    dt20 = _chromia_section(d, "tabs").get("20", {})
    di20 = _chromia_section(d, "instances").get("20", {})
    m["D.tabs_N10.wall_ms"] = _get(dt10, "wall_ms")
    m["D.tabs_N10.pages_per_sec"] = _get(dt10, "pages_per_sec")
    m["D.tabs_N10.peak_pss_mb"] = _get(dt10, "peak_pss_mb")
    m["D.tabs_N20.wall_ms"] = _get(dt20, "wall_ms")
    m["D.tabs_N20.pages_per_sec"] = _get(dt20, "pages_per_sec")
    m["D.tabs_N20.peak_pss_mb"] = _get(dt20, "peak_pss_mb")
    m["D.insts_N20.wall_ms"] = _get(di20, "wall_ms")
    m["D.insts_N20.pages_per_sec"] = _get(di20, "pages_per_sec")
    m["D.insts_N20.peak_pss_mb"] = _get(di20, "peak_pss_mb")

    e = _chromia_section(results.get("scenario_e_x_home", {}))
    if e.get("status") == "ok":
        m["E.nav_wall_ms"] = _get(e, "navigate_hydrate", "wall_ms")
        m["E.nav_pss_mb"] = _get(e, "navigate_hydrate", "proc", "peak_sampled_pss_mb")
        m["E.single_scroll_700_ms"] = _get(e, "single_scroll_700", "wall_ms")
        paced = e.get("paced_scrolls_900") or []
        if len(paced) >= 1:
            m["E.paced_scroll_1_ms"] = _get(paced[0], "action_ms")
        if len(paced) >= 2:
            m["E.paced_scroll_2_ms"] = _get(paced[1], "action_ms")
        m["E.mut_gbcr_js_ms"] = _get(e, "mut_gbcr_probe", "median_js_ms")
        m["E.mut_gbcr_rpc_ms"] = _get(e, "mut_gbcr_probe", "median_rpc_ms")

    return {k: v for k, v in m.items() if v is not None}


def compare_against_baseline(
    current: Dict[str, Any],
    baseline: Dict[str, Any],
    regression_threshold_pct: float = 10.0,
) -> Tuple[str, List[Dict[str, Any]]]:
    """Build a Markdown delta table and return ``(markdown, regressions)``.

    A metric is flagged as a regression when it worsens by strictly more than
    ``regression_threshold_pct`` percent (and by at least ``0.5`` units to
    avoid sub-millisecond timer noise on <1 ms metrics).
    """
    cur_map = extract_chromia_metrics(current)
    base_map = extract_chromia_metrics(baseline)

    lines: List[str] = [
        "| Metric | Baseline | Current | Delta | Speedup | Status |",
        "|---|---:|---:|---:|---:|---|",
    ]
    regressions: List[Dict[str, Any]] = []
    compared = 0

    for spec in METRIC_SPECS:
        if spec.key not in cur_map or spec.key not in base_map:
            continue
        b_val = base_map[spec.key]
        c_val = cur_map[spec.key]
        if b_val == 0.0:
            continue
        compared += 1

        raw_delta_pct = ((c_val - b_val) / b_val) * 100.0
        if spec.higher_is_better:
            # Higher throughput is better: regression when c_val drops below b_val.
            worse_pct = ((b_val - c_val) / b_val) * 100.0
            speedup = c_val / b_val
        else:
            # Lower latency/memory is better: regression when c_val rises above b_val.
            worse_pct = raw_delta_pct
            speedup = b_val / c_val if c_val > 0 else float("inf")

        abs_diff = abs(c_val - b_val)
        if worse_pct > regression_threshold_pct and abs_diff >= 0.5:
            status = f"REGRESSION (+{worse_pct:.1f}%)"
            regressions.append({
                "key": spec.key,
                "label": spec.label,
                "baseline": b_val,
                "current": c_val,
                "worse_pct": round(worse_pct, 2),
                "is_wan": spec.is_wan,
            })
        elif worse_pct <= -5.0 and abs_diff >= 0.5:
            status = "FASTER"
        else:
            status = "OK"

        delta_str = f"{raw_delta_pct:+.1f}%"
        speedup_str = f"{speedup:.2f}x"
        lines.append(
            f"| {spec.label} | {b_val:.2f} {spec.unit} | {c_val:.2f} {spec.unit} "
            f"| {delta_str} | {speedup_str} | {status} |"
        )

    if compared == 0:
        lines.append("| *(no overlapping metrics between baseline and current run)* | - | - | - | - | - |")

    return "\n".join(lines), regressions


def render_chrome_comparison(results: Dict[str, Any]) -> Optional[str]:
    """Render a concise Chrome vs Chromia Markdown summary when compare-chrome ran."""
    rows: List[str] = []

    a = results.get("scenario_a_cold_start", {})
    a_cm = _chromia_section(a)
    if "chrome159" in a and "summary" in a_cm:
        ca, xa = a["chrome159"]["summary"], a_cm["summary"]
        rows.append(
            f"| A: Cold -> 1st Page | {ca['cold_to_first_page_ms']:.2f} ms | {xa['cold_to_first_page_ms']:.2f} ms "
            f"| {ca['cold_to_first_page_ms'] / max(0.01, xa['cold_to_first_page_ms']):.2f}x |"
        )
        if ca.get("idle_pss_mb") and xa.get("idle_pss_mb"):
            rows.append(
                f"| A: Idle PSS | {ca['idle_pss_mb']:.2f} MB | {xa['idle_pss_mb']:.2f} MB "
                f"| {ca['idle_pss_mb'] / max(0.01, xa['idle_pss_mb']):.2f}x |"
            )

    b2 = results.get("scenario_b_local_http", {}).get("B2", {})
    b2_cm = _chromia_section(b2)
    if "chrome159" in b2 and "summary" in b2_cm:
        cb, xb = b2["chrome159"]["summary"], b2_cm["summary"]
        rows.append(
            f"| B2: Total (Nav+20x) | {cb['total_ms']:.2f} ms | {xb['total_ms']:.2f} ms "
            f"| {cb['total_ms'] / max(0.01, xb['total_ms']):.2f}x |"
        )

    d = results.get("scenario_d_multitab", {})
    d_tabs = _chromia_section(d, "tabs")
    if "chrome159" in d and "20" in d["chrome159"] and "20" in d_tabs:
        cd, xd = d["chrome159"]["20"], d_tabs["20"]
        rows.append(
            f"| D: 20 Tabs Wall | {cd['wall_ms']:.2f} ms | {xd['wall_ms']:.2f} ms "
            f"| {cd['wall_ms'] / max(0.01, xd['wall_ms']):.2f}x |"
        )
        if cd.get("peak_pss_mb") and xd.get("peak_pss_mb"):
            rows.append(
                f"| D: 20 Tabs Peak PSS | {cd['peak_pss_mb']:.2f} MB | {xd['peak_pss_mb']:.2f} MB "
                f"| {cd['peak_pss_mb'] / max(0.01, xd['peak_pss_mb']):.2f}x |"
            )

    if not rows:
        return None
    header = [
        "| Metric | Chrome | Chromia | Chromia Advantage |",
        "|---|---:|---:|---:|",
    ]
    return "\n".join(header + rows)
