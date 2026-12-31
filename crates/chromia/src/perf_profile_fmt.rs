//! Human-readable `[CHROMIA_PROFILE]` and structured `[CHROMIA_PROFILE_JSON]`
//! formatting helpers for [`crate::perf_profile`].

use super::{
    EventDispatchStat, NetConnectEntry, OpKind, OpStat, PerfProfState, ScriptEntry, is_json,
};
use std::io::Write;

pub(super) fn emit_profile(
    stage: &str,
    st: &PerfProfState,
    net_snap: &[NetConnectEntry],
    total_tc_now: u64,
    total_pc_now: u64,
) {
    let total_wall_ms = st.nav_t0.elapsed().as_secs_f64() * 1000.0;
    let total_tc_ms = total_tc_now.saturating_sub(st.nav_thread_cpu0) as f64 / 1000.0;
    let total_pc_ms = total_pc_now.saturating_sub(st.nav_proc_cpu0);

    let stderr = std::io::stderr();
    let mut w = stderr.lock();

    if is_json() {
        emit_json(
            &mut w,
            stage,
            st,
            net_snap,
            total_wall_ms,
            total_tc_ms,
            total_pc_ms,
        );
    } else {
        emit_text(
            &mut w,
            stage,
            st,
            net_snap,
            total_wall_ms,
            total_tc_ms,
            total_pc_ms,
        );
    }
}

pub(super) fn emit_json(
    w: &mut impl Write,
    stage: &str,
    st: &PerfProfState,
    net_snap: &[NetConnectEntry],
    total_wall_ms: f64,
    total_tc_ms: f64,
    total_pc_ms: u64,
) {
    let phases_j: Vec<serde_json::Value> = st
        .phases
        .iter()
        .map(|p| {
            serde_json::json!({
                "name": p.name,
                "wall_ms": (p.wall_us as f64) / 1000.0,
                "thread_cpu_ms": (p.thread_cpu_us as f64) / 1000.0,
                "proc_cpu_ms": p.proc_cpu_ms,
                "detail": p.detail,
            })
        })
        .collect();
    let ops_j: Vec<serde_json::Value> = OpKind::ALL
        .into_iter()
        .map(|k| (k, st.ops[k as usize]))
        .filter(|(_, s)| s.calls > 0 || s.bytes > 0)
        .map(|(k, s)| {
            serde_json::json!({
                "op": k.name(),
                "calls": s.calls,
                "wall_ms": (s.wall_us as f64) / 1000.0,
                "bytes": s.bytes,
            })
        })
        .collect();
    let mut ev_rows: Vec<(&String, &EventDispatchStat)> = st.events.iter().collect();
    ev_rows.sort_unstable_by_key(|(_, s)| std::cmp::Reverse(s.total_us));
    let events_j: Vec<serde_json::Value> = ev_rows
        .into_iter()
        .take(15)
        .map(|(ty, s)| {
            serde_json::json!({
                "type": ty,
                "calls": s.calls,
                "total_ms": (s.total_us as f64) / 1000.0,
                "js_ms": (s.js_listener_us as f64) / 1000.0,
                "rust_ms": (s.total_us.saturating_sub(s.js_listener_us) as f64) / 1000.0,
            })
        })
        .collect();
    let net_j: Vec<serde_json::Value> = net_snap
        .iter()
        .map(|e| {
            serde_json::json!({
                "host": e.host,
                "step": e.step,
                "wall_ms": (e.wall_us as f64) / 1000.0,
                "detail": e.detail,
            })
        })
        .collect();
    let payload = serde_json::json!({
        "kind": "phase_profile",
        "stage": stage,
        "host": st.host,
        "total_wall_ms": total_wall_ms,
        "thread_cpu_ms": total_tc_ms,
        "proc_cpu_ms": total_pc_ms,
        "el_tick_cpu_ms": (st.el_cpu_us as f64) / 1000.0,
        "phases": phases_j,
        "ops": ops_j,
        "events": events_j,
        "net_connects": net_j,
    });
    let _ = writeln!(w, "[CHROMIA_PROFILE_JSON] {payload}");
}

fn emit_text(
    w: &mut impl Write,
    stage: &str,
    st: &PerfProfState,
    net_snap: &[NetConnectEntry],
    total_wall_ms: f64,
    total_tc_ms: f64,
    total_pc_ms: u64,
) {
    let _ = writeln!(
        w,
        "\n[CHROMIA_PROFILE] === stage={stage} host={} total_wall={total_wall_ms:.1}ms thread_cpu={total_tc_ms:.1}ms proc_cpu={total_pc_ms}ms el_tick_cpu={:.1}ms ===",
        st.host,
        st.el_cpu_us as f64 / 1000.0
    );
    let _ = writeln!(w, "[CHROMIA_PROFILE] -- Phases --");
    for p in &st.phases {
        let _ = writeln!(
            w,
            "[CHROMIA_PROFILE]   phase {:<30} wall={:>8.1}ms  t_cpu={:>8.1}ms  p_cpu={:>5}ms  {}",
            p.name,
            p.wall_us as f64 / 1000.0,
            p.thread_cpu_us as f64 / 1000.0,
            p.proc_cpu_ms,
            p.detail,
        );
    }
    if !net_snap.is_empty() {
        let _ = writeln!(
            w,
            "[CHROMIA_PROFILE] -- Network Cold Connects (n={}) --",
            net_snap.len()
        );
        for e in net_snap.iter().take(40) {
            let _ = writeln!(
                w,
                "[CHROMIA_PROFILE]   net   {:<28} step={:<8} wall={:>7.1}ms  {}",
                e.host,
                e.step,
                e.wall_us as f64 / 1000.0,
                e.detail,
            );
        }
    }
    if !st.events.is_empty() {
        let mut ev_rows: Vec<(&String, &EventDispatchStat)> = st.events.iter().collect();
        ev_rows.sort_unstable_by_key(|(_, s)| std::cmp::Reverse(s.total_us));
        let _ = writeln!(w, "[CHROMIA_PROFILE] -- Event Dispatch by Type (top 15) --");
        for (ty, s) in ev_rows.into_iter().take(15) {
            let rust_us = s.total_us.saturating_sub(s.js_listener_us);
            let _ = writeln!(
                w,
                "[CHROMIA_PROFILE]   ev    {:<24} calls={:>6}  total={:>8.1}ms  js={:>8.1}ms  rust={:>7.1}ms",
                ty,
                s.calls,
                s.total_us as f64 / 1000.0,
                s.js_listener_us as f64 / 1000.0,
                rust_us as f64 / 1000.0,
            );
        }
    }
    let mut op_rows: Vec<(OpKind, OpStat)> = OpKind::ALL
        .into_iter()
        .map(|k| (k, st.ops[k as usize]))
        .filter(|(_, s)| s.calls > 0 || s.bytes > 0)
        .collect();
    if !op_rows.is_empty() {
        let _ = writeln!(
            w,
            "[CHROMIA_PROFILE] -- Hot Ops (sorted by wall_ms desc) --"
        );
        op_rows.sort_unstable_by_key(|(_, s)| std::cmp::Reverse(s.wall_us));
        for (k, s) in op_rows {
            let avg_us = if s.calls > 0 {
                s.wall_us as f64 / s.calls as f64
            } else {
                0.0
            };
            let _ = writeln!(
                w,
                "[CHROMIA_PROFILE]   op    {:<28} calls={:>8}  wall={:>8.1}ms  avg={:>7.1}us  bytes={}",
                k.name(),
                s.calls,
                s.wall_us as f64 / 1000.0,
                avg_us,
                s.bytes,
            );
        }
    }
    emit_script_table(w, "Top Initial Scripts", "init", &st.init_scripts, false);
    emit_script_table(w, "Top Dynamic Scripts", "dyn", &st.dyn_scripts, true);
    let _ = writeln!(w, "[CHROMIA_PROFILE] === end stage={stage} ===\n");
}

fn emit_script_table(
    w: &mut impl Write,
    title: &str,
    tag: &str,
    entries: &[ScriptEntry],
    split_compile_run: bool,
) {
    if entries.is_empty() {
        return;
    }
    let mut sorted: Vec<&ScriptEntry> = entries.iter().collect();
    sorted.sort_unstable_by_key(|e| std::cmp::Reverse(e.wall_us));
    let total_b: usize = entries.iter().map(|e| e.bytes).sum();
    let total_ms = entries.iter().map(|e| e.wall_us).sum::<u64>() as f64 / 1000.0;
    let _ = writeln!(
        w,
        "[CHROMIA_PROFILE] -- {title} (n={}, bytes={total_b}, sum={total_ms:.1}ms) --",
        entries.len()
    );
    for e in sorted.into_iter().take(10) {
        if split_compile_run {
            let run_us = e.wall_us.saturating_sub(e.aux_us);
            let _ = writeln!(
                w,
                "[CHROMIA_PROFILE]   {tag:<4}  {:<52} bytes={:>8}  total={:>7.1}ms  compile={:>6.1}ms  run={:>7.1}ms",
                e.label,
                e.bytes,
                e.wall_us as f64 / 1000.0,
                e.aux_us as f64 / 1000.0,
                run_us as f64 / 1000.0,
            );
        } else {
            let _ = writeln!(
                w,
                "[CHROMIA_PROFILE]   {tag:<4}  {:<52} bytes={:>8}  wall={:>7.1}ms  t_cpu={:>7.1}ms",
                e.label,
                e.bytes,
                e.wall_us as f64 / 1000.0,
                e.aux_us as f64 / 1000.0,
            );
        }
    }
}
