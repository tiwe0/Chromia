//! Zero-`unsafe`, cross-OS built-in V8 1 kHz `CpuProfiler` integration via
//! `deno_core::JsRuntimeInspector::create_local_session`.
//!
//! Only attached when `crate::perf_profile::cpu_enabled()` is `true`
//! (`CHROMIA_PROFILE=cpu|full|json+cpu` / `CHROMIA_PROFILE_CPU=1`),
//! guaranteeing zero Inspector or `SIGPROF` overhead in default and
//! phase/op-only (`CHROMIA_PROFILE=1|json`) runs.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use deno_core::{
    InspectorMsg, InspectorMsgKind, InspectorSessionKind, JsRuntime, JsRuntimeInspector,
    LocalInspectorSession,
};

use crate::perf_profile::{cpu_enabled, is_json, sanitize_host_basename};

/// Active local V8 Inspector CPU-profiling session owned by a `BrowserJsRuntime`.
///
/// MUST be dropped BEFORE `JsRuntime` so the inspector session detaches cleanly
/// while the isolate is still alive.
pub(crate) struct V8CpuProfilerHandle {
    session: LocalInspectorSession,
    rx: mpsc::Receiver<(i32, serde_json::Value)>,
    next_id: i32,
    running: bool,
}

impl V8CpuProfilerHandle {
    /// Attach a non-blocking local V8 inspector session and begin 1 kHz CPU
    /// sampling if profiling is enabled. Returns `None` with zero overhead when
    /// profiling is disabled.
    pub(crate) fn start(runtime: &mut JsRuntime) -> Option<Self> {
        if !cpu_enabled() {
            return None;
        }
        let inspector = runtime.inspector();
        let (tx, rx) = mpsc::channel::<(i32, serde_json::Value)>();
        let callback = Box::new(move |msg: InspectorMsg| {
            if let InspectorMsgKind::Message(id) = msg.kind
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&msg.content)
            {
                let _ = tx.send((id, val));
            }
        });
        let mut session = JsRuntimeInspector::create_local_session(
            inspector,
            callback,
            InspectorSessionKind::NonBlocking {
                wait_for_disconnect: false,
            },
        );
        session.post_message(1, "Profiler.enable", Option::<()>::None);
        session.post_message(
            2,
            "Profiler.setSamplingInterval",
            Some(serde_json::json!({ "interval": 1000 })),
        );
        session.post_message(3, "Profiler.start", Option::<()>::None);
        // Drain setup acks synchronously.
        while rx.try_recv().is_ok() {}
        Some(Self {
            session,
            rx,
            next_id: 4,
            running: true,
        })
    }

    /// Stop sampling, aggregate Top-30 `self_ms` and Top-20 `total_ms` frames,
    /// emit sanitized report to `stderr`, and optionally restart sampling for
    /// the next navigation phase (e.g. `wait_for_spa`).
    pub(crate) fn flush_and_dump(&mut self, stage: &str, restart: bool) {
        if !self.running {
            return;
        }
        let stop_id = self.next_id;
        self.next_id += 1;
        while self.rx.try_recv().is_ok() {}
        self.session
            .post_message(stop_id, "Profiler.stop", Option::<()>::None);
        self.running = false;

        let mut profile_opt = None;
        while let Ok((id, val)) = self.rx.try_recv() {
            if id == stop_id {
                profile_opt = val.get("result").and_then(|r| r.get("profile")).cloned();
                break;
            }
        }

        if let Some(profile) = profile_opt {
            let summary = summarize_v8_profile(&profile);
            emit_cpu_summary(stage, &summary);
        }

        if restart {
            let start_id = self.next_id;
            self.next_id += 1;
            self.session
                .post_message(start_id, "Profiler.start", Option::<()>::None);
            while self.rx.try_recv().is_ok() {}
            self.running = true;
        } else {
            let disable_id = self.next_id;
            self.next_id += 1;
            self.session
                .post_message(disable_id, "Profiler.disable", Option::<()>::None);
            while self.rx.try_recv().is_ok() {}
        }
    }
}

#[derive(Debug, Clone)]
struct CpuFrameRow {
    func: String,
    source: String,
    line: i64,
    self_us: u64,
    total_us: u64,
}

struct CpuProfileSummary {
    profile_wall_us: u64,
    active_us: u64,
    idle_us: u64,
    gc_us: u64,
    program_us: u64,
    sample_count: usize,
    by_self: Vec<CpuFrameRow>,
    by_total: Vec<CpuFrameRow>,
}

struct RawNode {
    func: String,
    source: String,
    line: i64,
    hit_count: u64,
}

fn summarize_v8_profile(profile: &serde_json::Value) -> CpuProfileSummary {
    let start_us = profile
        .get("startTime")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let end_us = profile
        .get("endTime")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(start_us);
    let profile_wall_us = end_us.saturating_sub(start_us);

    let mut nodes: HashMap<u32, RawNode> = HashMap::new();
    let mut parent_map: HashMap<u32, u32> = HashMap::new();
    if let Some(arr) = profile.get("nodes").and_then(serde_json::Value::as_array) {
        for n in arr {
            let Some(id) = n.get("id").and_then(serde_json::Value::as_u64) else {
                continue;
            };
            let id = id as u32;
            let cf = n.get("callFrame");
            let raw_fn = cf
                .and_then(|c| c.get("functionName"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let func = if raw_fn.is_empty() {
                "(anonymous)".to_string()
            } else {
                raw_fn
                    .chars()
                    .filter(|c| c.is_ascii_graphic() || *c == ' ')
                    .take(56)
                    .collect()
            };
            let raw_url = cf
                .and_then(|c| c.get("url"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let source = if raw_url.is_empty() {
                "<native>".to_string()
            } else {
                sanitize_host_basename(raw_url)
            };
            let line = cf
                .and_then(|c| c.get("lineNumber"))
                .and_then(serde_json::Value::as_i64)
                .map(|l| if l >= 0 { l + 1 } else { 0 })
                .unwrap_or(0);
            let hit_count = n
                .get("hitCount")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let children: Vec<u32> = n
                .get("children")
                .and_then(serde_json::Value::as_array)
                .map(|ch| {
                    ch.iter()
                        .filter_map(serde_json::Value::as_u64)
                        .map(|c| c as u32)
                        .collect()
                })
                .unwrap_or_default();
            for &cid in &children {
                parent_map.insert(cid, id);
            }
            nodes.insert(
                id,
                RawNode {
                    func,
                    source,
                    line,
                    hit_count,
                },
            );
        }
    }

    // Compute per-node `self_us` from `samples` + `timeDeltas` when present
    // (V8 emits sample[i] lasting timeDeltas[i+1] or average delta).
    let mut node_self_us: HashMap<u32, u64> = HashMap::new();
    let samples = profile.get("samples").and_then(serde_json::Value::as_array);
    let deltas = profile
        .get("timeDeltas")
        .and_then(serde_json::Value::as_array);
    let mut sample_count = 0usize;
    if let (Some(s_arr), Some(d_arr)) = (samples, deltas)
        && !s_arr.is_empty()
        && s_arr.len() == d_arr.len()
    {
        sample_count = s_arr.len();
        for (i, s_val) in s_arr.iter().enumerate() {
            let Some(nid) = s_val.as_u64() else {
                continue;
            };
            // Backward-interval attribution: `timeDeltas[i]` is the elapsed
            // interval ending at `samples[i]`, so summing across all samples
            // yields `active_us + idle_us == total_sampled_us <= profile_wall_us`
            // with zero double-counting or pre-idle misattribution.
            let dt = d_arr[i].as_i64().unwrap_or(1000).max(0) as u64;
            *node_self_us.entry(nid as u32).or_insert(0) += dt;
        }
    } else {
        for (&nid, node) in &nodes {
            if node.hit_count > 0 {
                sample_count += node.hit_count as usize;
                node_self_us.insert(nid, node.hit_count.saturating_mul(1000));
            }
        }
    }

    // Aggregate per unique `(func, source, line)` for `self_us` and `total_us`
    // (deduplicating recursive frames along each root->leaf stack path so
    // inclusive `total_us` is never double-counted).
    let mut agg: HashMap<(String, String, i64), (u64, u64)> = HashMap::new();
    let mut total_sampled_us = 0u64;
    let mut idle_us = 0u64;
    let mut gc_us = 0u64;
    let mut program_us = 0u64;

    for (&nid, &self_us) in &node_self_us {
        if self_us == 0 {
            continue;
        }
        total_sampled_us += self_us;
        if let Some(leaf) = nodes.get(&nid) {
            match leaf.func.as_str() {
                "(idle)" => idle_us += self_us,
                "(garbage collector)" => gc_us += self_us,
                "(program)" => program_us += self_us,
                _ => {}
            }
            let leaf_key = (leaf.func.clone(), leaf.source.clone(), leaf.line);
            agg.entry(leaf_key).or_insert((0, 0)).0 += self_us;
        }

        let mut seen: HashSet<(String, String, i64)> = HashSet::new();
        let mut cur = Some(nid);
        let mut guard = 0usize;
        while let Some(id) = cur {
            if let Some(node) = nodes.get(&id) {
                let key = (node.func.clone(), node.source.clone(), node.line);
                if seen.insert(key.clone()) {
                    agg.entry(key).or_insert((0, 0)).1 += self_us;
                }
            }
            cur = parent_map.get(&id).copied();
            guard += 1;
            if guard > 512 {
                break;
            }
        }
    }

    let mut rows: Vec<CpuFrameRow> = agg
        .into_iter()
        .filter(|((f, _, _), _)| f != "(root)")
        .map(|((func, source, line), (self_us, total_us))| CpuFrameRow {
            func,
            source,
            line,
            self_us,
            total_us,
        })
        .collect();

    rows.sort_unstable_by(|a, b| b.self_us.cmp(&a.self_us).then_with(|| a.func.cmp(&b.func)));
    let by_self: Vec<CpuFrameRow> = rows
        .iter()
        .filter(|r| r.func != "(idle)")
        .take(30)
        .cloned()
        .collect();

    rows.sort_unstable_by(|a, b| {
        b.total_us
            .cmp(&a.total_us)
            .then_with(|| a.func.cmp(&b.func))
    });
    let by_total: Vec<CpuFrameRow> = rows
        .into_iter()
        .filter(|r| r.func != "(idle)")
        .take(20)
        .collect();

    let active_us = total_sampled_us.saturating_sub(idle_us);
    CpuProfileSummary {
        profile_wall_us,
        active_us,
        idle_us,
        gc_us,
        program_us,
        sample_count,
        by_self,
        by_total,
    }
}

fn emit_cpu_summary(stage: &str, s: &CpuProfileSummary) {
    use std::io::Write;
    let stderr = std::io::stderr();
    let mut w = stderr.lock();
    let denom = s.active_us.max(1) as f64;

    if is_json() {
        let to_j = |rows: &[CpuFrameRow]| -> Vec<serde_json::Value> {
            rows.iter()
                .map(|r| {
                    serde_json::json!({
                        "fn": r.func,
                        "src": r.source,
                        "line": r.line,
                        "self_ms": (r.self_us as f64) / 1000.0,
                        "total_ms": (r.total_us as f64) / 1000.0,
                    })
                })
                .collect()
        };
        let payload = serde_json::json!({
            "kind": "v8_cpu_profile",
            "stage": stage,
            "samples": s.sample_count,
            "wall_ms": (s.profile_wall_us as f64) / 1000.0,
            "active_ms": (s.active_us as f64) / 1000.0,
            "idle_ms": (s.idle_us as f64) / 1000.0,
            "gc_ms": (s.gc_us as f64) / 1000.0,
            "program_ms": (s.program_us as f64) / 1000.0,
            "top_self": to_j(&s.by_self),
            "top_total": to_j(&s.by_total),
        });
        let _ = writeln!(w, "[CHROMIA_PROFILE_JSON] {payload}");
        return;
    }

    let _ = writeln!(
        w,
        "[CHROMIA_PROFILE] -- V8 CpuProfiler ({stage}): samples={} wall={:.1}ms active={:.1}ms idle={:.1}ms gc={:.1}ms program={:.1}ms --",
        s.sample_count,
        s.profile_wall_us as f64 / 1000.0,
        s.active_us as f64 / 1000.0,
        s.idle_us as f64 / 1000.0,
        s.gc_us as f64 / 1000.0,
        s.program_us as f64 / 1000.0,
    );
    let _ = writeln!(
        w,
        "[CHROMIA_PROFILE]   Top-30 by self_ms (active% excludes (idle)):"
    );
    for r in &s.by_self {
        let pct = if r.func == "(idle)" {
            0.0
        } else {
            (r.self_us as f64) * 100.0 / denom
        };
        let _ = writeln!(
            w,
            "[CHROMIA_PROFILE]   self {:>7.1}ms ({:>5.1}%)  tot {:>7.1}ms  {:<40}  {}:{}",
            r.self_us as f64 / 1000.0,
            pct,
            r.total_us as f64 / 1000.0,
            r.func,
            r.source,
            r.line,
        );
    }
    let _ = writeln!(w, "[CHROMIA_PROFILE]   Top-20 by total_ms:");
    for r in &s.by_total {
        let pct = (r.total_us as f64) * 100.0 / denom;
        let _ = writeln!(
            w,
            "[CHROMIA_PROFILE]   tot  {:>7.1}ms ({:>5.1}%)  self {:>6.1}ms  {:<40}  {}:{}",
            r.total_us as f64 / 1000.0,
            pct,
            r.self_us as f64 / 1000.0,
            r.func,
            r.source,
            r.line,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_v8_profile_aggregates_self_total_and_sanitizes_urls() {
        let sample = serde_json::json!({
            "startTime": 1_000_000,
            "endTime": 1_010_000,
            "nodes": [
                { "id": 1, "callFrame": { "functionName": "(root)", "url": "", "lineNumber": -1 }, "children": [2, 4] },
                { "id": 2, "callFrame": { "functionName": "renderApp", "url": "https://abs.twimg.com/client/main.123.js?secret=abc", "lineNumber": 41 }, "children": [3] },
                { "id": 3, "callFrame": { "functionName": "hotLoop", "url": "https://abs.twimg.com/client/vendor.456.js?k=v", "lineNumber": 99 }, "children": [] },
                { "id": 4, "callFrame": { "functionName": "(idle)", "url": "", "lineNumber": -1 }, "children": [] }
            ],
            "samples": [3, 3, 2, 4],
            "timeDeltas": [1000, 3000, 2000, 4000]
        });
        let s = summarize_v8_profile(&sample);
        assert_eq!(s.sample_count, 4);
        assert_eq!(s.profile_wall_us, 10_000);
        assert_eq!(s.idle_us, 4_000);
        assert_eq!(s.active_us, 6_000);
        assert_eq!(s.active_us + s.idle_us, s.profile_wall_us);
        assert_eq!(s.by_self[0].func, "hotLoop");
        assert_eq!(s.by_self[0].source, "abs.twimg.com/vendor.456.js");
        assert_eq!(s.by_self[0].line, 100);
        assert_eq!(s.by_self[0].self_us, 4_000);
        assert_eq!(s.by_total[0].func, "renderApp");
        assert_eq!(s.by_total[0].total_us, 6_000);
    }
}
