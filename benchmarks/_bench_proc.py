"""Process-tree accounting, peak sampler, and signal-safe resource cleanup.

Stdlib-only helper module for ``benchmarks/chromia_bench.py``.
Linux exposes full ``/proc`` RSS, PSS (``smaps_rollup``), VmHWM, thread, and
CPU-tick accounting across an entire ``setsid`` process group; other platforms
degrade gracefully to ``None`` for ``/proc``-only fields without failing.
"""

from __future__ import annotations

import atexit
import os
import platform
import re
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

_IS_POSIX = os.name == "posix"
_HAS_PROC = Path("/proc/self/stat").is_file()
try:
    _CLK_TCK = int(os.sysconf(os.sysconf_names["SC_CLK_TCK"]))
except (AttributeError, KeyError, ValueError, OSError):
    _CLK_TCK = 100


# =============================================================================
# Signal-Safe Process & Temporary Directory Cleanup Registry
# =============================================================================

class CleanupRegistry:
    """Tracks live child process trees and temp directories for guaranteed cleanup."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._procs: List[subprocess.Popen[Any]] = []
        self._temp_dirs: List[Path] = []
        self._signals_installed = False

    def register_proc(self, proc: subprocess.Popen[Any]) -> None:
        with self._lock:
            self._procs.append(proc)

    def unregister_proc(self, proc: subprocess.Popen[Any]) -> None:
        with self._lock:
            self._procs = [p for p in self._procs if p is not proc]

    def make_temp_dir(self, prefix: str = "chromia_bench_") -> Path:
        path = Path(tempfile.mkdtemp(prefix=prefix))
        with self._lock:
            self._temp_dirs.append(path)
        return path

    def remove_temp_dir(self, path: Optional[Path]) -> None:
        if path is None:
            return
        shutil.rmtree(path, ignore_errors=True)
        with self._lock:
            self._temp_dirs = [p for p in self._temp_dirs if p != path]

    def cleanup_all(self) -> None:
        with self._lock:
            procs = list(self._procs)
            dirs = list(self._temp_dirs)
            self._procs.clear()
            self._temp_dirs.clear()
        for proc in procs:
            kill_process_tree(proc)
        for path in dirs:
            shutil.rmtree(path, ignore_errors=True)

    def install_handlers(self) -> None:
        if self._signals_installed:
            return
        self._signals_installed = True
        atexit.register(self.cleanup_all)

        def _handle_sigterm(signum: int, _frame: Any) -> None:
            self.cleanup_all()
            raise SystemExit(128 + signum)

        try:
            signal.signal(signal.SIGTERM, _handle_sigterm)
        except (ValueError, OSError):
            pass


CLEANUP = CleanupRegistry()


def kill_process_tree(proc: Optional[subprocess.Popen[Any]]) -> None:
    """Terminate a child process and its entire POSIX session/process group."""
    if proc is None:
        return
    if _IS_POSIX:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        except OSError:
            try:
                proc.terminate()
            except OSError:
                pass
    else:
        try:
            proc.terminate()
        except OSError:
            pass
    try:
        proc.wait(timeout=4.0)
        return
    except subprocess.TimeoutExpired:
        pass
    if _IS_POSIX:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        except OSError:
            try:
                proc.kill()
            except OSError:
                pass
    else:
        try:
            proc.kill()
        except OSError:
            pass
    try:
        proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        pass


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def percentile(vals: List[float], pct: float) -> float:
    if not vals:
        return 0.0
    ordered = sorted(vals)
    idx = min(len(ordered) - 1, max(0, int(round((pct / 100.0) * (len(ordered) - 1)))))
    return round(ordered[idx], 2)


def median_val(vals: List[float]) -> float:
    return round(statistics.median(vals), 2) if vals else 0.0


# =============================================================================
# Linux /proc Process-Tree Accounting & 50ms Peak Sampler
# =============================================================================

_ProcStat = Tuple[int, int, int, int, int, int, int, int]


def _read_proc_stat(pid: int) -> Optional[_ProcStat]:
    """Return (pid, ppid, sid, utime, stime, cutime, cstime, num_threads)."""
    try:
        raw = Path(f"/proc/{pid}/stat").read_text(encoding="ascii", errors="replace")
        rparen = raw.rfind(")")
        if rparen < 0:
            return None
        fields = raw[rparen + 2 :].split()
        return (
            pid,
            int(fields[1]),
            int(fields[3]),
            int(fields[11]),
            int(fields[12]),
            int(fields[13]),
            int(fields[14]),
            int(fields[17]),
        )
    except (OSError, ValueError, IndexError):
        return None


def _read_proc_status_kb(pid: int) -> Tuple[int, int]:
    rss_kb = 0
    hwm_kb = 0
    try:
        lines = Path(f"/proc/{pid}/status").read_text(encoding="ascii", errors="replace").splitlines()
        for line in lines:
            if line.startswith("VmRSS:"):
                rss_kb = int(line.split()[1])
            elif line.startswith("VmHWM:"):
                hwm_kb = int(line.split()[1])
    except (OSError, ValueError, IndexError):
        pass
    return rss_kb, hwm_kb


def _read_proc_pss_kb(pid: int) -> Optional[int]:
    try:
        lines = Path(f"/proc/{pid}/smaps_rollup").read_text(encoding="ascii", errors="replace").splitlines()
        for line in lines:
            if line.startswith("Pss:"):
                return int(line.split()[1])
    except (OSError, ValueError, IndexError):
        return None
    return None


def collect_tree_pids(root_pid: int) -> Dict[int, _ProcStat]:
    """Collect all live processes in ``root_pid``'s session or descendant tree."""
    if not _HAS_PROC:
        return {}
    all_stats: Dict[int, _ProcStat] = {}
    children_map: Dict[int, List[int]] = {}
    try:
        entries = os.listdir("/proc")
    except OSError:
        return {}
    for ent in entries:
        if not ent.isdigit():
            continue
        pid = int(ent)
        st = _read_proc_stat(pid)
        if st is None:
            continue
        all_stats[pid] = st
        children_map.setdefault(st[1], []).append(pid)

    matched = {pid for pid, st in all_stats.items() if pid == root_pid or st[2] == root_pid}
    queue = list(matched)
    while queue:
        cur = queue.pop()
        for child in children_map.get(cur, ()):
            if child not in matched:
                matched.add(child)
                queue.append(child)
    return {pid: all_stats[pid] for pid in matched if pid in all_stats}


def snapshot_tree(root_pid: int) -> Dict[str, Any]:
    if not _HAS_PROC:
        return {
            "proc_count": 1,
            "thread_count": 0,
            "rss_mb": 0.0,
            "hwm_rss_mb": 0.0,
            "pss_mb": None,
            "cpu_user_ms": 0.0,
            "cpu_sys_ms": 0.0,
            "cpu_total_ms": 0.0,
        }
    stats = collect_tree_pids(root_pid)
    rss_kb = 0
    hwm_kb = 0
    pss_kb_sum = 0
    pss_ok = bool(stats)
    threads = 0
    user_ticks = 0
    sys_ticks = 0
    for pid, st in stats.items():
        _, _, _, ut, stt, cut, cst, th = st
        threads += th
        user_ticks += ut + cut
        sys_ticks += stt + cst
        rss, hwm = _read_proc_status_kb(pid)
        rss_kb += rss
        hwm_kb += hwm
        pss = _read_proc_pss_kb(pid)
        if pss is None:
            pss_ok = False
        else:
            pss_kb_sum += pss
    return {
        "proc_count": len(stats),
        "thread_count": threads,
        "rss_mb": round(rss_kb / 1024.0, 2),
        "hwm_rss_mb": round(hwm_kb / 1024.0, 2),
        "pss_mb": round(pss_kb_sum / 1024.0, 2) if pss_ok else None,
        "cpu_user_ms": round((user_ticks / _CLK_TCK) * 1000.0, 2),
        "cpu_sys_ms": round((sys_ticks / _CLK_TCK) * 1000.0, 2),
        "cpu_total_ms": round(((user_ticks + sys_ticks) / _CLK_TCK) * 1000.0, 2),
    }


class PeakSampler:
    """Polls process-tree RSS/PSS/proc/thread counts every 50 ms during a run."""

    def __init__(self, root_pid: int, interval_s: float = 0.05) -> None:
        self.root_pid = root_pid
        self.interval_s = interval_s
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)
        self.start_snap: Dict[str, Any] = {}
        self.end_snap: Dict[str, Any] = {}
        self.peak_rss_mb: float = 0.0
        self.peak_pss_mb: Optional[float] = None
        self.peak_hwm_mb: float = 0.0
        self.max_procs: int = 0
        self.max_threads: int = 0
        self.samples: int = 0

    def _record(self, snap: Dict[str, Any]) -> None:
        self.samples += 1
        self.peak_rss_mb = max(self.peak_rss_mb, snap["rss_mb"])
        self.peak_hwm_mb = max(self.peak_hwm_mb, snap["hwm_rss_mb"])
        if snap["pss_mb"] is not None:
            if self.peak_pss_mb is None or snap["pss_mb"] > self.peak_pss_mb:
                self.peak_pss_mb = snap["pss_mb"]
        self.max_procs = max(self.max_procs, snap["proc_count"])
        self.max_threads = max(self.max_threads, snap["thread_count"])

    def _run(self) -> None:
        while not self._stop.wait(self.interval_s):
            self._record(snapshot_tree(self.root_pid))

    def __enter__(self) -> "PeakSampler":
        self.start_snap = snapshot_tree(self.root_pid)
        self._record(self.start_snap)
        self._thread.start()
        return self

    def __exit__(self, *args: Any) -> None:
        self._stop.set()
        self._thread.join(timeout=2.0)
        self.end_snap = snapshot_tree(self.root_pid)
        self._record(self.end_snap)

    def summary(self) -> Dict[str, Any]:
        du = max(0.0, round(self.end_snap["cpu_user_ms"] - self.start_snap["cpu_user_ms"], 2))
        ds = max(0.0, round(self.end_snap["cpu_sys_ms"] - self.start_snap["cpu_sys_ms"], 2))
        return {
            "end_rss_mb": self.end_snap["rss_mb"],
            "end_pss_mb": self.end_snap["pss_mb"],
            "peak_sampled_rss_mb": round(self.peak_rss_mb, 2),
            "peak_sampled_pss_mb": round(self.peak_pss_mb, 2) if self.peak_pss_mb is not None else None,
            "hwm_rss_mb": round(self.peak_hwm_mb, 2),
            "proc_count": self.end_snap["proc_count"],
            "max_procs": self.max_procs,
            "thread_count": self.end_snap["thread_count"],
            "max_threads": self.max_threads,
            "cpu_user_ms": du,
            "cpu_sys_ms": ds,
            "cpu_total_ms": round(du + ds, 2),
            "samples": self.samples,
        }


# =============================================================================
# Sanitized Hardware & Environment Info + Zero-PII Output Guard
# =============================================================================

_PII_PATTERNS = [
    re.compile(r"""(?i)\b(auth_token|ct0|twid|kdt)\b["']?\s*[:=]"""),
    re.compile(r"(?i)/home/[A-Za-z0-9._-]+/"),
    re.compile(r"(?i)/Users/[A-Za-z0-9._-]+/"),
    re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"),
]


def assert_zero_pii(serialized_json: str) -> None:
    """Reject accidental leakage of user paths, cookies, or emails into outputs."""
    for pat in _PII_PATTERNS:
        m = pat.search(serialized_json)
        if m:
            raise RuntimeError(f"Zero-PII guard tripped on pattern {pat.pattern!r}")


def collect_env_info(
    repo_root: Path,
    chromia_bin: Path,
    chrome_bin: Optional[Path] = None,
) -> Dict[str, Any]:
    def cmd_out(cmd: List[str]) -> str:
        try:
            return subprocess.check_output(cmd, stderr=subprocess.STDOUT, text=True, timeout=5).strip()
        except Exception:
            return ""

    cpu_model = ""
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    except OSError:
        cpu_model = platform.processor()

    mem_total_gb: Optional[float] = None
    try:
        for line in Path("/proc/meminfo").read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith("MemTotal:"):
                mem_total_gb = round(int(line.split()[1]) / (1024 * 1024), 2)
                break
    except (OSError, ValueError, IndexError):
        pass

    env_info: Dict[str, Any] = {
        "chromia_manager_bin": chromia_bin.name,
        "chromia_manager_size_mb": round(chromia_bin.stat().st_size / (1024 * 1024), 2)
        if chromia_bin.is_file()
        else None,
        "chromia_git_sha": cmd_out(["git", "-C", str(repo_root), "rev-parse", "--short", "HEAD"]),
        "cpu_model": cpu_model,
        "cpu_cores": os.cpu_count(),
        "mem_total_gb": mem_total_gb,
        "os": platform.platform(),
        "python": sys.version.split()[0],
    }
    if chrome_bin is not None:
        env_info["chrome_bin"] = chrome_bin.name
        env_info["chrome_version"] = cmd_out([str(chrome_bin), "--version"])
    return env_info
