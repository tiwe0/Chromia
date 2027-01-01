# Chromia Benchmark & Regression Harness

Permanent, zero-dependency (Python 3 stdlib only), zero-PII benchmark suite for
tracking Chromia performance across commits and optionally comparing head-to-head
against headless Chrome.

[compare/](compare/README.md) compares Chromia with Chrome, Lightpanda and Obscura.

## Quick Start

Build a release `chromia-manager` binary first:

```bash
cargo build --release -p chromia_manager
```

Run deterministic offline scenarios (`A`, `B`, `D`) against Chromia and compare
against the checked-in `v0.3.3` reference baseline:

```bash
python3 benchmarks/chromia_bench.py \
  --mode chromia-only \
  --scenarios A,B,D \
  --baseline benchmarks/baseline_v0.3.3.json \
  --out /tmp/chromia_bench_latest.json
```

Run a fast smoke check with regression gating (fails with exit code `1` if any
tracked metric worsens by more than `15%`):

```bash
python3 benchmarks/chromia_bench.py \
  --mode chromia-only \
  --scenarios A,B \
  --runs 1 \
  --baseline benchmarks/baseline_v0.3.3.json \
  --fail-on-regression 15
```

Compare head-to-head against headless Chrome (using a pure-stdlib RFC 6455 CDP
client — zero Playwright/Node overhead):

```bash
python3 benchmarks/chromia_bench.py \
  --mode compare-chrome \
  --scenarios A,B,C,D \
  --out /tmp/chromia_vs_chrome.json
```

Enable built-in `CHROMIA_PROFILE=full` instrumentation on spawned
`chromia-manager` processes:

```bash
python3 benchmarks/chromia_bench.py --mode chromia-only --scenarios B --runs 1 --profile
```

Compare two existing JSON files offline without launching browsers:

```bash
python3 benchmarks/chromia_bench.py \
  --diff-only /tmp/chromia_bench_latest.json \
  --baseline benchmarks/baseline_v0.3.3.json \
  --fail-on-regression 10
```

## Scenarios

| ID | Workload | Deterministic / WAN | Key Metrics |
|---|---|---|---|
| **A** | Cold Start & Idle (`launch -> /health -> first /blank`) | Deterministic (local) | Launch ready ms, Cold -> 1st page ms, Idle RSS/PSS, startup CPU |
| **B** | Local HTTP Suite: **B1** static article (`221` nodes), **B2** heavy Tailwind-style SPA (`3,151` nodes, `3,009` CSS rules, `20×` scroll + 50-node mut + `5× gBCR`), **B3** 500-card extraction (JS & native `/extract`) | Deterministic (local) | Nav ms, 20× loop ms, Step p50/p95 ms, Extract ms, CPU ms, Peak PSS |
| **C** | Public Web (`example.com`, `news.ycombinator.com`, Wikipedia `Rust`) | Live WAN | Wall ms, CPU ms, Peak PSS (subject to WAN jitter) |
| **D** | Multi-Tab Concurrency Scaling (`N = 1, 5, 10, 20` open tabs & isolated instances on B1/B2 mix) | Deterministic (local) | Wall ms, Pages/sec throughput, Peak PSS, CPU ms, process/thread count |
| **E** | Optional authenticated SPA (`--x-profile <profile_dir>`) | Live WAN (opt-in) | Hydrate wall/PSS, single & paced scroll latency, `1 DOM mut + gBCR` JS & RPC latency |

## Privacy & Cleanup Guarantees

- **Zero hardcoded user paths or credentials**: Scenario E is disabled unless
  `--x-profile <dir>` is explicitly passed.
- **Ephemeral isolation**: `--x-profile` is copied into a fresh `tempfile.mkdtemp()`
  under an anonymized internal profile ID (`bench-profile`), never mutated in
  place, and removed in `finally:` and signal handlers.
- **Zero-PII output guard**: Before writing `--out`, the harness scans the
  serialized JSON to reject accidental leakage of cookie tokens, emails, or
  `/home/<user>/` paths.
- **Process-tree cleanup**: Every browser process is launched in its own POSIX
  session (`start_new_session=True`) and torn down via `SIGTERM`/`SIGKILL` on
  normal exit, error, `SIGINT`, or `SIGTERM`.

## Reference Baseline (`baseline_v0.3.3.json`)

`benchmarks/baseline_v0.3.3.json` records the hardware-annotated `v0.3.3` +
Chrome `159.0.8154.112` reference measurements (AMD Ryzen 7 7800X3D, 16 logical
cores, 23.47 GiB RAM, Ubuntu 24.04 WSL2 Linux 6.6). For strict commit-to-commit
regression gating on a different machine, generate a local baseline on the same
host with `--out baseline_local.json` and pass `--baseline baseline_local.json`.

---

## 快速使用（简体中文）

```bash
# 1. 构建 Release 版 chromia-manager
cargo build --release -p chromia_manager

# 2. 运行离线确定性基准（A/B/D）并与 v0.3.3 基线对比
python3 benchmarks/chromia_bench.py \
  --mode chromia-only \
  --scenarios A,B,D \
  --baseline benchmarks/baseline_v0.3.3.json \
  --out /tmp/chromia_bench_latest.json

# 3. 回归门禁（任意指标退化超过 15% 返回非零退出码）
python3 benchmarks/chromia_bench.py \
  --mode chromia-only \
  --scenarios A,B \
  --runs 1 \
  --baseline benchmarks/baseline_v0.3.3.json \
  --fail-on-regression 15
```
