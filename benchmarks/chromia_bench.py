#!/usr/bin/env python3
"""Chromia permanent benchmark & regression harness (Python stdlib only).

Runs deterministic local benchmarks (Scenarios A, B, D), optional public-web
benchmarks (Scenario C), and an optional ephemeral-profile authenticated SPA
benchmark (Scenario E via ``--x-profile``), with optional head-to-head Chrome
comparison (``--mode compare-chrome``) and baseline regression gating
(``--baseline`` + ``--fail-on-regression``).

Zero third-party Python dependencies. Zero PII emitted to stdout or JSON.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys

# Avoid polluting benchmarks/ with __pycache__ when invoked directly from repo root.
sys.dont_write_bytecode = True

from pathlib import Path
from typing import Any, Dict, List, Optional, Set

# Ensure sibling helper modules under benchmarks/ resolve cleanly regardless of CWD.
_BENCH_DIR = Path(__file__).resolve().parent
_REPO_ROOT = _BENCH_DIR.parent
if str(_BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(_BENCH_DIR))

from _bench_fixtures import BenchHttpServer
from _bench_proc import CLEANUP, assert_zero_pii, collect_env_info
from _bench_report import compare_against_baseline, render_chrome_comparison
from _bench_scenario_e import run_scenario_e
from _bench_scenarios import (
    run_scenario_a,
    run_scenario_b,
    run_scenario_c,
    run_scenario_d,
)

VALID_SCENARIOS = ("A", "B", "C", "D", "E")


def _parse_scenarios(raw: str) -> List[str]:
    seen: Set[str] = set()
    ordered: List[str] = []
    for tok in raw.split(","):
        key = tok.strip().upper()
        if not key:
            continue
        if key not in VALID_SCENARIOS:
            raise argparse.ArgumentTypeError(
                f"Unknown scenario {key!r}; expected a comma-separated subset of {','.join(VALID_SCENARIOS)}"
            )
        if key not in seen:
            seen.add(key)
            ordered.append(key)
    if not ordered:
        raise argparse.ArgumentTypeError("At least one scenario must be selected")
    return ordered


def _resolve_chromia_bin(explicit: Optional[str]) -> Path:
    if explicit:
        p = Path(explicit).expanduser().resolve()
        if not p.is_file():
            raise FileNotFoundError(f"chromia-manager binary not found: {p}")
        return p
    default_bin = _REPO_ROOT / "target" / "release" / "chromia-manager"
    if default_bin.is_file():
        return default_bin
    on_path = shutil.which("chromia-manager")
    if on_path:
        return Path(on_path).resolve()
    raise FileNotFoundError(
        "Release chromia-manager binary not found. Build it with "
        "`cargo build --release -p chromia_manager` or pass --chromia-bin <path>."
    )


def _resolve_chrome_bin(explicit: Optional[str]) -> Path:
    if explicit:
        p = Path(explicit).expanduser().resolve()
        if not p.is_file():
            raise FileNotFoundError(f"Chrome binary not found: {p}")
        return p
    for candidate in ("google-chrome-stable", "google-chrome", "chromium", "chromium-browser"):
        found = shutil.which(candidate)
        if found:
            return Path(found).resolve()
    raise FileNotFoundError(
        "Chrome/Chromium binary not found in PATH. Pass --chrome-bin <path> or use --mode chromia-only."
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="chromia_bench.py",
        description="Chromia permanent zero-dependency benchmark & regression harness.",
    )
    parser.add_argument(
        "--mode",
        choices=("chromia-only", "compare-chrome"),
        default="chromia-only",
        help="Benchmark Chromia alone or head-to-head against headless Chrome (default: chromia-only).",
    )
    parser.add_argument(
        "--scenarios",
        type=_parse_scenarios,
        default=_parse_scenarios("A,B,C,D"),
        help="Comma-separated scenarios to run: A,B,C,D[,E] (default: A,B,C,D).",
    )
    parser.add_argument(
        "--x-profile",
        type=str,
        default=None,
        help=(
            "Optional path to a Chromia profile directory containing cookies.json for Scenario E. "
            "Always copied to an isolated temp dir and wiped on exit; source is never modified."
        ),
    )
    parser.add_argument(
        "--chromia-bin",
        type=str,
        default=None,
        help="Path to release chromia-manager binary (default: target/release/chromia-manager or PATH).",
    )
    parser.add_argument(
        "--chrome-bin",
        type=str,
        default=None,
        help="Path to Chrome/Chromium binary (used only when --mode compare-chrome).",
    )
    parser.add_argument(
        "--runs",
        type=int,
        default=3,
        help="Measured repetitions per scenario for median aggregation (default: 3).",
    )
    parser.add_argument(
        "--out",
        type=str,
        default=None,
        help="Write sanitized structured JSON results to this file path.",
    )
    parser.add_argument(
        "--baseline",
        type=str,
        default=None,
        help="Path to a baseline JSON file (e.g. benchmarks/baseline_v0.3.3.json) for Markdown delta output.",
    )
    parser.add_argument(
        "--fail-on-regression",
        type=float,
        default=None,
        metavar="PCT",
        help="Exit with code 1 if any compared metric regresses by more than PCT%% vs --baseline.",
    )
    parser.add_argument(
        "--profile",
        action="store_true",
        help="Set CHROMIA_PROFILE=full on spawned chromia-manager processes.",
    )
    parser.add_argument(
        "--diff-only",
        type=str,
        default=None,
        metavar="RESULTS_JSON",
        help="Compare an existing results JSON against --baseline without running browsers.",
    )
    return parser


def _print_baseline_report(
    results: Dict[str, Any],
    baseline_path: Path,
    fail_pct: Optional[float],
) -> int:
    baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
    threshold = fail_pct if fail_pct is not None else 10.0
    table_md, regressions = compare_against_baseline(results, baseline, regression_threshold_pct=threshold)
    print("\n## Baseline Comparison (Chromia vs Baseline)\n", flush=True)
    print(table_md, flush=True)
    if fail_pct is not None and regressions:
        print(
            f"\nREGRESSION GATE FAILED ({len(regressions)} metric(s) exceeded +{fail_pct:.1f}%):",
            file=sys.stderr,
            flush=True,
        )
        for reg in regressions:
            print(
                f"  - {reg['label']}: {reg['baseline']:.2f} -> {reg['current']:.2f} (+{reg['worse_pct']:.1f}%)",
                file=sys.stderr,
                flush=True,
            )
        return 1
    return 0


def main(argv: Optional[List[str]] = None) -> int:
    CLEANUP.install_handlers()
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.runs < 1:
        parser.error("--runs must be >= 1")
    if args.fail_on_regression is not None:
        if args.fail_on_regression < 0:
            parser.error("--fail-on-regression must be >= 0")
        if not args.baseline:
            parser.error("--fail-on-regression requires --baseline <json>")

    if args.diff_only:
        if not args.baseline:
            parser.error("--diff-only requires --baseline <json>")
        cur_data = json.loads(Path(args.diff_only).read_text(encoding="utf-8"))
        return _print_baseline_report(cur_data, Path(args.baseline), args.fail_on_regression)

    scenarios: List[str] = list(args.scenarios)
    if args.x_profile and "E" not in scenarios:
        scenarios.append("E")
    if "E" in scenarios and not args.x_profile:
        parser.error("Scenario E requires --x-profile <profile_dir_with_cookies_json>")

    chromia_bin = _resolve_chromia_bin(args.chromia_bin)
    chrome_bin: Optional[Path] = (
        _resolve_chrome_bin(args.chrome_bin) if args.mode == "compare-chrome" else None
    )
    x_profile_path = Path(args.x_profile).expanduser().resolve() if args.x_profile else None

    env_info = collect_env_info(_REPO_ROOT, chromia_bin, chrome_bin)
    print("Environment:", json.dumps(env_info, indent=2), flush=True)

    results: Dict[str, Any] = {
        "schema_version": 1,
        "mode": args.mode,
        "scenarios": scenarios,
        "profile_enabled": bool(args.profile),
        "env": env_info,
    }

    needs_local_http = any(s in scenarios for s in ("A", "B", "D"))
    srv: Optional[BenchHttpServer] = None
    try:
        if needs_local_http:
            srv = BenchHttpServer()
            srv.start()

        if "A" in scenarios:
            assert srv is not None
            results["scenario_a_cold_start"] = run_scenario_a(
                args.mode, chromia_bin, chrome_bin, srv.base, runs=args.runs, enable_profile=args.profile
            )
        if "B" in scenarios:
            assert srv is not None
            results["scenario_b_local_http"] = run_scenario_b(
                args.mode, chromia_bin, chrome_bin, srv.base, runs=args.runs, enable_profile=args.profile
            )
        if "C" in scenarios:
            results["scenario_c_public_web"] = run_scenario_c(
                args.mode, chromia_bin, chrome_bin, runs=args.runs, enable_profile=args.profile
            )
        if "D" in scenarios:
            assert srv is not None
            results["scenario_d_multitab"] = run_scenario_d(
                args.mode, chromia_bin, chrome_bin, srv.base, enable_profile=args.profile
            )
        if "E" in scenarios:
            assert x_profile_path is not None
            results["scenario_e_x_home"] = run_scenario_e(
                args.mode, chromia_bin, chrome_bin, x_profile_path, enable_profile=args.profile
            )

        serialized = json.dumps(results, indent=2) + "\n"
        assert_zero_pii(serialized)

        if args.out:
            out_path = Path(args.out)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(serialized, encoding="utf-8")
            print(f"\nSaved sanitized benchmark results to {out_path} ({len(serialized)} bytes)", flush=True)

        if args.mode == "compare-chrome":
            cmp_md = render_chrome_comparison(results)
            if cmp_md:
                print("\n## Head-to-Head Summary (Chrome vs Chromia)\n", flush=True)
                print(cmp_md, flush=True)

        if args.baseline:
            return _print_baseline_report(results, Path(args.baseline), args.fail_on_regression)
        return 0
    except KeyboardInterrupt:
        print("\nInterrupted; cleaning up child processes and temporary directories...", file=sys.stderr, flush=True)
        return 130
    finally:
        if srv is not None:
            srv.stop()
        CLEANUP.cleanup_all()


if __name__ == "__main__":
    raise SystemExit(main())
