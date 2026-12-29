//! Native V8 implementations of `DOMRectReadOnly` and `DOMRect`
//! (W3C Geometry Interfaces Level 1 §4), plus shared numeric coercion helpers.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_prop, require_construct_call, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Shared Rust backing state for `DOMRectReadOnly` and `DOMRect`.
#[derive(Debug, Clone, Copy)]
pub struct DomRectState {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// JS `Math.min` (propagates `NaN`, unlike Rust `f64::min`).
#[inline]
pub(super) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b {
        a
    } else {
        b
    }
}

/// JS `Math.max` (propagates `NaN`, unlike Rust `f64::max`).
#[inline]
pub(super) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b {
        a
    } else {
        b
    }
}

/// Coerce an optional argument to `f64` with `default` when absent or `undefined`.
/// Returns `None` if JS `ToNumber` threw an exception (e.g. a `Symbol`).
pub(super) fn opt_f64_arg(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    idx: i32,
    default: f64,
) -> Option<f64> {
    if args.length() <= idx {
        return Some(default);
    }
    let val = args.get(idx);
    if val.is_undefined() {
        return Some(default);
    }
    val.number_value(scope)
}

/// Read an optional dictionary `unrestricted double` property with `default`.
/// Returns `None` if property access or `ToNumber` threw an exception.
pub(super) fn dict_opt_f64(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    default: f64,
) -> Option<f64> {
    let val = get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return Some(default);
    }
    val.number_value(scope)
}

pub(super) fn set_num_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    val: f64,
) {
    if let Some(k) = v8_str(scope, key) {
        let v = v8::Number::new(scope, val);
        let _ = obj.set(scope, k.into(), v.into());
    }
}

pub(super) fn parse_rect_init(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    caller: &str,
) -> Option<DomRectState> {
    if val.is_undefined() || val.is_null() {
        return Some(DomRectState {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        });
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<DomRectState>(scope, val, InterfaceId::DomRectReadOnly)
    {
        let st = *rc.borrow();
        return Some(st);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!("{caller}: The provided value is not of type 'DOMRectInit'."),
        );
        return None;
    };
    let x = dict_opt_f64(scope, obj, "x", 0.0)?;
    let y = dict_opt_f64(scope, obj, "y", 0.0)?;
    let width = dict_opt_f64(scope, obj, "width", 0.0)?;
    let height = dict_opt_f64(scope, obj, "height", 0.0)?;
    Some(DomRectState {
        x,
        y,
        width,
        height,
    })
}

/// Construct a native `DOMRectReadOnly` instance from Rust.
pub fn new_dom_rect_readonly<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(DomRectState {
        x,
        y,
        width,
        height,
    }));
    WebIdlStore::new_instance(scope, InterfaceId::DomRectReadOnly, state)
}

/// Construct a native mutable `DOMRect` instance from Rust.
pub fn new_dom_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(DomRectState {
        x,
        y,
        width,
        height,
    }));
    WebIdlStore::new_instance(scope, InterfaceId::DomRect, state)
}

fn rect_ctor_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    id: InterfaceId,
) {
    if !require_construct_call(scope, &args, id.name()) {
        return;
    }
    let Some(x) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    let Some(y) = opt_f64_arg(scope, &args, 1, 0.0) else {
        return;
    };
    let Some(width) = opt_f64_arg(scope, &args, 2, 0.0) else {
        return;
    };
    let Some(height) = opt_f64_arg(scope, &args, 3, 0.0) else {
        return;
    };
    let state = Rc::new(RefCell::new(DomRectState {
        x,
        y,
        width,
        height,
    }));
    WebIdlStore::wrap(scope, args.this(), id, state);
}

fn rect_ro_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    rect_ctor_impl(scope, args, InterfaceId::DomRectReadOnly);
}

fn rect_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    rect_ctor_impl(scope, args, InterfaceId::DomRect);
}

fn rect_ro_from_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(st) = parse_rect_init(
        scope,
        init,
        "Failed to execute 'fromRect' on 'DOMRectReadOnly'",
    ) else {
        return;
    };
    if let Some(obj) = new_dom_rect_readonly(scope, st.x, st.y, st.width, st.height) {
        rv.set(obj.into());
    }
}

fn rect_from_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(st) = parse_rect_init(scope, init, "Failed to execute 'fromRect' on 'DOMRect'") else {
        return;
    };
    if let Some(obj) = new_dom_rect(scope, st.x, st.y, st.width, st.height) {
        rv.set(obj.into());
    }
}

fn read_rect(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<DomRectState> {
    let rc = WebIdlStore::clone_rc::<DomRectState>(scope, val, InterfaceId::DomRectReadOnly)?;
    let st = *rc.borrow();
    Some(st)
}

fn rect_get_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(r.x);
    }
}
fn rect_get_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(r.y);
    }
}
fn rect_get_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(r.width);
    }
}
fn rect_get_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(r.height);
    }
}
fn rect_get_top<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(js_min(r.y, r.y + r.height));
    }
}
fn rect_get_right<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(js_max(r.x, r.x + r.width));
    }
}
fn rect_get_bottom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(js_max(r.y, r.y + r.height));
    }
}
fn rect_get_left<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = read_rect(scope, args.this().into()) {
        rv.set_double(js_min(r.x, r.x + r.width));
    }
}

fn rect_set_field(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    apply: impl FnOnce(&mut DomRectState, f64),
) {
    // Coerce JS value BEFORE taking any RefCell borrow.
    let Some(val) = args.get(0).number_value(scope) else {
        return;
    };
    if let Some(rc) =
        WebIdlStore::clone_rc::<DomRectState>(scope, args.this().into(), InterfaceId::DomRect)
    {
        apply(&mut rc.borrow_mut(), val);
    }
}

fn rect_set_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    rect_set_field(scope, &args, |r, v| r.x = v);
}
fn rect_set_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    rect_set_field(scope, &args, |r, v| r.y = v);
}
fn rect_set_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    rect_set_field(scope, &args, |r, v| r.width = v);
}
fn rect_set_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    rect_set_field(scope, &args, |r, v| r.height = v);
}

fn rect_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(r) = read_rect(scope, args.this().into()) else {
        return;
    };
    let out = v8::Object::new(scope);
    set_num_prop(scope, out, "x", r.x);
    set_num_prop(scope, out, "y", r.y);
    set_num_prop(scope, out, "width", r.width);
    set_num_prop(scope, out, "height", r.height);
    set_num_prop(scope, out, "top", js_min(r.y, r.y + r.height));
    set_num_prop(scope, out, "right", js_max(r.x, r.x + r.width));
    set_num_prop(scope, out, "bottom", js_max(r.y, r.y + r.height));
    set_num_prop(scope, out, "left", js_min(r.x, r.x + r.width));
    rv.set(out.into());
}

/// Install `DOMRectReadOnly` and `DOMRect` into the current context.
pub(super) fn install_rects(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::DomRectReadOnly, rect_ro_ctor, 0)
        .getter("x", rect_get_x)
        .getter("y", rect_get_y)
        .getter("width", rect_get_width)
        .getter("height", rect_get_height)
        .getter("top", rect_get_top)
        .getter("right", rect_get_right)
        .getter("bottom", rect_get_bottom)
        .getter("left", rect_get_left)
        .method("toJSON", rect_to_json, 0)
        .static_method("fromRect", rect_ro_from_rect, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DomRect, rect_ctor, 0)
        .inherit(InterfaceId::DomRectReadOnly)
        .getter_setter("x", rect_get_x, rect_set_x)
        .getter_setter("y", rect_get_y, rect_set_y)
        .getter_setter("width", rect_get_width, rect_set_width)
        .getter_setter("height", rect_get_height, rect_set_height)
        .static_method("fromRect", rect_from_rect, 0)
        .finish();
}
