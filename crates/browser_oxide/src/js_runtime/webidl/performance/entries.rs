//! Native `PerformanceEntry`, `PerformanceMark`, and `PerformanceMeasure`
//! bindings plus shared data structures for resource/navigation timing entries.
//!
//! All JS-valued `detail` payloads live strictly in `v8::Private` slots on
//! the entry object (zero `v8::Global` GC-cycle roots).

use super::{read_now_ms, structured_clone_value, try_get_opt_f64, try_get_prop};
use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_ENTRY_DETAIL: &str = "__bo_perf_entry_detail__";

/// Core fields shared by every `PerformanceEntry` subtype.
#[derive(Debug, Clone)]
pub(crate) struct PerfEntryData {
    pub name: String,
    pub entry_type: String,
    pub start_time: f64,
    pub duration: f64,
    pub resource: Option<ResourceTimingData>,
    pub navigation: Option<NavTimingData>,
}

/// Resource timing metrics carried by `PerformanceResourceTiming` (and
/// inherited by `PerformanceNavigationTiming`).
#[derive(Debug, Clone)]
pub(crate) struct ResourceTimingData {
    pub initiator_type: String,
    pub delivery_type: String,
    pub next_hop_protocol: String,
    pub render_blocking_status: String,
    pub content_type: String,
    pub worker_start: f64,
    pub redirect_start: f64,
    pub redirect_end: f64,
    pub fetch_start: f64,
    pub domain_lookup_start: f64,
    pub domain_lookup_end: f64,
    pub connect_start: f64,
    pub secure_connection_start: f64,
    pub connect_end: f64,
    pub request_start: f64,
    pub final_response_headers_start: f64,
    pub first_interim_response_start: f64,
    pub response_start: f64,
    pub response_end: f64,
    pub transfer_size: u64,
    pub encoded_body_size: u64,
    pub decoded_body_size: u64,
    pub response_status: u16,
}

/// Document navigation timing metrics carried by `PerformanceNavigationTiming`.
#[derive(Debug, Clone)]
pub(crate) struct NavTimingData {
    pub unload_event_start: f64,
    pub unload_event_end: f64,
    pub dom_interactive: f64,
    pub dom_content_loaded_event_start: f64,
    pub dom_content_loaded_event_end: f64,
    pub dom_complete: f64,
    pub load_event_start: f64,
    pub load_event_end: f64,
    pub nav_type: String,
    pub redirect_count: u16,
    pub activation_start: f64,
    pub critical_ch_restart: f64,
}

/// Register `PerformanceEntry`, `PerformanceMark`, and `PerformanceMeasure`.
pub(crate) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PerformanceEntry)
        .getter("name", entry_name_get)
        .getter("entryType", entry_type_get)
        .getter("startTime", entry_start_time_get)
        .getter("duration", entry_duration_get)
        .method("toJSON", entry_to_json_cb, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::PerformanceMark, mark_ctor_cb, 1)
        .inherit(InterfaceId::PerformanceEntry)
        .getter("detail", entry_detail_get)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PerformanceMeasure)
        .inherit(InterfaceId::PerformanceEntry)
        .getter("detail", entry_detail_get)
        .finish();
}

/// Create a native `PerformanceEntry` (used for paint entries).
pub(crate) fn new_basic_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
    entry_type: String,
    start_time: f64,
    duration: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = PerfEntryData {
        name,
        entry_type,
        start_time,
        duration,
        resource: None,
        navigation: None,
    };
    WebIdlStore::new_instance(scope, InterfaceId::PerformanceEntry, data)
}

/// Create a native `PerformanceMark` instance with `detail` in a `v8::Private` slot.
pub(crate) fn new_mark_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
    start_time: f64,
    detail: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = PerfEntryData {
        name,
        entry_type: "mark".to_string(),
        start_time,
        duration: 0.0,
        resource: None,
        navigation: None,
    };
    let obj = WebIdlStore::new_instance(scope, InterfaceId::PerformanceMark, data)?;
    set_private(scope, obj, PRIV_ENTRY_DETAIL, detail);
    Some(obj)
}

/// Create a native `PerformanceMeasure` instance with `detail` in a `v8::Private` slot.
pub(crate) fn new_measure_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
    start_time: f64,
    duration: f64,
    detail: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = PerfEntryData {
        name,
        entry_type: "measure".to_string(),
        start_time,
        duration,
        resource: None,
        navigation: None,
    };
    let obj = WebIdlStore::new_instance(scope, InterfaceId::PerformanceMeasure, data)?;
    set_private(scope, obj, PRIV_ENTRY_DETAIL, detail);
    Some(obj)
}

/// Create a native `PerformanceResourceTiming` instance.
pub(crate) fn new_resource_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
    start_time: f64,
    duration: f64,
    resource: ResourceTimingData,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = PerfEntryData {
        name,
        entry_type: "resource".to_string(),
        start_time,
        duration,
        resource: Some(resource),
        navigation: None,
    };
    WebIdlStore::new_instance(scope, InterfaceId::PerformanceResourceTiming, data)
}

/// Create a native `PerformanceNavigationTiming` instance (Window-only).
pub(crate) fn new_navigation_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
    duration: f64,
    resource: ResourceTimingData,
    navigation: NavTimingData,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = PerfEntryData {
        name,
        entry_type: "navigation".to_string(),
        start_time: 0.0,
        duration,
        resource: Some(resource),
        navigation: Some(navigation),
    };
    WebIdlStore::new_instance(scope, InterfaceId::PerformanceNavigationTiming, data)
}

/// Read `(name, entry_type)` metadata from a native `PerformanceEntry` instance.
pub(crate) fn read_entry_meta(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<(String, String)> {
    WebIdlStore::with_state::<PerfEntryData, _>(scope, val, InterfaceId::PerformanceEntry, |d| {
        (d.name.clone(), d.entry_type.clone())
    })
}

/// Read `startTime` from a native `PerformanceEntry` instance.
pub(crate) fn read_entry_start_time(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<f64> {
    WebIdlStore::with_state::<PerfEntryData, _>(scope, val, InterfaceId::PerformanceEntry, |d| {
        d.start_time
    })
}

/// Helper to read `PerfEntryData` off `args.this()`.
pub(crate) fn with_entry<R>(
    scope: &v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    f: impl FnOnce(&PerfEntryData) -> R,
) -> Option<R> {
    WebIdlStore::with_state::<PerfEntryData, _>(
        scope,
        args.this().into(),
        InterfaceId::PerformanceEntry,
        f,
    )
}

pub(crate) fn set_json_str(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: &str) {
    if let (Some(key), Some(val)) = (v8_str(scope, k), v8_str(scope, v)) {
        obj.set(scope, key.into(), val.into());
    }
}

pub(crate) fn set_json_f64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: f64) {
    if let Some(key) = v8_str(scope, k) {
        let val = v8::Number::new(scope, v);
        obj.set(scope, key.into(), val.into());
    }
}

pub(crate) fn set_json_u64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: u64) {
    set_json_f64(scope, obj, k, v as f64);
}

pub(crate) fn populate_base_json(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    d: &PerfEntryData,
) {
    set_json_str(scope, obj, "name", &d.name);
    set_json_str(scope, obj, "entryType", &d.entry_type);
    set_json_f64(scope, obj, "startTime", d.start_time);
    set_json_f64(scope, obj, "duration", d.duration);
}

fn mark_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "PerformanceMark") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'PerformanceMark': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };

    let mut start_time = read_now_ms(scope, 0.0);
    let mut detail: v8::Local<v8::Value> = v8::null(scope).into();

    let opt_arg = args.get(1);
    if !opt_arg.is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(opt_arg) else {
            throw_type_error(
                scope,
                "Failed to construct 'PerformanceMark': The provided value is not of type 'PerformanceMarkOptions'.",
            );
            return;
        };
        let Ok(st_opt) = try_get_opt_f64(scope, opts, "startTime") else {
            return;
        };
        if let Some(st) = st_opt {
            if !st.is_finite() || st < 0.0 {
                throw_type_error(
                    scope,
                    "Failed to construct 'PerformanceMark': PerformanceMark cannot have a negative startTime.",
                );
                return;
            }
            start_time = st;
        }
        let Ok(d_opt) = try_get_prop(scope, opts, "detail") else {
            return;
        };
        if let Some(d) = d_opt {
            let Some(cloned) = structured_clone_value(scope, d) else {
                return;
            };
            detail = cloned;
        }
    }

    let data = PerfEntryData {
        name,
        entry_type: "mark".to_string(),
        start_time,
        duration: 0.0,
        resource: None,
        navigation: None,
    };
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::PerformanceMark, data).is_none() {
        throw_type_error(scope, "Failed to construct 'PerformanceMark'");
        return;
    }
    set_private(scope, this, PRIV_ENTRY_DETAIL, detail);
    rv.set(this.into());
}

fn entry_name_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = with_entry(scope, &args, |d| d.name.clone()) {
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn entry_type_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = with_entry(scope, &args, |d| d.entry_type.clone()) {
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn entry_start_time_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(n) = with_entry(scope, &args, |d| d.start_time) {
        rv.set_double(n);
    }
}

fn entry_duration_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(n) = with_entry(scope, &args, |d| d.duration) {
        rv.set_double(n);
    }
}

fn entry_detail_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_ENTRY_DETAIL) {
        Some(v) if !v.is_undefined() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn entry_to_json_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(data) = with_entry(scope, &args, Clone::clone) else {
        return;
    };
    let obj = v8::Object::new(scope);
    populate_base_json(scope, obj, &data);
    if matches!(
        WebIdlStore::unwrap_handle(scope, args.this().into(), InterfaceId::PerformanceEntry)
            .map(|(id, _)| id),
        Some(InterfaceId::PerformanceMark | InterfaceId::PerformanceMeasure)
    ) {
        let detail = get_private(scope, args.this(), PRIV_ENTRY_DETAIL)
            .filter(|v| !v.is_undefined())
            .unwrap_or_else(|| v8::null(scope).into());
        if let Some(key) = v8_str(scope, "detail") {
            obj.set(scope, key.into(), detail);
        }
    }
    rv.set(obj.into());
}
