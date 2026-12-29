//! Constructors, `DOMMatrixInit` dictionary validation, sequence parsing, and
//! static factory methods (`fromMatrix`, `fromFloat32Array`, `fromFloat64Array`)
//! for `DOMMatrixReadOnly` and `DOMMatrix`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::css_transform::parse_css_transform;
use super::matrix_math::Matrix4;
use super::rect::dict_opt_f64;
use crate::js_runtime::webidl::builder::{
    get_opt_bool, get_prop, require_construct_call, throw_dom_exception, throw_type_error,
    to_rust_string,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Construct a native `DOMMatrixReadOnly` instance from Rust.
pub fn new_dom_matrix_readonly<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mat: Matrix4,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::DomMatrixReadOnly,
        Rc::new(RefCell::new(mat)),
    )
}

/// Construct a native mutable `DOMMatrix` instance from Rust.
pub fn new_dom_matrix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mat: Matrix4,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::DomMatrix, Rc::new(RefCell::new(mat)))
}

pub(super) fn read_matrix(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<Matrix4> {
    let rc = WebIdlStore::clone_rc::<Matrix4>(scope, val, InterfaceId::DomMatrixReadOnly)?;
    let m = *rc.borrow();
    Some(m)
}

/// Read an optional numeric property from `obj`, returning `Ok(None)` if absent
/// or `undefined`, `Ok(Some(v))` if present, or `Err(())` if JS threw.
fn opt_dict_num(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<f64>, ()> {
    let val = get_prop(scope, obj, key).ok_or(())?;
    if val.is_undefined() {
        return Ok(None);
    }
    val.number_value(scope).map(Some).ok_or(())
}

/// Reconcile a 2D alias (`a`..`f`) with its 4x4 counterpart (`m11`..`m42`) per W3C §6.1.
fn reconcile_pair(
    scope: &mut v8::PinScope,
    short: Option<f64>,
    long: Option<f64>,
    default: f64,
    caller: &str,
) -> Option<f64> {
    match (short, long) {
        (Some(s), Some(l)) => {
            if s != l && !(s.is_nan() && l.is_nan()) {
                throw_type_error(
                    scope,
                    &format!("{caller}: Conflicting 2D and 3D matrix members in DOMMatrixInit."),
                );
                return None;
            }
            Some(s)
        }
        (Some(v), None) | (None, Some(v)) => Some(v),
        (None, None) => Some(default),
    }
}

/// Parse a `DOMMatrixInit` dictionary (or existing `DOMMatrixReadOnly`/`DOMMatrix`)
/// per W3C Geometry §6.1 `validate and fixup`.
pub(super) fn parse_dom_matrix_init(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    caller: &str,
) -> Option<Matrix4> {
    if val.is_undefined() || val.is_null() {
        return Some(Matrix4::identity());
    }
    if let Some(m) = read_matrix(scope, val) {
        return Some(m);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!("{caller}: The provided value is not of type 'DOMMatrixInit'."),
        );
        return None;
    };

    let a = opt_dict_num(scope, obj, "a").ok()?;
    let b = opt_dict_num(scope, obj, "b").ok()?;
    let c = opt_dict_num(scope, obj, "c").ok()?;
    let d = opt_dict_num(scope, obj, "d").ok()?;
    let e = opt_dict_num(scope, obj, "e").ok()?;
    let f = opt_dict_num(scope, obj, "f").ok()?;

    let m11_raw = opt_dict_num(scope, obj, "m11").ok()?;
    let m12_raw = opt_dict_num(scope, obj, "m12").ok()?;
    let m21_raw = opt_dict_num(scope, obj, "m21").ok()?;
    let m22_raw = opt_dict_num(scope, obj, "m22").ok()?;
    let m41_raw = opt_dict_num(scope, obj, "m41").ok()?;
    let m42_raw = opt_dict_num(scope, obj, "m42").ok()?;

    let m11 = reconcile_pair(scope, a, m11_raw, 1.0, caller)?;
    let m12 = reconcile_pair(scope, b, m12_raw, 0.0, caller)?;
    let m21 = reconcile_pair(scope, c, m21_raw, 0.0, caller)?;
    let m22 = reconcile_pair(scope, d, m22_raw, 1.0, caller)?;
    let m41 = reconcile_pair(scope, e, m41_raw, 0.0, caller)?;
    let m42 = reconcile_pair(scope, f, m42_raw, 0.0, caller)?;

    let m13 = dict_opt_f64(scope, obj, "m13", 0.0)?;
    let m14 = dict_opt_f64(scope, obj, "m14", 0.0)?;
    let m23 = dict_opt_f64(scope, obj, "m23", 0.0)?;
    let m24 = dict_opt_f64(scope, obj, "m24", 0.0)?;
    let m31 = dict_opt_f64(scope, obj, "m31", 0.0)?;
    let m32 = dict_opt_f64(scope, obj, "m32", 0.0)?;
    let m33 = dict_opt_f64(scope, obj, "m33", 1.0)?;
    let m34 = dict_opt_f64(scope, obj, "m34", 0.0)?;
    let m43 = dict_opt_f64(scope, obj, "m43", 0.0)?;
    let m44 = dict_opt_f64(scope, obj, "m44", 1.0)?;

    let has_3d_values = m13 != 0.0
        || m14 != 0.0
        || m23 != 0.0
        || m24 != 0.0
        || m31 != 0.0
        || m32 != 0.0
        || m33 != 1.0
        || m34 != 0.0
        || m43 != 0.0
        || m44 != 1.0;

    let is_2d = match get_opt_bool(scope, obj, "is2D") {
        Some(true) => {
            if has_3d_values {
                throw_type_error(
                    scope,
                    &format!("{caller}: is2D is true but 3D matrix entries are non-identity."),
                );
                return None;
            }
            true
        }
        Some(false) => false,
        None => !has_3d_values,
    };

    Some(Matrix4 {
        m: [
            m11, m12, m13, m14, m21, m22, m23, m24, m31, m32, m33, m34, m41, m42, m43, m44,
        ],
        is_2d,
    })
}

fn matrix_from_number_slice(
    scope: &mut v8::PinScope,
    nums: &[f64],
    caller: &str,
) -> Option<Matrix4> {
    match nums.len() {
        6 => Some(Matrix4::from_2d(
            nums[0], nums[1], nums[2], nums[3], nums[4], nums[5],
        )),
        16 => {
            let mut arr = [0.0; 16];
            arr.copy_from_slice(nums);
            Some(Matrix4::from_3d(arr))
        }
        len => {
            throw_type_error(
                scope,
                &format!(
                    "{caller}: The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix (got {len})."
                ),
            );
            None
        }
    }
}

fn parse_ctor_init(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    caller: &str,
) -> Option<Matrix4> {
    if val.is_undefined() {
        return Some(Matrix4::identity());
    }
    if val.is_string() {
        let raw = to_rust_string(scope, val)?;
        return match parse_css_transform(&raw) {
            Ok(m) => Some(m),
            Err(msg) => {
                throw_dom_exception(scope, &format!("{caller}: {msg}"), "SyntaxError");
                None
            }
        };
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let sym_iter = v8::Symbol::get_iterator(scope);
        let iter_val = obj.get(scope, sym_iter.into())?;
        if let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_val) {
            let iter_obj_val = iter_fn.call(scope, obj.into(), &[])?;
            let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_obj_val) else {
                throw_type_error(scope, &format!("{caller}: Invalid iterable."));
                return None;
            };
            let next_val = get_prop(scope, iter_obj, "next")?;
            let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
                throw_type_error(scope, &format!("{caller}: Iterator next is not callable."));
                return None;
            };
            let mut nums = Vec::new();
            loop {
                let step = next_fn.call(scope, iter_obj.into(), &[])?;
                let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step) else {
                    throw_type_error(
                        scope,
                        &format!("{caller}: Iterator result is not an object."),
                    );
                    return None;
                };
                if get_prop(scope, step_obj, "done")
                    .map(|v| v.boolean_value(scope))
                    .unwrap_or(false)
                {
                    break;
                }
                let elem = get_prop(scope, step_obj, "value")
                    .unwrap_or_else(|| v8::undefined(scope).into());
                nums.push(elem.number_value(scope)?);
            }
            return matrix_from_number_slice(scope, &nums, caller);
        }
    }
    let raw = to_rust_string(scope, val)?;
    match parse_css_transform(&raw) {
        Ok(m) => Some(m),
        Err(msg) => {
            throw_dom_exception(scope, &format!("{caller}: {msg}"), "SyntaxError");
            None
        }
    }
}

fn matrix_ctor_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    id: InterfaceId,
) {
    if !require_construct_call(scope, &args, id.name()) {
        return;
    }
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(mat) = parse_ctor_init(scope, init, &format!("Failed to construct '{}'", id.name()))
    else {
        return;
    };
    WebIdlStore::wrap(scope, args.this(), id, Rc::new(RefCell::new(mat)));
}

pub(super) fn mat_ro_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    matrix_ctor_impl(scope, args, InterfaceId::DomMatrixReadOnly);
}

pub(super) fn mat_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    matrix_ctor_impl(scope, args, InterfaceId::DomMatrix);
}

fn mat_from_matrix_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    mutable: bool,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let caller = if mutable {
        "Failed to execute 'fromMatrix' on 'DOMMatrix'"
    } else {
        "Failed to execute 'fromMatrix' on 'DOMMatrixReadOnly'"
    };
    let Some(mat) = parse_dom_matrix_init(scope, init, caller) else {
        return;
    };
    let obj = if mutable {
        new_dom_matrix(scope, mat)
    } else {
        new_dom_matrix_readonly(scope, mat)
    };
    if let Some(o) = obj {
        rv.set(o.into());
    }
}

pub(super) fn mat_ro_from_matrix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_from_matrix_impl(scope, args, rv, false);
}

pub(super) fn mat_from_matrix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_from_matrix_impl(scope, args, rv, true);
}

fn mat_from_f32_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    mutable: bool,
) {
    let caller = if mutable {
        "Failed to execute 'fromFloat32Array' on 'DOMMatrix'"
    } else {
        "Failed to execute 'fromFloat32Array' on 'DOMMatrixReadOnly'"
    };
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok(f32_arr) = v8::Local::<v8::Float32Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            &format!("{caller}: parameter 1 is not of type 'Float32Array'."),
        );
        return;
    };
    let byte_len = f32_arr.byte_length();
    let mut raw = vec![0u8; byte_len];
    if byte_len > 0 {
        let copied = f32_arr.copy_contents(&mut raw);
        raw.truncate(copied);
    }
    let nums: Vec<f64> = raw
        .chunks_exact(4)
        .map(|c| f64::from(f32::from_ne_bytes([c[0], c[1], c[2], c[3]])))
        .collect();
    let Some(mat) = matrix_from_number_slice(scope, &nums, caller) else {
        return;
    };
    let obj = if mutable {
        new_dom_matrix(scope, mat)
    } else {
        new_dom_matrix_readonly(scope, mat)
    };
    if let Some(o) = obj {
        rv.set(o.into());
    }
}

fn mat_from_f64_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    mutable: bool,
) {
    let caller = if mutable {
        "Failed to execute 'fromFloat64Array' on 'DOMMatrix'"
    } else {
        "Failed to execute 'fromFloat64Array' on 'DOMMatrixReadOnly'"
    };
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok(f64_arr) = v8::Local::<v8::Float64Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            &format!("{caller}: parameter 1 is not of type 'Float64Array'."),
        );
        return;
    };
    let byte_len = f64_arr.byte_length();
    let mut raw = vec![0u8; byte_len];
    if byte_len > 0 {
        let copied = f64_arr.copy_contents(&mut raw);
        raw.truncate(copied);
    }
    let nums: Vec<f64> = raw
        .chunks_exact(8)
        .map(|c| f64::from_ne_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
        .collect();
    let Some(mat) = matrix_from_number_slice(scope, &nums, caller) else {
        return;
    };
    let obj = if mutable {
        new_dom_matrix(scope, mat)
    } else {
        new_dom_matrix_readonly(scope, mat)
    };
    if let Some(o) = obj {
        rv.set(o.into());
    }
}

pub(super) fn mat_ro_from_f32<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_from_f32_impl(scope, args, rv, false);
}

pub(super) fn mat_from_f32<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_from_f32_impl(scope, args, rv, true);
}

pub(super) fn mat_ro_from_f64<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_from_f64_impl(scope, args, rv, false);
}

pub(super) fn mat_from_f64<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_from_f64_impl(scope, args, rv, true);
}
