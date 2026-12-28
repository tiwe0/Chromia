//! Native V8 `EventTarget`, per-isolate listener tables (`EventTables`),
//! cycle-free private-map callback storage, `AbortSignal` listener removal,
//! and warm-reuse cleanup.
//!
//! For `TargetKey::Handle(_)` and `TargetKey::Host(_)`, listener callback
//! objects are stored in a `v8::Map` attached via a `v8::Private` slot on the
//! `EventTarget` JS object itself (while `EventTables` holds only POD metadata).
//! This eliminates strong `v8::Global` roots so cyclic closures
//! (`et.addEventListener("x", () => et)`) are collected normally by V8 GC.

use super::dispatch::et_dispatch_event;
use super::mark_trusted_cb;
use crate::js_runtime::webidl::abort;
use crate::js_runtime::webidl::builder::{
    define_on_global, get_opt_bool, get_private, get_prop, require_construct_call, set_private,
    throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::any::Any;
use std::collections::HashMap;

const PRIV_ET_CALLBACKS: &str = "__bo_et_callbacks__";

/// Key identifying an `EventTarget` listener bucket inside [`EventTables`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TargetKey {
    /// Native `EventTarget` or subtype (`AbortSignal`, `FileReader`, JS subclass)
    /// keyed by its `WebIdlStore` slab handle (auto-freed on GC, zero `v8::Global`s).
    Handle(u32),
    /// DOM node keyed by its arena `NodeId` (survives wrapper GC, wiped on warm reuse).
    DomNode(u32),
    /// Context global object (`window` / `globalThis`) or host-branded singleton
    /// (`speechSynthesis`, `navigator.connection`, etc.) keyed by V8 identity hash.
    Host(i32),
}

struct ListenerEntry {
    id: u64,
    event_type: String,
    /// Only populated for `TargetKey::DomNode(_)` whose JS wrapper may be GC'd
    /// and recreated from `_wrapNode(nodeId)`; wiped completely on `reset_for_reuse`.
    /// Always `None` for `Handle` and `Host` targets (stored in `PRIV_ET_CALLBACKS`).
    dom_callback: Option<v8::Global<v8::Object>>,
    capture: bool,
    once: bool,
    removed: bool,
}

/// Per-isolate listener registry stored inside `WebIdlStore.event_tables`.
struct EventTables {
    next_listener_id: u64,
    buckets: HashMap<TargetKey, Vec<ListenerEntry>>,
    host_refs: HashMap<i32, v8::Weak<v8::Object>>,
}

impl EventTables {
    fn new() -> Self {
        Self {
            next_listener_id: 1,
            buckets: HashMap::new(),
            host_refs: HashMap::new(),
        }
    }

    fn alloc_listener_id(&mut self) -> u64 {
        let id = self.next_listener_id;
        self.next_listener_id = self.next_listener_id.wrapping_add(1).max(1);
        id
    }
}

fn ensure_event_tables(scope: &mut v8::PinScope) {
    WebIdlStore::ensure(scope);
    if let Some(store) = scope.get_slot_mut::<WebIdlStore>() {
        if store.event_tables.is_none() {
            store.event_tables = Some(Box::new(EventTables::new()));
            store.on_free_event_target = Some(free_handle_listeners);
        }
    }
}

fn free_handle_listeners(tables_any: &mut dyn Any, handle_id: u32) {
    if let Some(tables) = tables_any.downcast_mut::<EventTables>() {
        tables.buckets.remove(&TargetKey::Handle(handle_id));
    }
}

fn with_tables_mut<R>(
    scope: &mut v8::PinScope,
    f: impl FnOnce(&mut EventTables) -> R,
) -> Option<R> {
    ensure_event_tables(scope);
    let store = scope.get_slot_mut::<WebIdlStore>()?;
    let tables = store
        .event_tables
        .as_deref_mut()?
        .downcast_mut::<EventTables>()?;
    Some(f(tables))
}

fn get_cb_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    let val = get_private(scope, target, PRIV_ET_CALLBACKS)?;
    v8::Local::<v8::Map>::try_from(val).ok()
}

fn get_or_create_cb_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Map> {
    if let Some(m) = get_cb_map(scope, target) {
        return m;
    }
    let m = v8::Map::new(scope);
    set_private(scope, target, PRIV_ET_CALLBACKS, m.into());
    m
}

fn cb_map_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<v8::Map>,
    listener_id: u64,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = v8::Number::new(scope, listener_id as f64);
    let val = map.get(scope, key.into())?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

fn cb_map_delete(scope: &mut v8::PinScope, target: v8::Local<v8::Object>, listener_id: u64) {
    if let Some(map) = get_cb_map(scope, target) {
        let key = v8::Number::new(scope, listener_id as f64);
        let _ = map.delete(scope, key.into());
    }
}

/// Query `globalThis._browser_oxide._getNodeId(obj)` (falling back to
/// `__browser_oxide._getNodeId` before `spa_compat_bootstrap.js` mirrors it) to
/// check whether `obj` is a DOM node with a stable arena `NodeId` (`>= 0`).
pub(super) fn try_dom_node_id(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> Option<u32> {
    if let Some(id) = crate::js_runtime::webidl::dom::try_node_id(scope, obj.into()) {
        return Some(id);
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
    let (bo, get_id_fn) = found?;
    v8::tc_scope!(let tc, scope);
    let res = get_id_fn.call(tc, bo.into(), &[obj.into()])?;
    let n = res.int32_value(tc)?;
    if n >= 0 {
        Some(n as u32)
    } else {
        None
    }
}

/// Resolve a valid `EventTarget` receiver to its [`TargetKey`], or `None`
/// (causing the caller to throw `TypeError: Illegal invocation`).
pub(super) fn resolve_event_target_key(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<TargetKey> {
    let global = scope.get_current_context().global(scope);
    if this == global {
        let h = this.get_identity_hash().get();
        let weak = v8::Weak::new(scope, this);
        with_tables_mut(scope, |t| {
            t.host_refs.entry(h).or_insert(weak);
        });
        return Some(TargetKey::Host(h));
    }

    if let Some((iface, handle_id)) =
        WebIdlStore::unwrap_handle(scope, this.into(), InterfaceId::EventTarget)
    {
        if iface == InterfaceId::EventTarget || iface.is_subtype_of(InterfaceId::Node) {
            if let Some(node_id) = try_dom_node_id(scope, this) {
                return Some(TargetKey::DomNode(node_id));
            }
        }
        return Some(TargetKey::Handle(handle_id));
    }

    if WebIdlStore::is_host_event_target(scope, this) {
        let h = this.get_identity_hash().get();
        let weak = v8::Weak::new(scope, this);
        with_tables_mut(scope, |t| {
            t.host_refs.entry(h).or_insert(weak);
        });
        return Some(TargetKey::Host(h));
    }

    None
}

/// Find the active listener ID matching `(target_key, event_type, capture, cb_obj)`.
fn find_matching_listener(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    target_key: TargetKey,
    event_type: &str,
    capture: bool,
    cb_obj: v8::Local<v8::Object>,
) -> Option<u64> {
    let candidate_ids: Vec<u64> = {
        let store = scope.get_slot::<WebIdlStore>()?;
        let tables = store
            .event_tables
            .as_deref()
            .and_then(|a| a.downcast_ref::<EventTables>())?;
        let list = tables.buckets.get(&target_key)?;
        if matches!(target_key, TargetKey::DomNode(_)) {
            for entry in list {
                if !entry.removed && entry.capture == capture && entry.event_type == event_type {
                    if let Some(ref g) = entry.dom_callback {
                        if v8::Local::new(scope, g) == cb_obj {
                            return Some(entry.id);
                        }
                    }
                }
            }
            return None;
        }
        list.iter()
            .filter(|e| !e.removed && e.capture == capture && e.event_type == event_type)
            .map(|e| e.id)
            .collect()
    };

    let map = get_cb_map(scope, target)?;
    for id in candidate_ids {
        if let Some(existing) = cb_map_get(scope, map, id) {
            if existing == cb_obj {
                return Some(id);
            }
        }
    }
    None
}

fn event_target_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "EventTarget") {
        return;
    }
    WebIdlStore::wrap(scope, args.this(), InterfaceId::EventTarget, ());
}

fn et_add_event_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(target_key) = resolve_event_target_key(scope, this) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'addEventListener' on 'EventTarget': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let cb_val = args.get(1);
    if cb_val.is_null() || cb_val.is_undefined() {
        return;
    }
    let Ok(cb_obj) = v8::Local::<v8::Object>::try_from(cb_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'addEventListener' on 'EventTarget': parameter 2 is not of type 'Object'.",
        );
        return;
    };

    let opts = args.get(2);
    let mut capture = false;
    let mut once = false;
    let mut signal_val: Option<v8::Local<v8::Value>> = None;
    if opts.is_boolean() {
        capture = opts.boolean_value(scope);
    } else if let Ok(dict) = v8::Local::<v8::Object>::try_from(opts) {
        capture = get_opt_bool(scope, dict, "capture").unwrap_or(false);
        once = get_opt_bool(scope, dict, "once").unwrap_or(false);
        if let Some(sig) = get_prop(scope, dict, "signal") {
            if !sig.is_undefined() {
                if !WebIdlStore::is_instance(scope, sig, InterfaceId::AbortSignal) {
                    throw_type_error(
                        scope,
                        "Failed to execute 'addEventListener' on 'EventTarget': Failed to read the 'signal' property from 'AddEventListenerOptions': Failed to convert value to 'AbortSignal'.",
                    );
                    return;
                }
                if abort::is_aborted(scope, sig) {
                    return;
                }
                signal_val = Some(sig);
            }
        }
    }

    ensure_event_tables(scope);
    if find_matching_listener(scope, this, target_key, &event_type, capture, cb_obj).is_some() {
        return;
    }

    let dom_callback =
        matches!(target_key, TargetKey::DomNode(_)).then(|| v8::Global::new(scope, cb_obj));
    let listener_id = with_tables_mut(scope, |tables| {
        let id = tables.alloc_listener_id();
        tables
            .buckets
            .entry(target_key)
            .or_default()
            .push(ListenerEntry {
                id,
                event_type,
                dom_callback,
                capture,
                once,
                removed: false,
            });
        id
    });

    if let Some(lid) = listener_id {
        if !matches!(target_key, TargetKey::DomNode(_)) {
            let map = get_or_create_cb_map(scope, this);
            let key = v8::Number::new(scope, lid as f64);
            let _ = map.set(scope, key.into(), cb_obj.into());
        }
        if let Some(sig) = signal_val {
            abort::register_listener_removal(scope, sig, target_key, lid, this);
        }
    }
}

fn et_remove_event_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(target_key) = resolve_event_target_key(scope, this) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'removeEventListener' on 'EventTarget': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let cb_val = args.get(1);
    if cb_val.is_null() || cb_val.is_undefined() {
        return;
    }
    let Ok(cb_obj) = v8::Local::<v8::Object>::try_from(cb_val) else {
        return;
    };
    let opts = args.get(2);
    let capture = if opts.is_boolean() {
        opts.boolean_value(scope)
    } else if let Ok(dict) = v8::Local::<v8::Object>::try_from(opts) {
        get_opt_bool(scope, dict, "capture").unwrap_or(false)
    } else {
        false
    };

    if let Some(lid) = find_matching_listener(scope, this, target_key, &event_type, capture, cb_obj)
    {
        remove_listener_by_id(scope, target_key, lid, Some(this));
    }
}

/// Remove a specific listener by `(target_key, listener_id)` — used by both
/// `removeEventListener` and `AbortSignal` abort removal steps. Also clears the
/// callback from `target_obj`'s private callback map when `target_obj` is alive.
pub(crate) fn remove_listener_by_id(
    scope: &mut v8::PinScope,
    target_key: TargetKey,
    listener_id: u64,
    target_obj: Option<v8::Local<v8::Object>>,
) {
    with_tables_mut(scope, |tables| {
        if let Some(list) = tables.buckets.get_mut(&target_key) {
            for entry in list.iter_mut() {
                if entry.id == listener_id {
                    entry.removed = true;
                    break;
                }
            }
            list.retain(|e| !e.removed);
        }
    });
    if let Some(obj) = target_obj {
        if !matches!(target_key, TargetKey::DomNode(_)) {
            cb_map_delete(scope, obj, listener_id);
        }
    }
}

pub(super) fn is_listener_active(
    scope: &v8::PinScope,
    target_key: TargetKey,
    listener_id: u64,
) -> bool {
    scope
        .get_slot::<WebIdlStore>()
        .and_then(|s| s.event_tables.as_deref())
        .and_then(|a| a.downcast_ref::<EventTables>())
        .and_then(|t| t.buckets.get(&target_key))
        .is_some_and(|list| list.iter().any(|e| e.id == listener_id && !e.removed))
}

pub(super) fn snapshot_listeners<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
    target_key: TargetKey,
    event_type: &str,
    capture_filter: Option<bool>,
) -> Vec<(u64, v8::Local<'s, v8::Object>, bool)> {
    if matches!(target_key, TargetKey::DomNode(_)) {
        let mut out = Vec::new();
        if let Some(store) = scope.get_slot::<WebIdlStore>() {
            if let Some(tables) = store
                .event_tables
                .as_deref()
                .and_then(|a| a.downcast_ref::<EventTables>())
            {
                if let Some(list) = tables.buckets.get(&target_key) {
                    for entry in list {
                        if entry.removed || entry.event_type != event_type {
                            continue;
                        }
                        if let Some(want_cap) = capture_filter {
                            if entry.capture != want_cap {
                                continue;
                            }
                        }
                        if let Some(ref g) = entry.dom_callback {
                            out.push((entry.id, v8::Local::new(scope, g), entry.once));
                        }
                    }
                }
            }
        }
        return out;
    }

    let meta: Vec<(u64, bool)> = scope
        .get_slot::<WebIdlStore>()
        .and_then(|s| s.event_tables.as_deref())
        .and_then(|a| a.downcast_ref::<EventTables>())
        .and_then(|t| t.buckets.get(&target_key))
        .map(|list| {
            list.iter()
                .filter(|e| {
                    !e.removed
                        && e.event_type == event_type
                        && capture_filter.is_none_or(|want| e.capture == want)
                })
                .map(|e| (e.id, e.once))
                .collect()
        })
        .unwrap_or_default();

    let Some(map) = get_cb_map(scope, target) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(meta.len());
    for (id, once) in meta {
        if let Some(cb) = cb_map_get(scope, map, id) {
            out.push((id, cb, once));
        }
    }
    out
}

/// Clear all DOM-node and global/host listeners on warm reuse so pooled pages
/// never retain closed-over page graphs or misfire old node IDs.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    let mut live_hosts: Vec<v8::Local<v8::Object>> = Vec::new();
    let global = scope.get_current_context().global(scope);
    live_hosts.push(global);

    let host_weaks: Vec<v8::Weak<v8::Object>> = with_tables_mut(scope, |tables| {
        tables
            .buckets
            .retain(|k, _| matches!(k, TargetKey::Handle(_)));
        tables.host_refs.drain().map(|(_, w)| w).collect()
    })
    .unwrap_or_default();

    for w in host_weaks {
        if let Some(obj) = w.to_local(scope) {
            live_hosts.push(obj);
        }
    }
    for obj in live_hosts {
        if let Some(map) = get_cb_map(scope, obj) {
            map.clear();
        }
    }
}

fn cancel_all_listeners_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    reset_for_reuse(scope);
}

fn bind_global_event_target_methods(scope: &mut v8::PinScope) {
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::EventTarget) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    for method in ["addEventListener", "removeEventListener", "dispatchEvent"] {
        if let (Some(k), Some(fn_val)) = (v8_str(scope, method), get_prop(scope, proto, method)) {
            let _ =
                global.define_own_property(scope, k.into(), fn_val, v8::PropertyAttribute::NONE);
        }
    }
}

fn install_internal_hooks(scope: &mut v8::PinScope) {
    if let Some(f) = v8::FunctionTemplate::builder(cancel_all_listeners_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        .get_function(scope)
    {
        define_on_global(scope, "__cancelAllListeners", f.into());
    }

    if let Some(f) = v8::FunctionTemplate::builder(mark_trusted_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        .get_function(scope)
    {
        let global = scope.get_current_context().global(scope);
        if let Some(k) = v8_str(scope, "__bo_mark_trusted") {
            let _ = global.define_own_property(
                scope,
                k.into(),
                f.into(),
                v8::PropertyAttribute::DONT_ENUM | v8::PropertyAttribute::READ_ONLY,
            );
        }
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    ensure_event_tables(scope);

    InterfaceBuilder::new(scope, InterfaceId::EventTarget, event_target_ctor, 0)
        .method_unchecked("addEventListener", et_add_event_listener, 2)
        .method_unchecked("removeEventListener", et_remove_event_listener, 2)
        .method_unchecked("dispatchEvent", et_dispatch_event, 1)
        .finish();

    bind_global_event_target_methods(scope);
    install_internal_hooks(scope);
    WebIdlStore::register_context_hook(scope, bind_global_event_target_methods);
}
