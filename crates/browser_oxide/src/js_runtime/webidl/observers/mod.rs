//! Native V8 Wave 2 Observer WebIDL interfaces (`v8::FunctionTemplate` +
//! `v8::Signature`, zero `v8::Global` GC-cycle roots, zero `RefCell` borrows
//! held across JS execution):
//! - `MutationObserver` & `MutationRecord` (+ Window alias `WebKitMutationObserver`)
//! - `ResizeObserver`, `ResizeObserverEntry`, `ResizeObserverSize`
//! - `IntersectionObserver` & `IntersectionObserverEntry`
//!
//! All 7 interfaces are `[Exposed=Window]` per W3C/WHATWG IDL and are skipped
//! when `is_worker == true` so they never leak into `DedicatedWorkerGlobalScope`.

mod intersection;
mod intersection_entry;
mod mutation;
mod mutation_notify;
mod mutation_record;
mod resize;

pub use mutation_notify::{has_active_mutation_observers, notify_mutation_direct, DirectMutation};

use super::builder::{get_opt_f64, get_prop, v8_str};
use super::store::{InterfaceId, WebIdlStore};
use crate::dom::NodeId;
use crate::js_runtime::state::DomState;
use deno_core::{v8, JsRuntime};

/// Per-isolate weak registry of active Observer instances (ZERO `v8::Global`
/// roots — every handle is a `v8::Weak<v8::Object>` so detached cyclic JS
/// graphs are always reclaimed by V8 GC, while `reset_for_reuse` and
/// `_notifyMO` can reach live observers cleanly).
#[derive(Default)]
pub(super) struct ObserverRegistry {
    pub mutation: Vec<(u32, v8::Weak<v8::Object>)>,
    pub resize: Vec<(u32, v8::Weak<v8::Object>)>,
    pub intersection: Vec<(u32, v8::Weak<v8::Object>)>,
}

impl ObserverRegistry {
    pub(super) fn ensure(scope: &mut v8::PinScope) {
        if scope.get_slot::<Self>().is_none() {
            scope.set_slot(Self::default());
        }
    }
}

/// Install all 7 Wave 2 Observer interfaces on the isolate and current context.
///
/// No-op when `is_worker == true` (all Observer interfaces are Window-only).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    ObserverRegistry::ensure(scope);
    mutation::install(scope);
    resize::install(scope);
    intersection::install(scope);
}

/// Clear active observer registrations and pending delivery queues on warm
/// page reuse (`Page::reset_for_reuse`).
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    mutation::reset_for_reuse(scope);
    resize::reset_for_reuse(scope);
    intersection::reset_for_reuse(scope);
}

/// Schedule a lightweight native microtask callback with `data` directly onto
/// V8's microtask queue (zero `FunctionTemplate` overhead, independent of any
/// user monkey-patching of `globalThis.Promise`).
pub(super) fn schedule_microtask(
    scope: &mut v8::PinScope,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<v8::Value>,
) {
    if let Some(func) = v8::Function::builder(cb)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(func);
    }
}

/// Construct a genuine native `DOMRectReadOnly(x, y, width, height)` in the
/// current realm (falling back to `globalThis.DOMRectReadOnly` if the Wave 2
/// Geometry template has not been registered yet).
pub(super) fn new_dom_rect_readonly<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctor = WebIdlStore::get_constructor(scope, InterfaceId::DomRectReadOnly).or_else(|| {
        let global = scope.get_current_context().global(scope);
        get_prop(scope, global, "DOMRectReadOnly")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    })?;
    let vx = v8::Number::new(scope, x).into();
    let vy = v8::Number::new(scope, y).into();
    let vw = v8::Number::new(scope, width).into();
    let vh = v8::Number::new(scope, height).into();
    ctor.new_instance(scope, &[vx, vy, vw, vh])
}

/// Call `target.getBoundingClientRect()` (with ZERO `RefCell` borrow held) and
/// return `(x, y, width, height)`, defaulting to `(0.0, 0.0, 0.0, 0.0)` if
/// unavailable or throwing.
pub(super) fn read_rect_from_target(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
) -> (f64, f64, f64, f64) {
    v8::tc_scope!(let tc, scope);
    let Some(fn_val) = get_prop(tc, target, "getBoundingClientRect") else {
        return (0.0, 0.0, 0.0, 0.0);
    };
    let Ok(func) = v8::Local::<v8::Function>::try_from(fn_val) else {
        return (0.0, 0.0, 0.0, 0.0);
    };
    let Some(res) = func.call(tc, target.into(), &[]) else {
        return (0.0, 0.0, 0.0, 0.0);
    };
    let Ok(rect) = v8::Local::<v8::Object>::try_from(res) else {
        return (0.0, 0.0, 0.0, 0.0);
    };
    let x = get_opt_f64(tc, rect, "x")
        .or_else(|| get_opt_f64(tc, rect, "left"))
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let y = get_opt_f64(tc, rect, "y")
        .or_else(|| get_opt_f64(tc, rect, "top"))
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let w = get_opt_f64(tc, rect, "width")
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let h = get_opt_f64(tc, rect, "height")
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    (x, y, w, h)
}

/// Read `globalThis.performance.now()` safely (with ZERO `RefCell` borrow held).
pub(super) fn read_perf_now(scope: &mut v8::PinScope) -> f64 {
    v8::tc_scope!(let tc, scope);
    let global = tc.get_current_context().global(tc);
    let Some(perf_val) = get_prop(tc, global, "performance") else {
        return 0.0;
    };
    let Ok(perf_obj) = v8::Local::<v8::Object>::try_from(perf_val) else {
        return 0.0;
    };
    let Some(now_val) = get_prop(tc, perf_obj, "now") else {
        return 0.0;
    };
    let Ok(now_fn) = v8::Local::<v8::Function>::try_from(now_val) else {
        return 0.0;
    };
    now_fn
        .call(tc, perf_obj.into(), &[])
        .and_then(|v| v.number_value(tc))
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

/// Query `globalThis._browser_oxide._getNodeId(obj)` (falling back to
/// `__browser_oxide._getNodeId` pre-cleanup) to obtain a DOM node's stable
/// arena `NodeId` (`>= 0`).
pub(super) fn try_dom_node_id(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> Option<i32> {
    if let Some(id) = crate::js_runtime::webidl::dom::try_node_id(scope, obj.into()) {
        return Some(id as i32);
    }
    let global = scope.get_current_context().global(scope);
    let mut found: Option<(v8::Local<v8::Object>, v8::Local<v8::Function>)> = None;
    for key in ["_browser_oxide", "__browser_oxide"] {
        if let Some(bo_val) = get_prop(scope, global, key) {
            if let Ok(bo) = v8::Local::<v8::Object>::try_from(bo_val) {
                if let Some(fn_val) = get_prop(scope, bo, "_getNodeId") {
                    if let Ok(f) = v8::Local::<v8::Function>::try_from(fn_val) {
                        found = Some((bo, f));
                        break;
                    }
                }
            }
        }
    }
    let (bo, f) = found?;
    v8::tc_scope!(let tc, scope);
    let res = f.call(tc, bo.into(), &[obj.into()])?;
    let id = res.int32_value(tc)?;
    if id >= 0 {
        Some(id)
    } else {
        None
    }
}

/// Walk the Rust `DomState` arena directly via `JsRuntime::op_state_from` to
/// collect `target_node_id` and all of its ancestor `NodeId`s (for `subtree:
/// true` `MutationObserver` matching without calling any JS op).
pub(super) fn collect_dom_ancestors(scope: &mut v8::PinScope, start_id: i32) -> Vec<i32> {
    if start_id < 0 {
        return Vec::new();
    }
    let mut chain = vec![start_id];
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let Some(dom_state) = op_state.try_borrow::<DomState>() else {
        return chain;
    };
    let mut cur = start_id;
    // Bounded depth protects against any malformed/cyclic DOM arena.
    for _ in 0..1024 {
        let Some(parent) = dom_state
            .dom
            .get(NodeId::from_raw(cur as u32))
            .and_then(|n| n.parent)
        else {
            break;
        };
        let pid = parent.to_raw() as i32;
        if pid < 0 || chain.contains(&pid) {
            break;
        }
        chain.push(pid);
        cur = pid;
    }
    chain
}

/// Check whether `val` is an instance of `globalThis[ctor_name]`.
pub(super) fn is_instance_of_global(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    ctor_name: &str,
) -> Option<bool> {
    let global = scope.get_current_context().global(scope);
    let ctor_val = get_prop(scope, global, ctor_name)?;
    let ctor_obj = v8::Local::<v8::Object>::try_from(ctor_val).ok()?;
    val.instance_of(scope, ctor_obj)
}

/// Check whether `obj` is a valid DOM `Node` (either registered in `_nodeIds`
/// or `instanceof Node`).
pub(super) fn is_dom_node(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
    if try_dom_node_id(scope, obj).is_some() {
        return true;
    }
    is_instance_of_global(scope, obj.into(), "Node").unwrap_or(false)
}

/// Check whether `obj` is a valid DOM `Element` (either `instanceof Element`
/// or, in minimal non-DOM runtimes without `globalThis.Element`, any JS object).
pub(super) fn is_dom_element(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
    is_instance_of_global(scope, obj.into(), "Element").unwrap_or(true)
}

/// Check whether `obj` is a valid `IntersectionObserver` `root` (`Element` or
/// `Document`).
pub(super) fn is_io_root(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
    let is_el = is_instance_of_global(scope, obj.into(), "Element");
    let is_doc = is_instance_of_global(scope, obj.into(), "Document");
    matches!(
        (is_el, is_doc),
        (Some(true), _) | (_, Some(true)) | (None, None)
    )
}

/// Helper to read a `v8::Set` from a `v8::Private` slot, creating it lazily if
/// absent.
pub(super) fn get_or_create_private_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<v8::Object>,
    key_name: &str,
) -> Option<v8::Local<'s, v8::Set>> {
    let ks = v8_str(scope, key_name)?;
    let key = v8::Private::for_api(scope, Some(ks));
    if let Some(existing) = owner.get_private(scope, key) {
        if let Ok(set) = v8::Local::<v8::Set>::try_from(existing) {
            return Some(set);
        }
    }
    let set = v8::Set::new(scope);
    let _ = owner.set_private(scope, key, set.into());
    Some(set)
}

/// Read an existing `v8::Set` from a `v8::Private` slot without allocating.
pub(super) fn get_private_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<v8::Object>,
    key_name: &str,
) -> Option<v8::Local<'s, v8::Set>> {
    let ks = v8_str(scope, key_name)?;
    let key = v8::Private::for_api(scope, Some(ks));
    let existing = owner.get_private(scope, key)?;
    v8::Local::<v8::Set>::try_from(existing).ok()
}

/// Collect all object elements currently stored in a `v8::Set` into a `Vec`.
pub(super) fn set_objects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    set: v8::Local<v8::Set>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let arr = set.as_array(scope);
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        if let Some(val) = arr.get_index(scope, i) {
            if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
                out.push(obj);
            }
        }
    }
    out
}

/// Read an optional dictionary property while distinguishing `undefined`
/// (`Ok(None)`) from a thrown JS getter exception (`Err(())`), so callers
/// abort immediately and preserve the original exception.
pub(super) fn dict_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, ()> {
    let k = v8_str(scope, key).ok_or(())?;
    let val = obj.get(scope, k.into()).ok_or(())?;
    if val.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(val))
    }
}

/// Exception-preserving optional boolean dictionary reader.
pub(super) fn dict_opt_bool(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<bool>, ()> {
    match dict_get(scope, obj, key)? {
        Some(val) => Ok(Some(val.boolean_value(scope))),
        None => Ok(None),
    }
}

/// Exception-preserving optional string dictionary reader.
pub(super) fn dict_opt_string(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<String>, ()> {
    match dict_get(scope, obj, key)? {
        Some(val) => {
            let s = val.to_string(scope).ok_or(())?;
            Ok(Some(s.to_rust_string_lossy(scope)))
        }
        None => Ok(None),
    }
}

/// Exception-preserving optional number dictionary reader (returns `Err(())`
/// when either the getter or `ToNumber` throws, e.g. `Symbol` / `BigInt`).
pub(super) fn dict_opt_f64(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<f64>, ()> {
    match dict_get(scope, obj, key)? {
        Some(val) => {
            let n = val.number_value(scope).ok_or(())?;
            Ok(Some(n))
        }
        None => Ok(None),
    }
}
