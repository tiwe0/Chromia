//! Zero-overhead-when-disabled runtime performance profiler for Chromia.
//!
//! Activated strictly via environment variables (cached once in `OnceLock`):
//! - `CHROMIA_PROFILE=1` / `text` (or `CHROMIA_PROFILE_HYDRATE=1`): human-readable
//!   `[CHROMIA_PROFILE]` phase, thread-CPU, hot-op, event-type, network-connect,
//!   and script report to `stderr` (zero `SIGPROF` thread overhead — safe on
//!   multi-tab servers & seccomp containers).
//! - `CHROMIA_PROFILE=json`: structured single-line `[CHROMIA_PROFILE_JSON]`
//!   phase/op/event/net payloads to `stderr` (zero `SIGPROF` overhead).
//! - `CHROMIA_PROFILE=cpu` (or `CHROMIA_PROFILE_CPU=1`): attaches V8 1 kHz
//!   `CpuProfiler` + top-level phase timings without per-op timer overhead.
//! - `CHROMIA_PROFILE=full`: human-readable phase/op/event/net + V8 `CpuProfiler`.
//! - `CHROMIA_PROFILE=json+cpu` (or `CHROMIA_PROFILE=json` + `CHROMIA_PROFILE_CPU=1`):
//!   structured JSON phase/op/event/net + V8 `CpuProfiler`.
//!
//! Safety & privacy guarantees:
//! - Zero `unsafe` code; 100% cross-OS (`Linux`, `macOS`, `Windows`). Linux uses
//!   safe `/proc/thread-self/schedstat` & `/proc/self/stat` reads for thread/proc
//!   CPU accounting; macOS/Windows report `0` for kernel CPU counters while
//!   retaining full wall-clock and V8 `CpuProfiler` sampling.
//! - Zero PII: every URL is reduced to `host` or `host/basename` with path
//!   segments, `?query` strings, `#fragments`, and credentials stripped.

#[path = "perf_profile_fmt.rs"]
mod fmt;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileMode {
    Off,
    Text,
    Json,
    CpuOnly,
    Full,
    JsonFull,
}

/// Pure env-value parser for profiling mode (unit-testable without mutating
/// process environment variables).
pub(crate) fn parse_profile_mode(
    chromia_profile: Option<&str>,
    hydrate_flag: bool,
    cpu_flag: bool,
) -> ProfileMode {
    if let Some(val) = chromia_profile {
        let v = val.trim().to_ascii_lowercase();
        match v.as_str() {
            "" | "0" | "false" | "off" | "no" => {}
            "json" => {
                return if cpu_flag {
                    ProfileMode::JsonFull
                } else {
                    ProfileMode::Json
                };
            }
            "json+cpu" | "cpu+json" => return ProfileMode::JsonFull,
            "cpu" => return ProfileMode::CpuOnly,
            "full" => return ProfileMode::Full,
            _ => {
                return if cpu_flag {
                    ProfileMode::Full
                } else {
                    ProfileMode::Text
                };
            }
        }
    }
    match (hydrate_flag, cpu_flag) {
        (true, true) => ProfileMode::Full,
        (true, false) => ProfileMode::Text,
        (false, true) => ProfileMode::CpuOnly,
        (false, false) => ProfileMode::Off,
    }
}

#[inline(always)]
pub(crate) fn mode() -> ProfileMode {
    static MODE: OnceLock<ProfileMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let main = std::env::var("CHROMIA_PROFILE").ok();
        parse_profile_mode(
            main.as_deref(),
            std::env::var_os("CHROMIA_PROFILE_HYDRATE").is_some(),
            std::env::var_os("CHROMIA_PROFILE_CPU").is_some(),
        )
    })
}

/// Returns `true` iff any profiling mode is active (single atomic load when off).
#[inline(always)]
pub(crate) fn is_enabled() -> bool {
    mode() != ProfileMode::Off
}

/// Returns `true` iff per-op fine-grained timing hooks should record samples.
#[inline(always)]
pub(crate) fn ops_enabled() -> bool {
    matches!(
        mode(),
        ProfileMode::Text | ProfileMode::Json | ProfileMode::Full | ProfileMode::JsonFull
    )
}

/// Returns `true` iff V8 `CpuProfiler` sampling should attach to new runtimes.
/// Opt-in only (`cpu`, `full`, `json+cpu`, or `CHROMIA_PROFILE_CPU=1`) so
/// phase/op profiling (`1`/`text`/`json`) stays free of 1 kHz `SIGPROF` signals.
#[inline(always)]
pub(crate) fn cpu_enabled() -> bool {
    matches!(
        mode(),
        ProfileMode::CpuOnly | ProfileMode::Full | ProfileMode::JsonFull
    )
}

/// Returns `true` iff JSON line output was requested (`json` / `json+cpu`).
#[inline(always)]
pub(crate) fn is_json() -> bool {
    matches!(mode(), ProfileMode::Json | ProfileMode::JsonFull)
}

/// Sanitize a URL to host-only (never leaks paths, queries, handles, or tokens).
pub(crate) fn sanitize_host(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "<url>".to_string())
}

/// Sanitize a script/resource URL to `host/basename` (or bare `basename` /
/// `<inline>`), stripping all intermediate path segments, `?query`, `#fragment`,
/// and credentials, capped at 64 ASCII bytes.
pub(crate) fn sanitize_host_basename(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "<inline>".to_string();
    }
    if let Ok(u) = url::Url::parse(trimmed) {
        match u.scheme() {
            "data" => return "<data>".to_string(),
            "blob" => return "<blob>".to_string(),
            "javascript" | "about" => return "<inline>".to_string(),
            _ => {}
        }
        let host = u.host_str().unwrap_or("");
        let base = u.path().rsplit('/').next().unwrap_or("").trim();
        let combined = match (host.is_empty(), base.is_empty()) {
            (false, false) => format!("{host}/{base}"),
            (false, true) => host.to_string(),
            (true, false) => base.to_string(),
            (true, true) => "<inline>".to_string(),
        };
        return combined
            .chars()
            .filter(|c| c.is_ascii_graphic())
            .take(64)
            .collect();
    }
    let lower_prefix: String = trimmed
        .chars()
        .take(12)
        .collect::<String>()
        .to_ascii_lowercase();
    if lower_prefix.starts_with("data:") {
        return "<data>".to_string();
    }
    if lower_prefix.starts_with("blob:") {
        return "<blob>".to_string();
    }
    if lower_prefix.starts_with("javascript:") || lower_prefix.starts_with("about:") {
        return "<inline>".to_string();
    }
    let no_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let base = no_query.rsplit('/').next().unwrap_or(no_query).trim();
    if base.is_empty() {
        return "<inline>".to_string();
    }
    base.chars()
        .filter(|c| c.is_ascii_graphic())
        .take(64)
        .collect()
}

/// Current OS thread CPU execution time in microseconds (Linux `/proc` safe read;
/// returns `0` on non-Linux targets with zero `unsafe`).
#[cfg(target_os = "linux")]
pub(crate) fn thread_cpu_us() -> u64 {
    let Ok(s) = std::fs::read_to_string("/proc/thread-self/schedstat") else {
        return 0;
    };
    s.split_ascii_whitespace()
        .next()
        .and_then(|tok| tok.parse::<u64>().ok())
        .map(|ns| ns / 1_000)
        .unwrap_or(0)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn thread_cpu_us() -> u64 {
    0
}

/// Current process total CPU time (all threads) in milliseconds (Linux `/proc`
/// safe read; returns `0` on non-Linux targets with zero `unsafe`).
#[cfg(target_os = "linux")]
pub(crate) fn proc_cpu_ms() -> u64 {
    let Ok(s) = std::fs::read_to_string("/proc/self/stat") else {
        return 0;
    };
    let Some((_, rest)) = s.rsplit_once(')') else {
        return 0;
    };
    let mut fields = rest.split_ascii_whitespace();
    let utime = fields
        .nth(11)
        .and_then(|t| t.parse::<u64>().ok())
        .unwrap_or(0);
    let stime = fields
        .next()
        .and_then(|t| t.parse::<u64>().ok())
        .unwrap_or(0);
    (utime + stime) * 10
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn proc_cpu_ms() -> u64 {
    0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum OpKind {
    LayoutFull = 0,
    LayoutIncr,
    InitUpdateCachedRules,
    EnsureDocRulesHit,
    EnsureDocRulesParseCss,
    EnsureDocRulesCompileIdx,
    CssomInsertRule,
    CssomEnsureRuleList,
    CssomSyncBackDocSheet,
    CssomSerializeRuleList,
    CssomParseRules,
    GetComputedStyle,
    WriteInlineDecls,
    QuerySelector,
    ElementMatches,
    DomCreateElement,
    DomSetAttr,
    DomTreeMut,
    DomNotifyInserted,
    DomInnerHtml,
    DomDispatchEvent,
    V8WrapNodeHit,
    V8WrapNodeMiss,
    MutationObserverNotify,
    DynScriptCompile,
    DynScriptRun,
    DynStylesheetAdd,
    EsModuleFetch,
    TimerFireCb,
    RunEventLoopTick,
    OpFetch,
    OpFetchResourceAsync,
    OpNetFetchSync,
}

impl OpKind {
    pub(crate) const COUNT: usize = 33;

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::LayoutFull => "layout_full",
            Self::LayoutIncr => "layout_incr",
            Self::InitUpdateCachedRules => "init_update_cached_rules",
            Self::EnsureDocRulesHit => "ensure_doc_rules_hit",
            Self::EnsureDocRulesParseCss => "ensure_doc_rules_parse_css",
            Self::EnsureDocRulesCompileIdx => "ensure_doc_rules_compile_idx",
            Self::CssomInsertRule => "cssom_insert_rule",
            Self::CssomEnsureRuleList => "cssom_ensure_rule_list",
            Self::CssomSyncBackDocSheet => "cssom_sync_back_doc_sheet",
            Self::CssomSerializeRuleList => "cssom_serialize_rule_list",
            Self::CssomParseRules => "cssom_parse_rules",
            Self::GetComputedStyle => "get_computed_style",
            Self::WriteInlineDecls => "write_inline_decls",
            Self::QuerySelector => "query_selector",
            Self::ElementMatches => "element_matches",
            Self::DomCreateElement => "dom_create_element",
            Self::DomSetAttr => "dom_set_attr",
            Self::DomTreeMut => "dom_tree_mut",
            Self::DomNotifyInserted => "dom_notify_inserted",
            Self::DomInnerHtml => "dom_inner_html",
            Self::DomDispatchEvent => "dom_dispatch_event",
            Self::V8WrapNodeHit => "v8_wrap_node_hit",
            Self::V8WrapNodeMiss => "v8_wrap_node_miss",
            Self::MutationObserverNotify => "mutation_observer_notify",
            Self::DynScriptCompile => "dyn_script_compile",
            Self::DynScriptRun => "dyn_script_run",
            Self::DynStylesheetAdd => "dyn_stylesheet_add",
            Self::EsModuleFetch => "es_module_fetch",
            Self::TimerFireCb => "timer_fire_cb",
            Self::RunEventLoopTick => "run_event_loop_tick",
            Self::OpFetch => "op_fetch",
            Self::OpFetchResourceAsync => "op_fetch_resource_async",
            Self::OpNetFetchSync => "op_net_fetch_sync",
        }
    }

    pub(crate) const ALL: [OpKind; Self::COUNT] = [
        Self::LayoutFull,
        Self::LayoutIncr,
        Self::InitUpdateCachedRules,
        Self::EnsureDocRulesHit,
        Self::EnsureDocRulesParseCss,
        Self::EnsureDocRulesCompileIdx,
        Self::CssomInsertRule,
        Self::CssomEnsureRuleList,
        Self::CssomSyncBackDocSheet,
        Self::CssomSerializeRuleList,
        Self::CssomParseRules,
        Self::GetComputedStyle,
        Self::WriteInlineDecls,
        Self::QuerySelector,
        Self::ElementMatches,
        Self::DomCreateElement,
        Self::DomSetAttr,
        Self::DomTreeMut,
        Self::DomNotifyInserted,
        Self::DomInnerHtml,
        Self::DomDispatchEvent,
        Self::V8WrapNodeHit,
        Self::V8WrapNodeMiss,
        Self::MutationObserverNotify,
        Self::DynScriptCompile,
        Self::DynScriptRun,
        Self::DynStylesheetAdd,
        Self::EsModuleFetch,
        Self::TimerFireCb,
        Self::RunEventLoopTick,
        Self::OpFetch,
        Self::OpFetchResourceAsync,
        Self::OpNetFetchSync,
    ];
}

#[derive(Default, Clone, Copy)]
pub(super) struct OpStat {
    pub(super) calls: u64,
    pub(super) wall_us: u64,
    pub(super) bytes: u64,
}

#[derive(Default, Clone, Copy)]
pub(super) struct EventDispatchStat {
    pub(super) calls: u64,
    pub(super) total_us: u64,
    pub(super) js_listener_us: u64,
}

pub(super) struct PhaseEntry {
    pub(super) name: &'static str,
    pub(super) wall_us: u64,
    pub(super) thread_cpu_us: u64,
    pub(super) proc_cpu_ms: u64,
    pub(super) detail: String,
}

pub(super) struct ScriptEntry {
    pub(super) label: String,
    pub(super) bytes: usize,
    pub(super) wall_us: u64,
    pub(super) aux_us: u64,
}

pub(super) struct NetConnectEntry {
    pub(super) host: String,
    pub(super) step: &'static str,
    pub(super) wall_us: u64,
    pub(super) detail: String,
}

static NET_CONNECTS: Mutex<Vec<NetConnectEntry>> = Mutex::new(Vec::new());

pub(super) struct PerfProfState {
    pub(super) host: String,
    pub(super) nav_t0: Instant,
    pub(super) nav_thread_cpu0: u64,
    pub(super) nav_proc_cpu0: u64,
    pub(super) phases: Vec<PhaseEntry>,
    pub(super) ops: [OpStat; OpKind::COUNT],
    pub(super) events: HashMap<String, EventDispatchStat>,
    pub(super) init_scripts: Vec<ScriptEntry>,
    pub(super) dyn_scripts: Vec<ScriptEntry>,
    pub(super) el_cpu_us: u64,
}

impl Default for PerfProfState {
    fn default() -> Self {
        Self {
            host: String::new(),
            nav_t0: Instant::now(),
            nav_thread_cpu0: 0,
            nav_proc_cpu0: 0,
            phases: Vec::new(),
            ops: [OpStat::default(); OpKind::COUNT],
            events: HashMap::new(),
            init_scripts: Vec::new(),
            dyn_scripts: Vec::new(),
            el_cpu_us: 0,
        }
    }
}

thread_local! {
    static STATE: RefCell<PerfProfState> = RefCell::new(PerfProfState::default());
}

pub(crate) fn reset(url: &str) {
    if !is_enabled() {
        return;
    }
    let host = sanitize_host(url);
    let t0 = Instant::now();
    let tc0 = thread_cpu_us();
    let pc0 = proc_cpu_ms();
    if let Ok(mut net) = NET_CONNECTS.lock() {
        net.clear();
    }
    STATE.with(|cell| {
        *cell.borrow_mut() = PerfProfState {
            host,
            nav_t0: t0,
            nav_thread_cpu0: tc0,
            nav_proc_cpu0: pc0,
            ..Default::default()
        };
    });
}

pub(crate) struct PhaseGuard {
    name: &'static str,
    t0: Option<Instant>,
    tc0: u64,
    pc0: u64,
    detail: String,
}

impl PhaseGuard {
    pub(crate) fn start(name: &'static str) -> Self {
        if !is_enabled() {
            return Self {
                name,
                t0: None,
                tc0: 0,
                pc0: 0,
                detail: String::new(),
            };
        }
        Self {
            name,
            t0: Some(Instant::now()),
            tc0: thread_cpu_us(),
            pc0: proc_cpu_ms(),
            detail: String::new(),
        }
    }

    /// Lazily evaluate and attach phase detail ONLY when profiling is active
    /// (zero allocations or scans when `CHROMIA_PROFILE` is unset).
    #[inline(always)]
    pub(crate) fn set_detail_with(&mut self, f: impl FnOnce() -> String) {
        if self.t0.is_some() {
            self.detail = f();
        }
    }
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        let Some(t0) = self.t0 else {
            return;
        };
        let wall_us = t0.elapsed().as_micros() as u64;
        let tc = thread_cpu_us().saturating_sub(self.tc0);
        let pc = proc_cpu_ms().saturating_sub(self.pc0);
        let name = self.name;
        let detail = std::mem::take(&mut self.detail);
        STATE.with(|cell| {
            cell.borrow_mut().phases.push(PhaseEntry {
                name,
                wall_us,
                thread_cpu_us: tc,
                proc_cpu_ms: pc,
                detail,
            });
        });
    }
}

pub(crate) struct OpGuard {
    kind: OpKind,
    t0: Option<Instant>,
}

#[inline(always)]
pub(crate) fn scope(kind: OpKind) -> OpGuard {
    if !ops_enabled() {
        return OpGuard { kind, t0: None };
    }
    OpGuard {
        kind,
        t0: Some(Instant::now()),
    }
}

impl Drop for OpGuard {
    #[inline(always)]
    fn drop(&mut self) {
        let Some(t0) = self.t0 else {
            return;
        };
        let us = t0.elapsed().as_micros() as u64;
        let idx = self.kind as usize;
        STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            st.ops[idx].calls += 1;
            st.ops[idx].wall_us += us;
        });
    }
}

#[inline(always)]
pub(crate) fn record_op_bytes(kind: OpKind, bytes: u64) {
    if !ops_enabled() {
        return;
    }
    let idx = kind as usize;
    STATE.with(|cell| {
        cell.borrow_mut().ops[idx].bytes += bytes;
    });
}

#[inline(always)]
pub(crate) fn record_op_hit(kind: OpKind) {
    if !ops_enabled() {
        return;
    }
    let idx = kind as usize;
    STATE.with(|cell| {
        cell.borrow_mut().ops[idx].calls += 1;
    });
}

#[inline(always)]
pub(crate) fn record_el_cpu_us(cpu_us: u64) {
    if !ops_enabled() {
        return;
    }
    STATE.with(|cell| {
        cell.borrow_mut().el_cpu_us += cpu_us;
    });
}

#[inline(always)]
pub(crate) fn record_event_dispatch(event_type: &str, total_us: u64, js_listener_us: u64) {
    if !ops_enabled() {
        return;
    }
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if let Some(entry) = st.events.get_mut(event_type) {
            entry.calls += 1;
            entry.total_us += total_us;
            entry.js_listener_us += js_listener_us;
        } else {
            st.events.insert(
                event_type.to_string(),
                EventDispatchStat {
                    calls: 1,
                    total_us,
                    js_listener_us,
                },
            );
        }
    });
}

pub(crate) fn record_net_connect(host: &str, step: &'static str, wall_us: u64, detail: String) {
    if !ops_enabled() {
        return;
    }
    if let Ok(mut net) = NET_CONNECTS.lock()
        && net.len() < 256
    {
        net.push(NetConnectEntry {
            host: host
                .chars()
                .filter(|c| c.is_ascii_graphic())
                .take(64)
                .collect(),
            step,
            wall_us,
            detail,
        });
    }
}

pub(crate) fn record_init_script(raw_name: &str, bytes: usize, wall_us: u64, cpu_us: u64) {
    if !ops_enabled() {
        return;
    }
    let label = sanitize_host_basename(raw_name);
    STATE.with(|cell| {
        cell.borrow_mut().init_scripts.push(ScriptEntry {
            label,
            bytes,
            wall_us,
            aux_us: cpu_us,
        });
    });
}

pub(crate) fn record_dyn_script(raw_name: &str, bytes: usize, compile_us: u64, run_us: u64) {
    if !ops_enabled() {
        return;
    }
    let label = sanitize_host_basename(raw_name);
    STATE.with(|cell| {
        cell.borrow_mut().dyn_scripts.push(ScriptEntry {
            label,
            bytes,
            wall_us: compile_us + run_us,
            aux_us: compile_us,
        });
    });
}

pub(crate) fn dump(stage: &str) {
    if !is_enabled() {
        return;
    }
    let total_tc_now = thread_cpu_us();
    let total_pc_now = proc_cpu_ms();
    let net_snap: Vec<NetConnectEntry> = NET_CONNECTS
        .lock()
        .map(|v| {
            v.iter()
                .map(|e| NetConnectEntry {
                    host: e.host.clone(),
                    step: e.step,
                    wall_us: e.wall_us,
                    detail: e.detail.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    STATE.with(|cell| {
        let st = cell.borrow();
        fmt::emit_profile(stage, &st, &net_snap, total_tc_now, total_pc_now);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_profile_mode_honors_env_precedence_and_defaults_off() {
        let cases = [
            (None, false, false, ProfileMode::Off),
            (Some("0"), false, false, ProfileMode::Off),
            (Some("off"), false, false, ProfileMode::Off),
            (Some("1"), false, false, ProfileMode::Text),
            (Some("text"), false, false, ProfileMode::Text),
            (Some("json"), false, false, ProfileMode::Json),
            (Some("CPU"), false, false, ProfileMode::CpuOnly),
            (Some("full"), false, false, ProfileMode::Full),
            (Some("json+cpu"), false, false, ProfileMode::JsonFull),
            (Some("cpu+json"), false, false, ProfileMode::JsonFull),
            (Some("json"), false, true, ProfileMode::JsonFull),
            (Some("1"), false, true, ProfileMode::Full),
            (None, true, false, ProfileMode::Text),
            (None, true, true, ProfileMode::Full),
            (None, false, true, ProfileMode::CpuOnly),
        ];
        for (p, h, c, expected) in cases {
            assert_eq!(parse_profile_mode(p, h, c), expected, "({p:?},{h},{c})");
        }
    }

    #[test]
    fn sanitize_strips_paths_queries_fragments_and_credentials() {
        assert_eq!(
            sanitize_host_basename(
                "https://user:secret@abs.twimg.com/responsive-web/client-web/main.abc123.js?token=xyz#hash"
            ),
            "abs.twimg.com/main.abc123.js"
        );
        assert_eq!(
            sanitize_host("https://x.com/home?auth_token=secret"),
            "x.com"
        );
        assert_eq!(sanitize_host_basename(""), "<inline>");
        assert_eq!(
            sanitize_host_basename("data:text/javascript,const secret='tok'"),
            "<data>"
        );
        assert_eq!(
            sanitize_host_basename("javascript:alert('secret')"),
            "<inline>"
        );
        assert_eq!(sanitize_host_basename("about:blank"), "<inline>");
        assert_eq!(
            sanitize_host_basename("blob:https://x.com/550e8400-e29b-41d4"),
            "<blob>"
        );
    }

    #[test]
    fn disabled_mode_guards_are_zero_op_and_json_formats_cleanly() {
        // Default test process has no CHROMIA_PROFILE* env var set.
        assert!(!is_enabled());
        assert!(!ops_enabled());
        assert!(!cpu_enabled());
        let _p = PhaseGuard::start("noop");
        let _o = scope(OpKind::LayoutFull);
        record_event_dispatch("message", 100, 90);
        record_net_connect("x.com", "tls", 500, "alpn=h2".to_string());

        // Exercise event aggregation & JSON serialization directly on state.
        let mut st = PerfProfState {
            host: sanitize_host("https://x.com/home?secret=token"),
            ..Default::default()
        };
        st.phases.push(PhaseEntry {
            name: "initial_html_fetch",
            wall_us: 12_500,
            thread_cpu_us: 1_200,
            proc_cpu_ms: 10,
            detail: "status=200".to_string(),
        });
        st.ops[OpKind::LayoutFull as usize] = OpStat {
            calls: 2,
            wall_us: 4_500,
            bytes: 0,
        };
        st.events.insert(
            "message".to_string(),
            EventDispatchStat {
                calls: 3,
                total_us: 10_000,
                js_listener_us: 9_400,
            },
        );
        let net = vec![NetConnectEntry {
            host: "x.com".to_string(),
            step: "tls",
            wall_us: 615_000,
            detail: "alpn=h2".to_string(),
        }];
        let mut buf: Vec<u8> = Vec::new();
        fmt::emit_json(&mut buf, "navigate_done", &st, &net, 12.5, 1.2, 10);
        let line = String::from_utf8(buf).unwrap();
        let json_str = line
            .trim()
            .strip_prefix("[CHROMIA_PROFILE_JSON] ")
            .expect("JSON prefix");
        assert!(!json_str.contains("secret"));
        let val: serde_json::Value = serde_json::from_str(json_str).unwrap();
        assert_eq!(val["kind"], "phase_profile");
        assert_eq!(val["stage"], "navigate_done");
        assert_eq!(val["host"], "x.com");
        assert_eq!(val["events"][0]["type"], "message");
        assert_eq!(val["events"][0]["calls"], 3);
        assert_eq!(val["events"][0]["js_ms"], 9.4);
        assert_eq!(val["events"][0]["rust_ms"], 0.6);
        assert_eq!(val["net_connects"][0]["step"], "tls");
    }
}
