//! Native `[SameObject]` `MemoryInfo`, `PerformanceTiming`, and
//! `PerformanceNavigation` objects and eager Window interface installation.
//!
//! Safety invariants:
//! - ZERO instance-held `v8::Global` handles: cached `[SameObject]` instances
//!   and back-links to the owning `Performance` object live solely in
//!   `v8::Private` slots so V8 traces and reclaims cycles cleanly.
//! - Isolate-level `FunctionTemplate`s for `PerformanceTiming` and
//!   `PerformanceNavigation` are built once per isolate (zero per-realm
//!   reallocation) and installed eagerly on Window realms (including child
//!   iframes) so prototype descriptors and `TYPE_*` constants exist before
//!   first access to `performance.timing` / `performance.navigation`.
//! - ZERO `unsafe`, ZERO `#[allow(`, ZERO global leakage (`window.MemoryInfo`
//!   remains `undefined`, matching Chrome 148–160).

use super::nav_metrics::ensure_nav_metrics;
use super::perf_object::{PerformanceState, read_document_ready_state, time_origin_for_perf};
use crate::js_runtime::webidl::builder::{
    define_on_global, delete_private, get_private, get_prop, set_private, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_PERF_MEMORY: &str = "__bo_perf_memory_obj__";
const PRIV_PERF_TIMING: &str = "__bo_perf_timing_obj__";
const PRIV_PERF_NAVIGATION: &str = "__bo_perf_navigation_obj__";
const PRIV_MEMORY_PROTO: &str = "__bo_perf_memory_proto__";

const PRIV_MEMORY_OWNER: &str = "__bo_perf_memory_owner__";
const PRIV_TIMING_OWNER: &str = "__bo_perf_timing_owner__";
const PRIV_NAV_OWNER: &str = "__bo_perf_nav_owner__";

/// Isolate-level cache of `FunctionTemplate`s for `PerformanceTiming` and
/// `PerformanceNavigation` (templates only, zero instance-held `v8::Global`s).
struct LegacyPerfTemplates {
    timing: v8::Global<v8::FunctionTemplate>,
    navigation: v8::Global<v8::FunctionTemplate>,
}

/// Clear all cached `[SameObject]` legacy objects on warm page reuse.
pub(crate) fn reset_legacy_objects(scope: &mut v8::PinScope, perf_obj: v8::Local<v8::Object>) {
    delete_private(scope, perf_obj, PRIV_PERF_MEMORY);
    delete_private(scope, perf_obj, PRIV_PERF_TIMING);
    delete_private(scope, perf_obj, PRIV_PERF_NAVIGATION);
    delete_private(scope, perf_obj, PRIV_MEMORY_PROTO);
}

// ---------------------------------------------------------------------------
// Eager Window interface installation (`PerformanceTiming` & `PerformanceNavigation`)
// ---------------------------------------------------------------------------

const TIMING_FIELDS: &[&str] = &[
    "navigationStart",
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

const NAV_CONSTS: &[(&str, u32)] = &[
    ("TYPE_NAVIGATE", 0),
    ("TYPE_RELOAD", 1),
    ("TYPE_BACK_FORWARD", 2),
    ("TYPE_RESERVED", 255),
];

fn illegal_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let name = args
        .data()
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "Interface".to_string());
    throw_type_error(
        scope,
        &format!("Failed to construct '{name}': Illegal constructor"),
    );
}

fn add_template_getter(
    scope: &mut v8::PinScope,
    proto_tmpl: v8::Local<v8::ObjectTemplate>,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    data: Option<v8::Local<v8::Value>>,
) {
    let mut b = v8::FunctionTemplate::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(d) = data {
        b = b.data(d);
    }
    let getter = b.build(scope);
    if let Some(gname) = v8_str(scope, &format!("get {name}")) {
        getter.set_class_name(gname);
    }
    if let Some(key) = v8_str(scope, name) {
        proto_tmpl.set_accessor_property(
            key.into(),
            Some(getter),
            None,
            v8::PropertyAttribute::NONE,
        );
    }
}

fn add_template_method(
    scope: &mut v8::PinScope,
    proto_tmpl: v8::Local<v8::ObjectTemplate>,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let method = v8::FunctionTemplate::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(fname) = v8_str(scope, name) {
        method.set_class_name(fname);
        proto_tmpl.set_with_attr(fname.into(), method.into(), v8::PropertyAttribute::NONE);
    }
}

fn ensure_legacy_templates(scope: &mut v8::PinScope) {
    if scope.get_slot::<LegacyPerfTemplates>().is_some() {
        return;
    }
    let tag_sym = v8::Symbol::get_to_string_tag(scope);

    // 1. PerformanceTiming
    let timing_name = v8_str(scope, "PerformanceTiming").expect("v8 str");
    let timing = v8::FunctionTemplate::builder(illegal_ctor_cb)
        .length(0)
        .data(timing_name.into())
        .build(scope);
    timing.set_class_name(timing_name);
    timing.read_only_prototype();
    let t_proto = timing.prototype_template(scope);
    t_proto.set_with_attr(
        tag_sym.into(),
        timing_name.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    for (idx, &name) in TIMING_FIELDS.iter().enumerate() {
        let d = v8::Integer::new(scope, idx as i32);
        add_template_getter(scope, t_proto, name, timing_field_getter, Some(d.into()));
    }
    add_template_method(scope, t_proto, "toJSON", timing_to_json_cb);

    // 2. PerformanceNavigation
    let nav_name = v8_str(scope, "PerformanceNavigation").expect("v8 str");
    let navigation = v8::FunctionTemplate::builder(illegal_ctor_cb)
        .length(0)
        .data(nav_name.into())
        .build(scope);
    navigation.set_class_name(nav_name);
    navigation.read_only_prototype();
    let n_proto = navigation.prototype_template(scope);
    n_proto.set_with_attr(
        tag_sym.into(),
        nav_name.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    for &(cname, cval) in NAV_CONSTS {
        if let Some(k) = v8_str(scope, cname) {
            let v = v8::Integer::new_from_unsigned(scope, cval);
            navigation.set_with_attr(
                k.into(),
                v.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
            n_proto.set_with_attr(
                k.into(),
                v.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
    }
    add_template_getter(scope, n_proto, "type", nav_zero_getter, None);
    add_template_getter(scope, n_proto, "redirectCount", nav_zero_getter, None);
    add_template_method(scope, n_proto, "toJSON", nav_to_json_cb);

    let cache = LegacyPerfTemplates {
        timing: v8::Global::new(scope, timing),
        navigation: v8::Global::new(scope, navigation),
    };
    scope.set_slot(cache);
}

/// Eagerly install `PerformanceTiming` and `PerformanceNavigation` (with full
/// prototype getters, `TYPE_*` constants, and `toJSON()`) onto the current
/// Window realm so inspecting prototypes/constants before accessing
/// `performance.timing` / `performance.navigation` matches Chrome.
pub(crate) fn install_legacy_perf_interfaces(scope: &mut v8::PinScope) {
    ensure_legacy_templates(scope);
    let (timing_t, nav_t) = {
        let Some(cache) = scope.get_slot::<LegacyPerfTemplates>() else {
            return;
        };
        (
            v8::Local::new(scope, &cache.timing),
            v8::Local::new(scope, &cache.navigation),
        )
    };
    for (name, tmpl) in [
        ("PerformanceTiming", timing_t),
        ("PerformanceNavigation", nav_t),
    ] {
        if let Some(func) = tmpl.get_function(scope) {
            if let Some(n) = v8_str(scope, name) {
                func.set_name(n);
            }
            define_on_global(scope, name, func.into());
        }
    }
}

fn resolve_ctor_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor_val = get_prop(scope, global, ctor_name)?;
    let ctor_obj = v8::Local::<v8::Object>::try_from(ctor_val).ok()?;
    let proto_val = get_prop(scope, ctor_obj, "prototype")?;
    v8::Local::<v8::Object>::try_from(proto_val).ok()
}

// ---------------------------------------------------------------------------
// `[SameObject]` `MemoryInfo` (`performance.memory`)
// ---------------------------------------------------------------------------

fn define_proto_getter(
    scope: &mut v8::PinScope,
    proto: v8::Local<v8::Object>,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    data: Option<v8::Local<v8::Value>>,
) {
    let mut b = v8::Function::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(d) = data {
        b = b.data(d);
    }
    let Some(getter) = b.build(scope) else {
        return;
    };
    if let Some(gname) = v8_str(scope, &format!("get {name}")) {
        getter.set_name(gname);
    }
    if let Some(key) = v8_str(scope, name) {
        let mut desc =
            v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = proto.define_property(scope, key.into(), &desc);
    }
}

fn ensure_memory_triple(
    scope: &mut v8::PinScope,
    perf_obj: v8::Local<v8::Object>,
) -> (u64, u64, u64) {
    let Some(rc) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
    else {
        return (4_294_705_152, 10_500_000, 8_900_000);
    };
    let mut st = rc.borrow_mut();
    if let Some(cached) = st.mem_cache {
        return cached;
    }
    const Q: f64 = 100_000.0;
    const BASE: f64 = 10_485_760.0;
    let seed = (super::system_unix_ms() as u64).wrapping_mul(0x9e37_79b9) as u32;
    let jitter = f64::from(seed % 5_000_000);
    let total = ((BASE + jitter) / Q).round() * Q;
    let used = ((total * 0.85) / Q).round() * Q;
    let triple = (4_294_705_152u64, total as u64, used as u64);
    st.mem_cache = Some(triple);
    triple
}

fn memory_field_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(owner) = get_private(scope, args.this(), PRIV_MEMORY_OWNER)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let (limit, total, used) = ensure_memory_triple(scope, owner);
    let idx = args.data().int32_value(scope).unwrap_or(0);
    let v = match idx {
        0 => limit,
        1 => total,
        _ => used,
    };
    rv.set_double(v as f64);
}

/// Return the `[SameObject]` `MemoryInfo` instance for `performance.memory`.
pub(crate) fn get_or_create_memory_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(cached) = get_private(scope, perf_obj, PRIV_PERF_MEMORY)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(cached)
    {
        return obj;
    }
    let proto = if let Some(p) = get_private(scope, perf_obj, PRIV_MEMORY_PROTO)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        p
    } else {
        let p = v8::Object::new(scope);
        let sym = v8::Symbol::get_to_string_tag(scope);
        if let Some(tv) = v8_str(scope, "MemoryInfo") {
            let _ = p.define_own_property(
                scope,
                sym.into(),
                tv.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
            );
        }
        for (idx, name) in [
            (0i32, "jsHeapSizeLimit"),
            (1i32, "totalJSHeapSize"),
            (2i32, "usedJSHeapSize"),
        ] {
            let d = v8::Integer::new(scope, idx);
            define_proto_getter(scope, p, name, memory_field_getter, Some(d.into()));
        }
        set_private(scope, perf_obj, PRIV_MEMORY_PROTO, p.into());
        p
    };
    let _ = ensure_memory_triple(scope, perf_obj);
    let obj = v8::Object::new(scope);
    let _ = obj.set_prototype(scope, proto.into());
    set_private(scope, obj, PRIV_MEMORY_OWNER, perf_obj.into());
    set_private(scope, perf_obj, PRIV_PERF_MEMORY, obj.into());
    obj
}

// ---------------------------------------------------------------------------
// `[SameObject]` `PerformanceTiming` (`performance.timing`)
// ---------------------------------------------------------------------------

fn timing_field_value(scope: &mut v8::PinScope, perf_obj: v8::Local<v8::Object>, idx: i32) -> f64 {
    let nav_start = time_origin_for_perf(scope, perf_obj).floor();
    let m = ensure_nav_metrics(scope, perf_obj);
    let rs = read_document_ready_state(scope);
    let is_loading = rs.as_deref() == Some("loading");
    let is_complete = rs.as_deref() != Some("loading") && rs.as_deref() != Some("interactive");
    let at = |off: f64| nav_start + off.round();

    match idx {
        0 => nav_start,
        1..=4 => 0.0,
        5 => at(m.fetch_start),
        6 => at(m.domain_lookup_start),
        7 => at(m.domain_lookup_end),
        8 => at(m.connect_start),
        9 => at(m.connect_end),
        10 => {
            if m.is_https {
                at(m.secure_connection_start)
            } else {
                0.0
            }
        }
        11 => at(m.request_start),
        12 => at(m.response_start),
        13 => at(m.response_end),
        14 => at(m.dom_loading),
        15 => {
            if is_loading {
                0.0
            } else {
                at(m.dom_interactive)
            }
        }
        16 => {
            if is_loading {
                0.0
            } else {
                at(m.dom_content_loaded_event_start)
            }
        }
        17 => {
            if is_loading {
                0.0
            } else {
                at(m.dom_content_loaded_event_end)
            }
        }
        18 => {
            if is_complete {
                at(m.dom_complete)
            } else {
                0.0
            }
        }
        19 => {
            if is_complete {
                at(m.load_event_start)
            } else {
                0.0
            }
        }
        20 => {
            if is_complete {
                at(m.load_event_end)
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn timing_field_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(owner) = get_private(scope, args.this(), PRIV_TIMING_OWNER)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let idx = args.data().int32_value(scope).unwrap_or(0);
    rv.set_double(timing_field_value(scope, owner, idx));
}

fn timing_to_json_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(owner) = get_private(scope, args.this(), PRIV_TIMING_OWNER)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let out = v8::Object::new(scope);
    for (idx, &name) in TIMING_FIELDS.iter().enumerate() {
        if let Some(k) = v8_str(scope, name) {
            let val = timing_field_value(scope, owner, idx as i32);
            let v = v8::Number::new(scope, val);
            let _ = out.set(scope, k.into(), v.into());
        }
    }
    rv.set(out.into());
}

/// Return the `[SameObject]` `PerformanceTiming` instance for `performance.timing`.
pub(crate) fn get_or_create_timing_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(cached) = get_private(scope, perf_obj, PRIV_PERF_TIMING)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(cached)
    {
        return obj;
    }
    let proto = resolve_ctor_proto(scope, "PerformanceTiming").unwrap_or_else(|| {
        install_legacy_perf_interfaces(scope);
        resolve_ctor_proto(scope, "PerformanceTiming").unwrap_or_else(|| v8::Object::new(scope))
    });
    let obj = v8::Object::new(scope);
    let _ = obj.set_prototype(scope, proto.into());
    set_private(scope, obj, PRIV_TIMING_OWNER, perf_obj.into());
    set_private(scope, perf_obj, PRIV_PERF_TIMING, obj.into());
    obj
}

// ---------------------------------------------------------------------------
// `[SameObject]` `PerformanceNavigation` (`performance.navigation`)
// ---------------------------------------------------------------------------

fn nav_zero_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if get_private(scope, args.this(), PRIV_NAV_OWNER).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    rv.set_uint32(0);
}

fn nav_to_json_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if get_private(scope, args.this(), PRIV_NAV_OWNER).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let out = v8::Object::new(scope);
    let zero = v8::Integer::new(scope, 0);
    for k in ["type", "redirectCount"] {
        if let Some(ks) = v8_str(scope, k) {
            let _ = out.set(scope, ks.into(), zero.into());
        }
    }
    rv.set(out.into());
}

/// Return the `[SameObject]` `PerformanceNavigation` instance for
/// `performance.navigation`.
pub(crate) fn get_or_create_navigation_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(cached) = get_private(scope, perf_obj, PRIV_PERF_NAVIGATION)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(cached)
    {
        return obj;
    }
    let proto = resolve_ctor_proto(scope, "PerformanceNavigation").unwrap_or_else(|| {
        install_legacy_perf_interfaces(scope);
        resolve_ctor_proto(scope, "PerformanceNavigation").unwrap_or_else(|| v8::Object::new(scope))
    });
    let obj = v8::Object::new(scope);
    let _ = obj.set_prototype(scope, proto.into());
    set_private(scope, obj, PRIV_NAV_OWNER, perf_obj.into());
    set_private(scope, perf_obj, PRIV_PERF_NAVIGATION, obj.into());
    obj
}
