//! Native V8 W3C Resize Observer interfaces (`ResizeObserver`,
//! `ResizeObserverEntry`, `ResizeObserverSize`).
//!
//! - Zero `v8::Global` GC-cycle roots: callbacks, observed target sets, and
//!   entry rects/box-size arrays live in `v8::Private` slots on the JS wrappers.
//! - Zero `RefCell` borrows held across JS execution (`getBoundingClientRect`,
//!   `offsetWidth`/`offsetHeight`, `devicePixelRatio`, user callbacks).
//! - Frozen box-size arrays (`borderBoxSize`, `contentBoxSize`,
//!   `devicePixelContentBoxSize`) containing genuine native `ResizeObserverSize`
//!   instances and native `DOMRectReadOnly` `contentRect`, matching Chrome 148.

use super::{
    dict_opt_string, get_or_create_private_set, get_private_set, is_dom_element,
    new_dom_rect_readonly, read_rect_from_target, schedule_microtask, set_objects,
    ObserverRegistry,
};
use crate::js_runtime::webidl::builder::{
    get_opt_f64, get_private, require_construct_call, set_private, throw_type_error,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_ROE_TARGET: &str = "__bo_roe_target__";
const PRIV_ROE_CONTENT_RECT: &str = "__bo_roe_content_rect__";
const PRIV_ROE_BORDER_BOX: &str = "__bo_roe_border_box__";
const PRIV_ROE_CONTENT_BOX: &str = "__bo_roe_content_box__";
const PRIV_ROE_DP_CONTENT_BOX: &str = "__bo_roe_dp_content_box__";

const PRIV_RO_CALLBACK: &str = "__bo_ro_callback__";
const PRIV_RO_TARGETS: &str = "__bo_ro_targets__";
const PRIV_RO_PENDING: &str = "__bo_ro_pending__";

struct ResizeObserverSizeData {
    inline_size: f64,
    block_size: f64,
}

struct ResizeObserverEntryData;

struct ResizeObserverData {
    active: bool,
    scheduled: bool,
}

// ---------------------------------------------------------------------------
// ResizeObserverSize
// ---------------------------------------------------------------------------

fn ros_require_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<ResizeObserverSizeData>>> {
    match WebIdlStore::clone_rc::<ResizeObserverSizeData>(
        scope,
        this.into(),
        InterfaceId::ResizeObserverSize,
    ) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn ros_get_inline_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = ros_require_rc(scope, args.this()) else {
        return;
    };
    let v = rc.borrow().inline_size;
    rv.set(v8::Number::new(scope, v).into());
}

fn ros_get_block_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = ros_require_rc(scope, args.this()) else {
        return;
    };
    let v = rc.borrow().block_size;
    rv.set(v8::Number::new(scope, v).into());
}

fn new_frozen_size_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inline_size: f64,
    block_size: f64,
) -> Option<v8::Local<'s, v8::Array>> {
    let size_obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::ResizeObserverSize,
        Rc::new(RefCell::new(ResizeObserverSizeData {
            inline_size,
            block_size,
        })),
    )?;
    let arr = v8::Array::new_with_elements(scope, &[size_obj.into()]);
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    Some(arr)
}

// ---------------------------------------------------------------------------
// ResizeObserverEntry
// ---------------------------------------------------------------------------

fn roe_get_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    key: &str,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::ResizeObserverEntry) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    match get_private(scope, this, key) {
        Some(v) if !v.is_undefined() => rv.set(v),
        _ => rv.set(v8::null(scope).into()),
    }
}

fn roe_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    roe_get_private(scope, args, rv, PRIV_ROE_TARGET);
}

fn roe_get_content_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    roe_get_private(scope, args, rv, PRIV_ROE_CONTENT_RECT);
}

fn roe_get_content_box_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    roe_get_private(scope, args, rv, PRIV_ROE_CONTENT_BOX);
}

fn roe_get_border_box_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    roe_get_private(scope, args, rv, PRIV_ROE_BORDER_BOX);
}

fn roe_get_device_pixel_content_box_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    roe_get_private(scope, args, rv, PRIV_ROE_DP_CONTENT_BOX);
}

fn build_resize_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
    dpr: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    // Query layout rect & offset dimensions with ZERO RefCell borrows held.
    let (rx, ry, rw, rh) = read_rect_from_target(scope, target);
    let offset_w = {
        v8::tc_scope!(let tc, scope);
        get_opt_f64(tc, target, "offsetWidth")
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    let offset_h = {
        v8::tc_scope!(let tc, scope);
        get_opt_f64(tc, target, "offsetHeight")
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    let width = if rw > 0.0 { rw } else { offset_w };
    let height = if rh > 0.0 { rh } else { offset_h };

    let content_rect = new_dom_rect_readonly(scope, rx, ry, width, height)?;
    let border_box = new_frozen_size_array(scope, width, height)?;
    let content_box = new_frozen_size_array(scope, width, height)?;
    let dp_box = new_frozen_size_array(scope, (width * dpr).round(), (height * dpr).round())?;

    let entry = WebIdlStore::new_instance(
        scope,
        InterfaceId::ResizeObserverEntry,
        Rc::new(RefCell::new(ResizeObserverEntryData)),
    )?;
    set_private(scope, entry, PRIV_ROE_TARGET, target.into());
    set_private(scope, entry, PRIV_ROE_CONTENT_RECT, content_rect.into());
    set_private(scope, entry, PRIV_ROE_BORDER_BOX, border_box.into());
    set_private(scope, entry, PRIV_ROE_CONTENT_BOX, content_box.into());
    set_private(scope, entry, PRIV_ROE_DP_CONTENT_BOX, dp_box.into());
    Some(entry)
}

// ---------------------------------------------------------------------------
// ResizeObserver
// ---------------------------------------------------------------------------

fn ro_require_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<(u32, Rc<RefCell<ResizeObserverData>>)> {
    let Some((_, handle_id)) =
        WebIdlStore::unwrap_handle(scope, this.into(), InterfaceId::ResizeObserver)
    else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    let Some(rc) = WebIdlStore::clone_rc::<ResizeObserverData>(
        scope,
        this.into(),
        InterfaceId::ResizeObserver,
    ) else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    Some((handle_id, rc))
}

fn ro_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ResizeObserver") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'ResizeObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let cb_val = args.get(0);
    if !cb_val.is_function() {
        throw_type_error(
            scope,
            "Failed to construct 'ResizeObserver': parameter 1 is not of type 'Function'.",
        );
        return;
    }
    let this = args.this();
    set_private(scope, this, PRIV_RO_CALLBACK, cb_val);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::ResizeObserver,
        Rc::new(RefCell::new(ResizeObserverData {
            active: false,
            scheduled: false,
        })),
    );
}

fn ro_observe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((handle_id, rc)) = ro_require_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'ResizeObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(target_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'ResizeObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    };
    if !is_dom_element(scope, target_obj) {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'ResizeObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    }

    // Validate optional `ResizeObserverOptions.box` enum per W3C Resize Observer,
    // propagating any thrown JS getter / `ToString` exception unchanged.
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to execute 'observe' on 'ResizeObserver': The provided value is not of type 'ResizeObserverOptions'.",
            );
            return;
        };
        let Ok(box_opt) = dict_opt_string(scope, opts, "box") else {
            return;
        };
        if let Some(box_opt) = box_opt {
            if !matches!(
                box_opt.as_str(),
                "content-box" | "border-box" | "device-pixel-content-box"
            ) {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to execute 'observe' on 'ResizeObserver': Failed to read the 'box' property from 'ResizeObserverOptions': The provided value '{box_opt}' is not a valid enum value of type ResizeObserverBoxOptions."
                    ),
                );
                return;
            }
        }
    }

    if let Some(targets) = get_or_create_private_set(scope, this, PRIV_RO_TARGETS) {
        let _ = targets.add(scope, target_obj.into());
    }
    if let Some(pending) = get_or_create_private_set(scope, this, PRIV_RO_PENDING) {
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
        if !reg.resize.iter().any(|(id, _)| *id == handle_id) {
            reg.resize.push((handle_id, weak));
        }
    }

    if should_schedule {
        schedule_microtask(scope, ro_deliver_microtask_cb, this.into());
    }
}

fn ro_unobserve<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if ro_require_rc(scope, this).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'ResizeObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(target_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'ResizeObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    };
    if !is_dom_element(scope, target_obj) {
        throw_type_error(
            scope,
            "Failed to execute 'unobserve' on 'ResizeObserver': parameter 1 is not of type 'Element'.",
        );
        return;
    }
    if let Some(targets) = get_private_set(scope, this, PRIV_RO_TARGETS) {
        let _ = targets.delete(scope, target_obj.into());
    }
    if let Some(pending) = get_private_set(scope, this, PRIV_RO_PENDING) {
        let _ = pending.delete(scope, target_obj.into());
    }
}

fn disconnect_ro_inner(
    scope: &mut v8::PinScope,
    obs: v8::Local<v8::Object>,
    handle_id: u32,
    rc: &Rc<RefCell<ResizeObserverData>>,
) {
    {
        let mut st = rc.borrow_mut();
        st.active = false;
        st.scheduled = false;
    }
    if let Some(targets) = get_private_set(scope, obs, PRIV_RO_TARGETS) {
        targets.clear();
    }
    if let Some(pending) = get_private_set(scope, obs, PRIV_RO_PENDING) {
        pending.clear();
    }
    if let Some(reg) = scope.get_slot_mut::<ObserverRegistry>() {
        reg.resize.retain(|(id, _)| *id != handle_id);
    }
}

fn ro_disconnect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((handle_id, rc)) = ro_require_rc(scope, this) else {
        return;
    };
    disconnect_ro_inner(scope, this, handle_id, &rc);
}

fn ro_deliver_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(obs) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<ResizeObserverData>(scope, obs.into(), InterfaceId::ResizeObserver)
    else {
        return;
    };
    let is_active = {
        let mut st = rc.borrow_mut();
        st.scheduled = false;
        st.active
    };
    if !is_active {
        return;
    }

    let pending_targets = match get_private_set(scope, obs, PRIV_RO_PENDING) {
        Some(pending) => {
            let list = set_objects(scope, pending);
            pending.clear();
            list
        }
        None => return,
    };
    let Some(active_targets) = get_private_set(scope, obs, PRIV_RO_TARGETS) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let dpr = get_opt_f64(scope, global, "devicePixelRatio")
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0);

    let mut entries: Vec<v8::Local<v8::Value>> = Vec::with_capacity(pending_targets.len());
    for target in pending_targets {
        if !active_targets.has(scope, target.into()).unwrap_or(false) {
            continue;
        }
        if let Some(entry) = build_resize_entry(scope, target, dpr) {
            entries.push(entry.into());
        }
    }
    if entries.is_empty() {
        return;
    }
    let arr = v8::Array::new_with_elements(scope, &entries);
    if let Some(cb_val) = get_private(scope, obs, PRIV_RO_CALLBACK) {
        if let Ok(cb) = v8::Local::<v8::Function>::try_from(cb_val) {
            let _ = cb.call(scope, obs.into(), &[arr.into(), obs.into()]);
        }
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ResizeObserverSize)
        .getter("inlineSize", ros_get_inline_size)
        .getter("blockSize", ros_get_block_size)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ResizeObserverEntry)
        .getter("target", roe_get_target)
        .getter("contentRect", roe_get_content_rect)
        .getter("contentBoxSize", roe_get_content_box_size)
        .getter("borderBoxSize", roe_get_border_box_size)
        .getter(
            "devicePixelContentBoxSize",
            roe_get_device_pixel_content_box_size,
        )
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::ResizeObserver, ro_ctor, 1)
        .method("disconnect", ro_disconnect, 0)
        .method("observe", ro_observe, 1)
        .method("unobserve", ro_unobserve, 1)
        .finish();
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let entries = scope
        .get_slot_mut::<ObserverRegistry>()
        .map(|r| std::mem::take(&mut r.resize))
        .unwrap_or_default();
    for (handle_id, weak) in entries {
        let Some(obs) = weak.to_local(scope) else {
            continue;
        };
        if let Some(rc) = WebIdlStore::clone_rc::<ResizeObserverData>(
            scope,
            obs.into(),
            InterfaceId::ResizeObserver,
        ) {
            disconnect_ro_inner(scope, obs, handle_id, &rc);
        }
    }
}
