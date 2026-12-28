//! Native `PerformanceObserver` and `PerformanceObserverEntryList` bindings
//! (W3C Performance Timeline Level 2).
//!
//! Safety invariants:
//! - ZERO `v8::Global` handles held inside Rust structs (eliminates GC cycles).
//! - Callbacks, pending entry arrays, and active observer registration all live
//!   in `v8::Private` slots or a per-context `v8::Private` `v8::Map`.
//! - Every `RefCell` borrow is dropped BEFORE invoking JS callbacks or
//!   enqueuing V8 microtasks.

use super::entries::read_entry_meta;
use super::perf_object::get_canonical_performance;
use super::{is_worker_isolate, try_get_opt_bool, try_get_prop};
use crate::js_runtime::webidl::builder::{
    clear_global_private_map, get_or_create_global_private_map, get_private, get_prop,
    require_construct_call, set_private, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

const PRIV_ACTIVE_OBSERVERS_MAP: &str = "__bo_perf_active_observers__";
const PRIV_PO_CALLBACK: &str = "__bo_po_callback__";
const PRIV_PO_RECORDS: &str = "__bo_po_records__";
const PRIV_PO_LIST_ENTRIES: &str = "__bo_po_list_entries__";

/// Chrome 148 Window `PerformanceObserver.supportedEntryTypes` (exact sorted order).
const WINDOW_SUPPORTED_ENTRY_TYPES: &[&str] = &[
    "element",
    "event",
    "first-input",
    "largest-contentful-paint",
    "layout-shift",
    "long-animation-frame",
    "longtask",
    "mark",
    "measure",
    "navigation",
    "paint",
    "resource",
    "visibility-state",
];

/// Chrome 148 DedicatedWorker `PerformanceObserver.supportedEntryTypes`.
const WORKER_SUPPORTED_ENTRY_TYPES: &[&str] = &["mark", "measure", "resource"];

#[derive(Default)]
struct ObserverState {
    entry_types: HashSet<String>,
    active: bool,
    scheduled: bool,
    /// `true` once `observe({ entryTypes })` has been called (forbids switching
    /// to `{ type }` mode and vice versa per W3C Performance Timeline §4.2).
    mode_entry_types: bool,
    mode_single_type: bool,
}

/// Register `PerformanceObserverEntryList` and `PerformanceObserver`.
pub(crate) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PerformanceObserverEntryList)
        .method("getEntries", list_get_entries_cb, 0)
        .method("getEntriesByType", list_get_entries_by_type_cb, 1)
        .method("getEntriesByName", list_get_entries_by_name_cb, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::PerformanceObserver, po_ctor_cb, 1)
        .static_getter("supportedEntryTypes", po_supported_entry_types_get)
        .method("observe", po_observe_cb, 0)
        .method("disconnect", po_disconnect_cb, 0)
        .method("takeRecords", po_take_records_cb, 0)
        .finish();
}

/// Clear all active `PerformanceObserver` registrations in the current context
/// on warm page reuse.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_ACTIVE_OBSERVERS_MAP) {
        let pairs = map.as_array(scope);
        let len = pairs.length();
        let mut i = 0;
        while i < len {
            if let Some(obs_val) = pairs.get_index(scope, i) {
                if let Some(rc) = WebIdlStore::clone_rc::<ObserverState>(
                    scope,
                    obs_val,
                    InterfaceId::PerformanceObserver,
                ) {
                    let mut st = rc.borrow_mut();
                    st.active = false;
                    st.scheduled = false;
                    st.entry_types.clear();
                }
                if let Ok(obs_obj) = v8::Local::<v8::Object>::try_from(obs_val) {
                    let empty = v8::Array::new(scope, 0);
                    set_private(scope, obs_obj, PRIV_PO_RECORDS, empty.into());
                }
            }
            i += 2;
        }
    }
    clear_global_private_map(scope, PRIV_ACTIVE_OBSERVERS_MAP);
}

/// Queue a newly recorded entry onto every active `PerformanceObserver`
/// watching `entry_type` and schedule microtask delivery.
pub(crate) fn notify_observers(
    scope: &mut v8::PinScope,
    entry_type: &str,
    entry_obj: v8::Local<v8::Object>,
) {
    let Some(map) = get_or_create_global_private_map(scope, PRIV_ACTIVE_OBSERVERS_MAP) else {
        return;
    };
    if map.size() == 0 {
        return;
    }
    let pairs = map.as_array(scope);
    let len = pairs.length();
    let mut i = 0;
    while i < len {
        if let Some(obs_val) = pairs.get_index(scope, i) {
            if let Ok(obs_obj) = v8::Local::<v8::Object>::try_from(obs_val) {
                let should_queue = WebIdlStore::clone_rc::<ObserverState>(
                    scope,
                    obs_val,
                    InterfaceId::PerformanceObserver,
                )
                .map(|rc| {
                    let st = rc.borrow();
                    st.active && st.entry_types.contains(entry_type)
                })
                .unwrap_or(false);
                if should_queue {
                    enqueue_entry_for_observer(scope, obs_obj, entry_obj.into());
                }
            }
        }
        i += 2;
    }
}

fn enqueue_entry_for_observer(
    scope: &mut v8::PinScope,
    obs_obj: v8::Local<v8::Object>,
    entry_val: v8::Local<v8::Value>,
) {
    let arr = get_or_create_records_array(scope, obs_obj);
    let idx = arr.length();
    arr.set_index(scope, idx, entry_val);
    schedule_observer_delivery(scope, obs_obj);
}

fn get_or_create_records_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obs_obj: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Array> {
    if let Some(existing) = get_private(scope, obs_obj, PRIV_PO_RECORDS) {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(existing) {
            return arr;
        }
    }
    let arr = v8::Array::new(scope, 0);
    set_private(scope, obs_obj, PRIV_PO_RECORDS, arr.into());
    arr
}

fn schedule_observer_delivery(scope: &mut v8::PinScope, obs_obj: v8::Local<v8::Object>) {
    let Some(rc) = WebIdlStore::clone_rc::<ObserverState>(
        scope,
        obs_obj.into(),
        InterfaceId::PerformanceObserver,
    ) else {
        return;
    };
    let should_schedule = {
        let mut st = rc.borrow_mut();
        if !st.active || st.scheduled {
            false
        } else {
            st.scheduled = true;
            true
        }
    };
    if !should_schedule {
        return;
    }
    if let Some(task) = v8::Function::builder(deliver_observer_microtask_cb)
        .data(obs_obj.into())
        .build(scope)
    {
        scope.enqueue_microtask(task);
    }
}

fn deliver_observer_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(obs_obj) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let is_active = WebIdlStore::clone_rc::<ObserverState>(
        scope,
        obs_obj.into(),
        InterfaceId::PerformanceObserver,
    )
    .map(|rc| {
        let mut st = rc.borrow_mut();
        st.scheduled = false;
        st.active
    })
    .unwrap_or(false);
    if !is_active {
        return;
    }

    let drained = drain_records_array(scope, obs_obj);
    if drained.length() == 0 {
        return;
    }
    let Some(list_obj) = new_entry_list(scope, drained) else {
        return;
    };
    let Some(cb_val) = get_private(scope, obs_obj, PRIV_PO_CALLBACK) else {
        return;
    };
    let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };
    // Invoke with ZERO RefCell borrows held so callbacks can freely call
    // disconnect(), takeRecords(), observe(), or performance.mark().
    let _ = cb_fn.call(scope, obs_obj.into(), &[list_obj.into(), obs_obj.into()]);
}

fn drain_records_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obs_obj: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Array> {
    let old = get_or_create_records_array(scope, obs_obj);
    let fresh = v8::Array::new(scope, 0);
    set_private(scope, obs_obj, PRIV_PO_RECORDS, fresh.into());
    old
}

fn new_entry_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries_arr: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::PerformanceObserverEntryList, ())?;
    set_private(scope, obj, PRIV_PO_LIST_ENTRIES, entries_arr.into());
    Some(obj)
}

// ============================================================================
// PerformanceObserver callbacks
// ============================================================================

fn po_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "PerformanceObserver") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'PerformanceObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let cb_arg = args.get(0);
    if !cb_arg.is_function() {
        throw_type_error(
            scope,
            "Failed to construct 'PerformanceObserver': parameter 1 is not of type 'Function'.",
        );
        return;
    }

    let this = args.this();
    let state = Rc::new(RefCell::new(ObserverState::default()));
    if WebIdlStore::wrap(scope, this, InterfaceId::PerformanceObserver, state).is_none() {
        throw_type_error(scope, "Failed to construct 'PerformanceObserver'");
        return;
    }
    set_private(scope, this, PRIV_PO_CALLBACK, cb_arg);
    let empty = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_PO_RECORDS, empty.into());
    rv.set(this.into());
}

fn po_supported_entry_types_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let list = if is_worker_isolate(scope) {
        WORKER_SUPPORTED_ENTRY_TYPES
    } else {
        WINDOW_SUPPORTED_ENTRY_TYPES
    };
    let arr = v8::Array::new(scope, list.len() as i32);
    for (idx, &item) in list.iter().enumerate() {
        if let Some(s) = v8_str(scope, item) {
            arr.set_index(scope, idx as u32, s.into());
        }
    }
    // Real Chrome returns a frozen array for PerformanceObserver.supportedEntryTypes.
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    rv.set(arr.into());
}

fn po_observe_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = WebIdlStore::clone_rc::<ObserverState>(
        scope,
        this.into(),
        InterfaceId::PerformanceObserver,
    ) else {
        return;
    };

    let opt_arg = args.get(0);
    if opt_arg.is_null_or_undefined() {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'PerformanceObserver': An observe() call must include either entryTypes or type arguments.",
        );
        return;
    }
    let Ok(opts) = v8::Local::<v8::Object>::try_from(opt_arg) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'PerformanceObserver': The provided value is not of type 'PerformanceObserverInit'.",
        );
        return;
    };

    let Ok(entry_types_val) = try_get_prop(scope, opts, "entryTypes") else {
        return;
    };
    let Ok(single_type_val) = try_get_prop(scope, opts, "type") else {
        return;
    };
    let Ok(buffered) = try_get_opt_bool(scope, opts, "buffered") else {
        return;
    };

    if entry_types_val.is_none() && single_type_val.is_none() {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'PerformanceObserver': An observe() call must include either entryTypes or type arguments.",
        );
        return;
    }
    if entry_types_val.is_some() && single_type_val.is_some() {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'PerformanceObserver': An observe() call must not include both entryTypes and type arguments.",
        );
        return;
    }
    if entry_types_val.is_some() && buffered.is_some() {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'PerformanceObserver': The PerformanceObserverInit dictionary cannot include both entryTypes and buffered.",
        );
        return;
    }

    let supported = if is_worker_isolate(scope) {
        WORKER_SUPPORTED_ENTRY_TYPES
    } else {
        WINDOW_SUPPORTED_ENTRY_TYPES
    };

    let mut buffered_type: Option<String> = None;

    if let Some(et_val) = entry_types_val {
        let Ok(et_arr) = v8::Local::<v8::Array>::try_from(et_val) else {
            throw_type_error(
                scope,
                "Failed to execute 'observe' on 'PerformanceObserver': Failed to read the 'entryTypes' property: The provided value cannot be converted to a sequence.",
            );
            return;
        };
        let mut parsed = Vec::with_capacity(et_arr.length() as usize);
        for i in 0..et_arr.length() {
            let Some(item) = et_arr.get_index(scope, i) else {
                return;
            };
            let Some(s) = to_rust_string(scope, item) else {
                return;
            };
            if supported.contains(&s.as_str()) {
                parsed.push(s);
            }
        }
        let mut st = rc.borrow_mut();
        if st.mode_single_type {
            drop(st);
            throw_type_error(
                scope,
                "Failed to execute 'observe' on 'PerformanceObserver': This PerformanceObserver has performed observe({type:...}), therefore it cannot perform observe({entryTypes:...}).",
            );
            return;
        }
        st.mode_entry_types = true;
        st.entry_types.clear();
        for s in parsed {
            st.entry_types.insert(s);
        }
        st.active = !st.entry_types.is_empty();
    } else if let Some(t_val) = single_type_val {
        let Some(t_str) = to_rust_string(scope, t_val) else {
            return;
        };
        let mut st = rc.borrow_mut();
        if st.mode_entry_types {
            drop(st);
            throw_type_error(
                scope,
                "Failed to execute 'observe' on 'PerformanceObserver': This PerformanceObserver has performed observe({entryTypes:...}), therefore it cannot perform observe({type:...}).",
            );
            return;
        }
        st.mode_single_type = true;
        if supported.contains(&t_str.as_str()) {
            st.entry_types.insert(t_str.clone());
            st.active = true;
            if buffered == Some(true) {
                buffered_type = Some(t_str);
            }
        }
    }

    let is_active = rc.borrow().active;
    if is_active {
        if let Some(map) = get_or_create_global_private_map(scope, PRIV_ACTIVE_OBSERVERS_MAP) {
            let t = v8::Boolean::new(scope, true);
            let _ = map.set(scope, this.into(), t.into());
        }
    } else if let Some(map) = get_or_create_global_private_map(scope, PRIV_ACTIVE_OBSERVERS_MAP) {
        let _ = map.delete(scope, this.into());
    }

    // Deliver buffered entries asynchronously on microtask queue (W3C §4.2).
    if let Some(btype) = buffered_type {
        if let Some(perf_obj) = get_canonical_performance(scope) {
            if let Some(fn_val) = get_prop(scope, perf_obj, "getEntriesByType") {
                if let Ok(f) = v8::Local::<v8::Function>::try_from(fn_val) {
                    if let Some(arg) = v8_str(scope, &btype) {
                        if let Some(res) = f.call(scope, perf_obj.into(), &[arg.into()]) {
                            if let Ok(arr) = v8::Local::<v8::Array>::try_from(res) {
                                for i in 0..arr.length() {
                                    if let Some(item) = arr.get_index(scope, i) {
                                        enqueue_entry_for_observer(scope, this, item);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn po_disconnect_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(rc) =
        WebIdlStore::clone_rc::<ObserverState>(scope, this.into(), InterfaceId::PerformanceObserver)
    {
        let mut st = rc.borrow_mut();
        st.active = false;
        st.scheduled = false;
        st.entry_types.clear();
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_ACTIVE_OBSERVERS_MAP) {
        let _ = map.delete(scope, this.into());
    }
    let empty = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_PO_RECORDS, empty.into());
}

fn po_take_records_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let drained = drain_records_array(scope, args.this());
    rv.set(drained.into());
}

// ============================================================================
// PerformanceObserverEntryList callbacks
// ============================================================================

fn filter_entry_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list_obj: v8::Local<v8::Object>,
    filter_name: Option<&str>,
    filter_type: Option<&str>,
) -> v8::Local<'s, v8::Array> {
    let out = v8::Array::new(scope, 0);
    let Some(raw) = get_private(scope, list_obj, PRIV_PO_LIST_ENTRIES) else {
        return out;
    };
    let Ok(src) = v8::Local::<v8::Array>::try_from(raw) else {
        return out;
    };
    let mut out_idx = 0u32;
    for i in 0..src.length() {
        let Some(item) = src.get_index(scope, i) else {
            continue;
        };
        if filter_name.is_some() || filter_type.is_some() {
            let Some((name, etype)) = read_entry_meta(scope, item) else {
                continue;
            };
            if let Some(fnm) = filter_name {
                if name != fnm {
                    continue;
                }
            }
            if let Some(ft) = filter_type {
                if etype != ft {
                    continue;
                }
            }
        }
        out.set_index(scope, out_idx, item);
        out_idx += 1;
    }
    out
}

fn list_get_entries_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let out = filter_entry_list(scope, args.this(), None, None);
    rv.set(out.into());
}

fn list_get_entries_by_type_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getEntriesByType' on 'PerformanceObserverEntryList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(t) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let out = filter_entry_list(scope, args.this(), None, Some(&t));
    rv.set(out.into());
}

fn list_get_entries_by_name_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getEntriesByName' on 'PerformanceObserverEntryList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let etype = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(t) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(t)
    } else {
        None
    };
    let out = filter_entry_list(scope, args.this(), Some(&name), etype.as_deref());
    rv.set(out.into());
}
