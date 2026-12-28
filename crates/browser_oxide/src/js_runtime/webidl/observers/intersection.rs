//! Native V8 W3C Intersection Observer v2 interface (`IntersectionObserver`).
//!
//! Matches Chrome 148's exact prototype/descriptor surface (`root`,
//! `rootMargin`, `scrollMargin`, `thresholds`, `delay`, `trackVisibility`,
//! `disconnect`, `observe`, `takeRecords`, `unobserve`), holds zero
//! `v8::Global` GC-cycle roots, and drops every `RefCell` borrow before
//! invoking JS (`getBoundingClientRect`, `performance.now`, callbacks).

use super::intersection_entry::{
    build_intersection_entry, install_intersection_entry, normalize_margin, parse_thresholds,
};
use super::{
    dict_get, dict_opt_bool, dict_opt_f64, dict_opt_string, get_or_create_private_set,
    get_private_set, is_dom_element, is_io_root, new_dom_rect_readonly, read_perf_now,
    read_rect_from_target, schedule_microtask, set_objects, ObserverRegistry,
};
use crate::js_runtime::webidl::builder::{
    get_opt_f64, get_private, require_construct_call, set_private, throw_dom_exception,
    throw_type_error, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_IO_CALLBACK: &str = "__bo_io_callback__";
const PRIV_IO_ROOT: &str = "__bo_io_root__";
const PRIV_IO_THRESHOLDS: &str = "__bo_io_thresholds__";
const PRIV_IO_TARGETS: &str = "__bo_io_targets__";
const PRIV_IO_PENDING: &str = "__bo_io_pending__";
const PRIV_IO_RECORDS: &str = "__bo_io_records__";

struct IntersectionObserverData {
    root_margin: String,
    scroll_margin: String,
    delay: i32,
    track_visibility: bool,
    active: bool,
    scheduled: bool,
}

fn io_require_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<(u32, Rc<RefCell<IntersectionObserverData>>)> {
    let Some((_, handle_id)) =
        WebIdlStore::unwrap_handle(scope, this.into(), InterfaceId::IntersectionObserver)
    else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    let Some(rc) = WebIdlStore::clone_rc::<IntersectionObserverData>(
        scope,
        this.into(),
        InterfaceId::IntersectionObserver,
    ) else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    Some((handle_id, rc))
}

fn io_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "IntersectionObserver") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'IntersectionObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let cb_val = args.get(0);
    if !cb_val.is_function() {
        throw_type_error(
            scope,
            "Failed to construct 'IntersectionObserver': parameter 1 is not of type 'Function'.",
        );
        return;
    }

    let mut root_val: v8::Local<v8::Value> = v8::null(scope).into();
    let mut root_margin = "0px 0px 0px 0px".to_string();
    let mut scroll_margin = "0px 0px 0px 0px".to_string();
    let mut thresholds = vec![0.0_f64];
    let mut delay = 0_i32;
    let mut track_visibility = false;

    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'IntersectionObserver': The provided value is not of type 'IntersectionObserverInit'.",
            );
            return;
        };
        let Ok(root_opt) = dict_get(scope, opts, "root") else {
            return;
        };
        if let Some(rv_val) = root_opt {
            if !rv_val.is_null() {
                let Ok(root_obj) = v8::Local::<v8::Object>::try_from(rv_val) else {
                    throw_type_error(
                        scope,
                        "Failed to construct 'IntersectionObserver': Failed to read the 'root' property from 'IntersectionObserverInit': Failed to convert value to '(Element or Document)'.",
                    );
                    return;
                };
                if !is_io_root(scope, root_obj) {
                    throw_type_error(
                        scope,
                        "Failed to construct 'IntersectionObserver': Failed to read the 'root' property from 'IntersectionObserverInit': Failed to convert value to '(Element or Document)'.",
                    );
                    return;
                }
                root_val = root_obj.into();
            }
        }
        let Ok(rm_opt) = dict_opt_string(scope, opts, "rootMargin") else {
            return;
        };
        if let Some(rm) = rm_opt {
            match normalize_margin(&rm) {
                Ok(norm) => root_margin = norm,
                Err(()) => {
                    throw_dom_exception(
                        scope,
                        "Failed to construct 'IntersectionObserver': rootMargin must be specified in pixels or percent.",
                        "SyntaxError",
                    );
                    return;
                }
            }
        }
        let Ok(sm_opt) = dict_opt_string(scope, opts, "scrollMargin") else {
            return;
        };
        if let Some(sm) = sm_opt {
            match normalize_margin(&sm) {
                Ok(norm) => scroll_margin = norm,
                Err(()) => {
                    throw_dom_exception(
                        scope,
                        "Failed to construct 'IntersectionObserver': scrollMargin must be specified in pixels or percent.",
                        "SyntaxError",
                    );
                    return;
                }
            }
        }
        let Ok(th_opt) = dict_get(scope, opts, "threshold") else {
            return;
        };
        if let Some(th_val) = th_opt {
            let Some(parsed) = parse_thresholds(scope, th_val) else {
                return;
            };
            thresholds = parsed;
        }
        let Ok(tv_opt) = dict_opt_bool(scope, opts, "trackVisibility") else {
            return;
        };
        if let Some(tv) = tv_opt {
            track_visibility = tv;
        }
        let Ok(d_opt) = dict_opt_f64(scope, opts, "delay") else {
            return;
        };
        if let Some(d) = d_opt {
            if d.is_finite() && d >= 0.0 {
                delay = d.trunc() as i32;
            }
        }
        if track_visibility && delay < 100 {
            throw_dom_exception(
                scope,
                "Failed to construct 'IntersectionObserver': To enable the 'trackVisibility' option, you must also use the 'delay' option with a value of at least 100.",
                "NotSupportedError",
            );
            return;
        }
    }

    let elems: Vec<v8::Local<v8::Value>> = thresholds
        .iter()
        .map(|&v| v8::Number::new(scope, v).into())
        .collect();
    let thresh_arr = v8::Array::new_with_elements(scope, &elems);
    let _ = thresh_arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    let records = v8::Array::new(scope, 0);

    let this = args.this();
    set_private(scope, this, PRIV_IO_CALLBACK, cb_val);
    set_private(scope, this, PRIV_IO_ROOT, root_val);
    set_private(scope, this, PRIV_IO_THRESHOLDS, thresh_arr.into());
    set_private(scope, this, PRIV_IO_RECORDS, records.into());

    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::IntersectionObserver,
        Rc::new(RefCell::new(IntersectionObserverData {
            root_margin,
            scroll_margin,
            delay,
            track_visibility,
            active: false,
            scheduled: false,
        })),
    );
}

fn io_get_root<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if io_require_rc(scope, this).is_none() {
        return;
    }
    match get_private(scope, this, PRIV_IO_ROOT) {
        Some(v) if !v.is_undefined() => rv.set(v),
        _ => rv.set(v8::null(scope).into()),
    }
}

fn io_get_root_margin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((_, rc)) = io_require_rc(scope, args.this()) else {
        return;
    };
    let s = rc.borrow().root_margin.clone();
    if let Some(vs) = v8_str(scope, &s) {
        rv.set(vs.into());
    }
}

fn io_get_scroll_margin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((_, rc)) = io_require_rc(scope, args.this()) else {
        return;
    };
    let s = rc.borrow().scroll_margin.clone();
    if let Some(vs) = v8_str(scope, &s) {
        rv.set(vs.into());
    }
}

fn io_get_thresholds<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if io_require_rc(scope, this).is_none() {
        return;
    }
    if let Some(v) = get_private(scope, this, PRIV_IO_THRESHOLDS) {
        rv.set(v);
    }
}

fn io_get_delay<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((_, rc)) = io_require_rc(scope, args.this()) else {
        return;
    };
    let d = rc.borrow().delay;
    rv.set(v8::Integer::new(scope, d).into());
}

fn io_get_track_visibility<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((_, rc)) = io_require_rc(scope, args.this()) else {
        return;
    };
    let tv = rc.borrow().track_visibility;
    rv.set(v8::Boolean::new(scope, tv).into());
}

fn io_observe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((handle_id, rc)) = io_require_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'IntersectionObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(target_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    };
    if !is_dom_element(scope, target_obj) {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    }

    if let Some(targets) = get_or_create_private_set(scope, this, PRIV_IO_TARGETS) {
        let _ = targets.add(scope, target_obj.into());
    }
    if let Some(pending) = get_or_create_private_set(scope, this, PRIV_IO_PENDING) {
        let _ = pending.add(scope, target_obj.into());
    }

    let should_schedule = {
        let mut st = rc.borrow_mut();
        st.active = true;
        if !st.scheduled {
            st.scheduled = true;
            true
        } else {
            false
        }
    };

    ObserverRegistry::ensure(scope);
    let weak = v8::Weak::new(scope, this);
    if let Some(reg) = scope.get_slot_mut::<ObserverRegistry>() {
        if !reg.intersection.iter().any(|(id, _)| *id == handle_id) {
            reg.intersection.push((handle_id, weak));
        }
    }

    if should_schedule {
        schedule_microtask(scope, io_deliver_microtask_cb, this.into());
    }
}

fn io_unobserve<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if io_require_rc(scope, this).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'IntersectionObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(target_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    };
    if !is_dom_element(scope, target_obj) {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'IntersectionObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    }
    if let Some(targets) = get_private_set(scope, this, PRIV_IO_TARGETS) {
        let _ = targets.delete(scope, target_obj.into());
    }
    if let Some(pending) = get_private_set(scope, this, PRIV_IO_PENDING) {
        let _ = pending.delete(scope, target_obj.into());
    }
}

fn disconnect_io_inner(
    scope: &mut v8::PinScope,
    obs: v8::Local<v8::Object>,
    handle_id: u32,
    rc: &Rc<RefCell<IntersectionObserverData>>,
) {
    {
        let mut st = rc.borrow_mut();
        st.active = false;
        st.scheduled = false;
    }
    if let Some(targets) = get_private_set(scope, obs, PRIV_IO_TARGETS) {
        targets.clear();
    }
    if let Some(pending) = get_private_set(scope, obs, PRIV_IO_PENDING) {
        pending.clear();
    }
    let empty = v8::Array::new(scope, 0);
    set_private(scope, obs, PRIV_IO_RECORDS, empty.into());
    if let Some(reg) = scope.get_slot_mut::<ObserverRegistry>() {
        reg.intersection.retain(|(id, _)| *id != handle_id);
    }
}

fn io_disconnect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((handle_id, rc)) = io_require_rc(scope, this) else {
        return;
    };
    disconnect_io_inner(scope, this, handle_id, &rc);
}

fn io_take_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if io_require_rc(scope, this).is_none() {
        return;
    }
    let current = get_private(scope, this, PRIV_IO_RECORDS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        .unwrap_or_else(|| v8::Array::new(scope, 0));
    let fresh = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_IO_RECORDS, fresh.into());
    rv.set(current.into());
}

fn compute_root_bounds<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obs: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(root_val) = get_private(scope, obs, PRIV_IO_ROOT) {
        if let Ok(root_obj) = v8::Local::<v8::Object>::try_from(root_val) {
            let (x, y, w, h) = read_rect_from_target(scope, root_obj);
            if let Some(r) = new_dom_rect_readonly(scope, x, y, w, h) {
                return r.into();
            }
        }
    }
    let global = scope.get_current_context().global(scope);
    let vw = get_opt_f64(scope, global, "innerWidth")
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0);
    let vh = get_opt_f64(scope, global, "innerHeight")
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0);
    new_dom_rect_readonly(scope, 0.0, 0.0, vw, vh)
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into())
}

fn io_deliver_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(obs) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) = WebIdlStore::clone_rc::<IntersectionObserverData>(
        scope,
        obs.into(),
        InterfaceId::IntersectionObserver,
    ) else {
        return;
    };
    let (is_active, track_visibility) = {
        let mut st = rc.borrow_mut();
        st.scheduled = false;
        (st.active, st.track_visibility)
    };
    if !is_active {
        return;
    }

    let pending_targets = match get_private_set(scope, obs, PRIV_IO_PENDING) {
        Some(pending) => {
            let list = set_objects(scope, pending);
            pending.clear();
            list
        }
        None => return,
    };
    let Some(active_targets) = get_private_set(scope, obs, PRIV_IO_TARGETS) else {
        return;
    };

    // Compute timestamp and root bounds with ZERO RefCell borrows held.
    let now_ms = read_perf_now(scope);
    let root_bounds = compute_root_bounds(scope, obs);

    let mut entries: Vec<v8::Local<v8::Value>> = Vec::with_capacity(pending_targets.len());
    for target in pending_targets {
        if !active_targets.has(scope, target.into()).unwrap_or(false) {
            continue;
        }
        if let Some(entry) =
            build_intersection_entry(scope, target, root_bounds, now_ms, track_visibility)
        {
            entries.push(entry.into());
        }
    }
    if entries.is_empty() {
        return;
    }
    let arr = v8::Array::new_with_elements(scope, &entries);
    if let Some(cb_val) = get_private(scope, obs, PRIV_IO_CALLBACK) {
        if let Ok(cb) = v8::Local::<v8::Function>::try_from(cb_val) {
            let _ = cb.call(scope, obs.into(), &[arr.into(), obs.into()]);
        }
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    install_intersection_entry(scope);

    InterfaceBuilder::new(scope, InterfaceId::IntersectionObserver, io_ctor, 1)
        .getter("root", io_get_root)
        .getter("rootMargin", io_get_root_margin)
        .getter("scrollMargin", io_get_scroll_margin)
        .getter("thresholds", io_get_thresholds)
        .getter("delay", io_get_delay)
        .getter("trackVisibility", io_get_track_visibility)
        .method("disconnect", io_disconnect, 0)
        .method("observe", io_observe, 1)
        .method("takeRecords", io_take_records, 0)
        .method("unobserve", io_unobserve, 1)
        .finish();
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let entries = scope
        .get_slot_mut::<ObserverRegistry>()
        .map(|r| std::mem::take(&mut r.intersection))
        .unwrap_or_default();
    for (handle_id, weak) in entries {
        let Some(obs) = weak.to_local(scope) else {
            continue;
        };
        if let Some(rc) = WebIdlStore::clone_rc::<IntersectionObserverData>(
            scope,
            obs.into(),
            InterfaceId::IntersectionObserver,
        ) {
            disconnect_io_inner(scope, obs, handle_id, &rc);
        }
    }
}
