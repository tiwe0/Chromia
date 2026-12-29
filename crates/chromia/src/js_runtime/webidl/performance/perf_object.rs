//! Native `Performance` interface (inherits `EventTarget`), core state,
//! singleton installation, warm-reuse reset, clock accessors, `memory`,
//! `timing`, `navigation`, `eventCounts`, `onresourcetimingbufferfull`,
//! and `toJSON`.
//!
//! Safety invariants:
//! - ZERO `v8::Global` handles held in Rust state: user timing `detail` values,
//!   `onresourcetimingbufferfull` handlers, and cached `eventCounts` live in
//!   `v8::Private` slots / private `v8::Map` on the `Performance` instance.
//! - ZERO `RefCell` borrows held across V8/JS execution.

use super::timeline::{
    perf_clear_resource_timings_cb, perf_get_entries_by_name_cb, perf_get_entries_by_type_cb,
    perf_get_entries_cb, perf_set_resource_buffer_size_cb,
};
use super::user_timing::{
    perf_clear_marks_cb, perf_clear_measures_cb, perf_mark_cb, perf_measure_cb,
};
use super::{anchor_time_origin_ms, is_worker_isolate, read_now_ms, system_unix_ms};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

const PRIV_PERF_INST: &str = "__bo_perf_singleton__";
const PRIV_DETAIL_MAP: &str = "__bo_perf_detail_map__";
const PRIV_ON_RTBF: &str = "__bo_perf_onrtbf__";
const PRIV_EVENT_COUNTS: &str = "__bo_perf_event_counts__";

/// Chrome 147/148/160 `performance.eventCounts` pre-populated keys in exact
/// Chromium `EventTypeNames` insertion order (36 keys).
const EVENT_COUNTS_KEYS: &[&str] = &[
    "pointerdown",
    "touchend",
    "input",
    "keydown",
    "mouseleave",
    "mouseenter",
    "drop",
    "beforeinput",
    "pointerenter",
    "dragend",
    "dragstart",
    "dragenter",
    "dragover",
    "dragleave",
    "drag",
    "pointerout",
    "pointerleave",
    "pointercancel",
    "pointermove",
    "pointerup",
    "pointerover",
    "wheel",
    "click",
    "auxclick",
    "contextmenu",
    "dblclick",
    "mousedown",
    "mouseup",
    "mousemove",
    "mouseout",
    "mouseover",
    "keyup",
    "keypress",
    "compositionstart",
    "compositionupdate",
    "compositionend",
];

#[derive(Debug, Clone)]
pub(crate) struct MarkRecord {
    pub id: u64,
    pub name: String,
    pub start_time: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct MeasureRecord {
    pub id: u64,
    pub name: String,
    pub start_time: f64,
    pub duration: f64,
}

pub(crate) struct PerformanceState {
    pub is_worker: bool,
    pub fallback_origin: Instant,
    pub origin_unix_ms: f64,
    pub marks: Vec<MarkRecord>,
    pub measures: Vec<MeasureRecord>,
    next_entry_id: u64,
    pub resource_buffer_size: usize,
    pub resources_cleared: bool,
    pub cleared_rust_timings: usize,
    /// Cached per-realm Chrome 100 KB quantized `(limit, total, used)`.
    pub mem_cache: Option<(u64, u64, u64)>,
}

impl PerformanceState {
    pub(crate) fn new(is_worker: bool, origin_unix_ms: f64) -> Self {
        Self {
            is_worker,
            fallback_origin: Instant::now(),
            origin_unix_ms,
            marks: Vec::new(),
            measures: Vec::new(),
            next_entry_id: 1,
            resource_buffer_size: 250,
            resources_cleared: false,
            cleared_rust_timings: 0,
            mem_cache: None,
        }
    }

    pub(crate) fn fallback_now_ms(&self) -> f64 {
        self.fallback_origin.elapsed().as_secs_f64() * 1000.0
    }

    pub(crate) fn alloc_entry_id(&mut self) -> u64 {
        let id = self.next_entry_id;
        self.next_entry_id = self.next_entry_id.wrapping_add(1);
        id
    }
}

/// Register the native `Performance` interface (inheriting `EventTarget`).
pub(crate) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    let mut b = InterfaceBuilder::illegal_constructor(scope, InterfaceId::Performance)
        .inherit(InterfaceId::EventTarget)
        .getter("timeOrigin", perf_time_origin_get)
        .getter_setter(
            "onresourcetimingbufferfull",
            perf_on_rtbf_get,
            perf_on_rtbf_set,
        )
        .getter("memory", perf_memory_get)
        .method("now", perf_now_cb, 0)
        .method("mark", perf_mark_cb, 1)
        .method("measure", perf_measure_cb, 1)
        .method("clearMarks", perf_clear_marks_cb, 0)
        .method("clearMeasures", perf_clear_measures_cb, 0)
        .method("clearResourceTimings", perf_clear_resource_timings_cb, 0)
        .method(
            "setResourceTimingBufferSize",
            perf_set_resource_buffer_size_cb,
            1,
        )
        .method("getEntries", perf_get_entries_cb, 0)
        .method("getEntriesByType", perf_get_entries_by_type_cb, 1)
        .method("getEntriesByName", perf_get_entries_by_name_cb, 1)
        .method("toJSON", perf_to_json_cb, 0);

    if !is_worker {
        b = b
            .getter("timing", perf_timing_get)
            .getter("navigation", perf_navigation_get)
            .getter("eventCounts", perf_event_counts_get)
            .getter("interactionCount", perf_interaction_count_get);
    }

    b.finish();
}

/// Look up the canonical native `Performance` singleton cached in a private
/// slot on `globalThis` (resilient even if page JS shadows or deletes
/// `window.performance`).
pub(crate) fn get_canonical_performance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(val) = get_private(scope, global, PRIV_PERF_INST) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::Performance) {
                return Some(obj);
            }
        }
    }
    get_prop(scope, global, "performance")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .filter(|obj| WebIdlStore::is_instance(scope, (*obj).into(), InterfaceId::Performance))
}

/// Context hook creating a fresh realm-distinct `globalThis.performance`
/// singleton with zero own properties (matching Chrome).
pub(crate) fn install_performance_singleton(scope: &mut v8::PinScope) {
    let is_worker = is_worker_isolate(scope);
    let origin_unix_ms = anchor_time_origin_ms(scope);
    let state = Rc::new(RefCell::new(PerformanceState::new(
        is_worker,
        origin_unix_ms,
    )));
    let Some(perf_obj) = WebIdlStore::new_instance(scope, InterfaceId::Performance, state) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    set_private(scope, global, PRIV_PERF_INST, perf_obj.into());
    if let Some(key) = v8_str(scope, "performance") {
        let _ = global.delete(scope, key.into());
        let _ = global.define_own_property(
            scope,
            key.into(),
            perf_obj.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

/// Reset per-document `Performance` state on warm page reuse and restore
/// `globalThis.performance` if page JS shadowed or deleted it.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let Some(perf_obj) = get_canonical_performance(scope) else {
        return;
    };
    if let Some(rc) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
    {
        let mut st = rc.borrow_mut();
        st.marks.clear();
        st.measures.clear();
        st.resource_buffer_size = 250;
        st.resources_cleared = false;
        st.cleared_rust_timings = 0;
        st.mem_cache = None;
    }
    if let Some(val) = get_private(scope, perf_obj, PRIV_DETAIL_MAP) {
        if let Ok(map) = v8::Local::<v8::Map>::try_from(val) {
            map.clear();
        }
    }
    delete_private(scope, perf_obj, PRIV_ON_RTBF);
    delete_private(scope, perf_obj, PRIV_EVENT_COUNTS);
    clear_js_perf_resource_entries(scope);

    // Restore globalThis.performance in case page scripts shadowed or deleted it.
    let global = scope.get_current_context().global(scope);
    if let Some(key) = v8_str(scope, "performance") {
        let _ = global.delete(scope, key.into());
        let _ = global.define_own_property(
            scope,
            key.into(),
            perf_obj.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(crate) fn store_detail(
    scope: &mut v8::PinScope,
    perf_obj: v8::Local<v8::Object>,
    entry_id: u64,
    detail: v8::Local<v8::Value>,
) {
    let map = if let Some(existing) = get_private(scope, perf_obj, PRIV_DETAIL_MAP) {
        if let Ok(m) = v8::Local::<v8::Map>::try_from(existing) {
            m
        } else {
            let m = v8::Map::new(scope);
            set_private(scope, perf_obj, PRIV_DETAIL_MAP, m.into());
            m
        }
    } else {
        let m = v8::Map::new(scope);
        set_private(scope, perf_obj, PRIV_DETAIL_MAP, m.into());
        m
    };
    let key = v8::Number::new(scope, entry_id as f64);
    let _ = map.set(scope, key.into(), detail);
}

pub(crate) fn load_detail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
    entry_id: u64,
) -> v8::Local<'s, v8::Value> {
    if let Some(existing) = get_private(scope, perf_obj, PRIV_DETAIL_MAP) {
        if let Ok(map) = v8::Local::<v8::Map>::try_from(existing) {
            let key = v8::Number::new(scope, entry_id as f64);
            if let Some(v) = map.get(scope, key.into()) {
                if !v.is_undefined() {
                    return v;
                }
            }
        }
    }
    v8::null(scope).into()
}

pub(crate) fn delete_detail(
    scope: &mut v8::PinScope,
    perf_obj: v8::Local<v8::Object>,
    entry_id: u64,
) {
    if let Some(existing) = get_private(scope, perf_obj, PRIV_DETAIL_MAP) {
        if let Ok(map) = v8::Local::<v8::Map>::try_from(existing) {
            let key = v8::Number::new(scope, entry_id as f64);
            let _ = map.delete(scope, key.into());
        }
    }
}

pub(crate) fn clear_js_perf_resource_entries(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(bo_val) = get_prop(scope, global, "_chromia") else {
        return;
    };
    let Ok(bo_obj) = v8::Local::<v8::Object>::try_from(bo_val) else {
        return;
    };
    if let Some(arr_val) = get_prop(scope, bo_obj, "__perfResourceEntries") {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(arr_val) {
            if let Some(k) = v8_str(scope, "length") {
                let z = v8::Integer::new(scope, 0);
                arr.set(scope, k.into(), z.into());
            }
        }
    }
}

pub(crate) fn now_for_perf(scope: &mut v8::PinScope, perf_obj: v8::Local<v8::Object>) -> f64 {
    let fallback =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
            .map(|rc| rc.borrow().fallback_now_ms())
            .unwrap_or(0.0);
    read_now_ms(scope, fallback)
}

pub(crate) fn time_origin_for_perf(
    scope: &mut v8::PinScope,
    perf_obj: v8::Local<v8::Object>,
) -> f64 {
    WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
        .map(|rc| rc.borrow().origin_unix_ms)
        .unwrap_or_else(|| anchor_time_origin_ms(scope))
}

pub(crate) fn read_document_ready_state(scope: &mut v8::PinScope) -> Option<String> {
    let global = scope.get_current_context().global(scope);
    let doc_val = get_prop(scope, global, "document")?;
    let doc_obj = v8::Local::<v8::Object>::try_from(doc_val).ok()?;
    let rs = get_prop(scope, doc_obj, "readyState")?;
    if rs.is_string() {
        to_rust_string(scope, rs)
    } else {
        None
    }
}

pub(crate) fn read_location_href_and_origin(scope: &mut v8::PinScope) -> (String, String) {
    let global = scope.get_current_context().global(scope);
    let Some(loc_val) = get_prop(scope, global, "location") else {
        return ("about:blank".to_string(), "https://example.com".to_string());
    };
    let Ok(loc_obj) = v8::Local::<v8::Object>::try_from(loc_val) else {
        return ("about:blank".to_string(), "https://example.com".to_string());
    };
    let href = get_prop(scope, loc_obj, "href")
        .and_then(|v| to_rust_string(scope, v))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "about:blank".to_string());
    let origin = get_prop(scope, loc_obj, "origin")
        .and_then(|v| to_rust_string(scope, v))
        .filter(|s| !s.is_empty() && s != "null")
        .unwrap_or_else(|| "https://example.com".to_string());
    (href, origin)
}

fn perf_now_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(now_for_perf(scope, args.this()));
}

fn perf_time_origin_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(time_origin_for_perf(scope, args.this()));
}

fn perf_on_rtbf_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_ON_RTBF) {
        Some(v) if v.is_function() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn perf_on_rtbf_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_function() {
        set_private(scope, args.this(), PRIV_ON_RTBF, val);
    } else {
        delete_private(scope, args.this(), PRIV_ON_RTBF);
    }
}

fn perf_memory_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<PerformanceState>(
        scope,
        args.this().into(),
        InterfaceId::Performance,
    ) else {
        return;
    };
    let (limit, total, used) = {
        let mut st = rc.borrow_mut();
        if let Some(cached) = st.mem_cache {
            cached
        } else {
            const Q: f64 = 100_000.0;
            const BASE: f64 = 10_485_760.0; // 10 MiB
            let seed = (system_unix_ms() as u64).wrapping_mul(0x9e37_79b9) as u32;
            let jitter = f64::from(seed % 5_000_000);
            let total = ((BASE + jitter) / Q).round() * Q;
            let used = ((total * 0.85) / Q).round() * Q;
            let triple = (4_294_705_152u64, total as u64, used as u64);
            st.mem_cache = Some(triple);
            triple
        }
    };
    let obj = v8::Object::new(scope);
    set_obj_f64(scope, obj, "jsHeapSizeLimit", limit as f64);
    set_obj_f64(scope, obj, "totalJSHeapSize", total as f64);
    set_obj_f64(scope, obj, "usedJSHeapSize", used as f64);
    rv.set(obj.into());
}

fn perf_interaction_count_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0);
}

fn perf_event_counts_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(cached) = get_private(scope, this, PRIV_EVENT_COUNTS) {
        if cached.is_object() {
            rv.set(cached);
            return;
        }
    }
    let global = scope.get_current_context().global(scope);
    let ec_val: v8::Local<v8::Value> =
        crate::js_runtime::webidl::window_env::new_event_counts(scope, EVENT_COUNTS_KEYS)
            .map(Into::into)
            .or_else(|| {
                get_prop(scope, global, "EventCounts")
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                    .and_then(|ctor| ctor.new_instance(scope, &[]))
                    .map(|inst| {
                        if let Some(inner_val) = get_prop(scope, inst, "_inner") {
                            if let Ok(inner_map) = v8::Local::<v8::Map>::try_from(inner_val) {
                                let zero = v8::Integer::new(scope, 0);
                                for &k in EVENT_COUNTS_KEYS {
                                    if let Some(ks) = v8_str(scope, k) {
                                        let _ = inner_map.set(scope, ks.into(), zero.into());
                                    }
                                }
                            }
                        }
                        inst.into()
                    })
            })
            .unwrap_or_else(|| {
                let map = v8::Map::new(scope);
                let zero = v8::Integer::new(scope, 0);
                for &k in EVENT_COUNTS_KEYS {
                    if let Some(ks) = v8_str(scope, k) {
                        let _ = map.set(scope, ks.into(), zero.into());
                    }
                }
                map.into()
            });
    set_private(scope, this, PRIV_EVENT_COUNTS, ec_val);
    rv.set(ec_val);
}

fn build_timing_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let start = time_origin_for_perf(scope, perf_obj) - 516.0;
    let rs = read_document_ready_state(scope);
    let is_complete = rs.as_deref() != Some("loading") && rs.as_deref() != Some("interactive");
    let is_loading = rs.as_deref() == Some("loading");

    let obj = v8::Object::new(scope);
    set_obj_f64(scope, obj, "navigationStart", start);
    set_obj_f64(scope, obj, "unloadEventStart", 0.0);
    set_obj_f64(scope, obj, "unloadEventEnd", 0.0);
    set_obj_f64(scope, obj, "redirectStart", 0.0);
    set_obj_f64(scope, obj, "redirectEnd", 0.0);
    set_obj_f64(scope, obj, "fetchStart", start);
    set_obj_f64(scope, obj, "domainLookupStart", start + 2.0);
    set_obj_f64(scope, obj, "domainLookupEnd", start + 15.0);
    set_obj_f64(scope, obj, "connectStart", start + 15.0);
    set_obj_f64(scope, obj, "connectEnd", start + 78.0);
    set_obj_f64(scope, obj, "secureConnectionStart", start + 29.0);
    set_obj_f64(scope, obj, "requestStart", start + 78.0);
    set_obj_f64(scope, obj, "responseStart", start + 146.0);
    set_obj_f64(scope, obj, "responseEnd", start + 189.0);
    set_obj_f64(scope, obj, "domLoading", start + 146.0);
    set_obj_f64(
        scope,
        obj,
        "domInteractive",
        if is_loading { 0.0 } else { start + 321.0 },
    );
    set_obj_f64(
        scope,
        obj,
        "domContentLoadedEventStart",
        if is_loading { 0.0 } else { start + 325.0 },
    );
    set_obj_f64(
        scope,
        obj,
        "domContentLoadedEventEnd",
        if is_loading { 0.0 } else { start + 329.0 },
    );
    set_obj_f64(
        scope,
        obj,
        "domComplete",
        if is_complete { start + 512.0 } else { 0.0 },
    );
    set_obj_f64(
        scope,
        obj,
        "loadEventStart",
        if is_complete { start + 512.0 } else { 0.0 },
    );
    set_obj_f64(
        scope,
        obj,
        "loadEventEnd",
        if is_complete { start + 516.0 } else { 0.0 },
    );
    obj
}

fn build_navigation_legacy_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    set_obj_f64(scope, obj, "type", 0.0);
    set_obj_f64(scope, obj, "redirectCount", 0.0);
    set_obj_f64(scope, obj, "TYPE_NAVIGATE", 0.0);
    set_obj_f64(scope, obj, "TYPE_RELOAD", 1.0);
    set_obj_f64(scope, obj, "TYPE_BACK_FORWARD", 2.0);
    set_obj_f64(scope, obj, "TYPE_RESERVED", 255.0);
    obj
}

fn perf_timing_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(build_timing_object(scope, args.this()).into());
}

fn perf_navigation_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(build_navigation_legacy_object(scope).into());
}

fn perf_to_json_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let is_worker =
        WebIdlStore::clone_rc::<PerformanceState>(scope, this.into(), InterfaceId::Performance)
            .map(|rc| rc.borrow().is_worker)
            .unwrap_or_else(|| is_worker_isolate(scope));
    let obj = v8::Object::new(scope);
    let to = time_origin_for_perf(scope, this);
    set_obj_f64(scope, obj, "timeOrigin", to);
    if !is_worker {
        let timing = build_timing_object(scope, this);
        let nav = build_navigation_legacy_object(scope);
        if let Some(k) = v8_str(scope, "timing") {
            obj.set(scope, k.into(), timing.into());
        }
        if let Some(k) = v8_str(scope, "navigation") {
            obj.set(scope, k.into(), nav.into());
        }
    }
    rv.set(obj.into());
}

fn set_obj_f64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: f64) {
    if let Some(key) = v8_str(scope, k) {
        let val = v8::Number::new(scope, v);
        obj.set(scope, key.into(), val.into());
    }
}
