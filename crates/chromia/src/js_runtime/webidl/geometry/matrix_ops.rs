//! Transform method callbacks (immutable + `*Self` mutators + `transformPoint`
//! + `setMatrixValue`) for `DOMMatrixReadOnly` and `DOMMatrix`.
//!
//! Every JS argument is coerced BEFORE taking any `RefCell` borrow so re-entrant
//! user getters / `valueOf` callbacks can never trigger a `RefCell` borrow panic.

use deno_core::v8;

use super::css_transform::parse_css_transform;
use super::matrix_init::{new_dom_matrix, parse_dom_matrix_init, read_matrix};
use super::matrix_math::Matrix4;
use super::point_quad::new_dom_point;
use super::rect::{dict_opt_f64, opt_f64_arg};
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error, to_rust_string};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

fn apply_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    rv: &mut v8::ReturnValue,
    in_place: bool,
    op: impl FnOnce(&mut Matrix4),
) {
    if in_place {
        let Some(rc) = WebIdlStore::clone_rc::<Matrix4>(scope, this.into(), InterfaceId::DomMatrix)
        else {
            return;
        };
        op(&mut rc.borrow_mut());
        rv.set(this.into());
    } else {
        let Some(mut copy) = read_matrix(scope, this.into()) else {
            return;
        };
        op(&mut copy);
        if let Some(out) = new_dom_matrix(scope, copy) {
            rv.set(out.into());
        }
    }
}

fn mat_translate_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(tx) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    let Some(ty) = opt_f64_arg(scope, &args, 1, 0.0) else {
        return;
    };
    let Some(tz) = opt_f64_arg(scope, &args, 2, 0.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.translate_self(tx, ty, tz);
    });
}

fn mat_scale_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(sx) = opt_f64_arg(scope, &args, 0, 1.0) else {
        return;
    };
    let Some(sy) = opt_f64_arg(scope, &args, 1, sx) else {
        return;
    };
    let Some(sz) = opt_f64_arg(scope, &args, 2, 1.0) else {
        return;
    };
    let Some(ox) = opt_f64_arg(scope, &args, 3, 0.0) else {
        return;
    };
    let Some(oy) = opt_f64_arg(scope, &args, 4, 0.0) else {
        return;
    };
    let Some(oz) = opt_f64_arg(scope, &args, 5, 0.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.scale_self(sx, sy, sz, ox, oy, oz);
    });
}

pub(super) fn mat_scale_non_uniform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sx) = opt_f64_arg(scope, &args, 0, 1.0) else {
        return;
    };
    let Some(sy) = opt_f64_arg(scope, &args, 1, 1.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, false, |m| {
        m.scale_self(sx, sy, 1.0, 0.0, 0.0, 0.0);
    });
}

fn mat_scale_3d_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(s) = opt_f64_arg(scope, &args, 0, 1.0) else {
        return;
    };
    let Some(ox) = opt_f64_arg(scope, &args, 1, 0.0) else {
        return;
    };
    let Some(oy) = opt_f64_arg(scope, &args, 2, 0.0) else {
        return;
    };
    let Some(oz) = opt_f64_arg(scope, &args, 3, 0.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.scale_self(s, s, s, ox, oy, oz);
    });
}

fn mat_rotate_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(rx) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    let ry = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(v) = args.get(1).number_value(scope) else {
            return;
        };
        Some(v)
    } else {
        None
    };
    let rz = if args.length() >= 3 && !args.get(2).is_undefined() {
        let Some(v) = args.get(2).number_value(scope) else {
            return;
        };
        Some(v)
    } else {
        None
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.rotate_self(rx, ry, rz);
    });
}

fn mat_rotate_from_vector_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(x) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    let Some(y) = opt_f64_arg(scope, &args, 1, 0.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.rotate_from_vector_self(x, y);
    });
}

fn mat_rotate_axis_angle_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(x) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    let Some(y) = opt_f64_arg(scope, &args, 1, 0.0) else {
        return;
    };
    let Some(z) = opt_f64_arg(scope, &args, 2, 0.0) else {
        return;
    };
    let Some(angle) = opt_f64_arg(scope, &args, 3, 0.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.rotate_axis_angle_self(x, y, z, angle);
    });
}

fn mat_skew_x_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(sx) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.skew_x_self(sx);
    });
}

fn mat_skew_y_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
) {
    let Some(sy) = opt_f64_arg(scope, &args, 0, 0.0) else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        m.skew_y_self(sy);
    });
}

fn mat_multiply_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    in_place: bool,
    pre: bool,
) {
    let init = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(other) = parse_dom_matrix_init(scope, init, "Failed to multiply DOMMatrix") else {
        return;
    };
    apply_transform(scope, args.this(), &mut rv, in_place, |m| {
        if pre {
            m.pre_multiply_self(&other);
        } else {
            m.multiply_self(&other);
        }
    });
}

pub(super) fn mat_translate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_translate_impl(scope, args, rv, false);
}
pub(super) fn mat_translate_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_translate_impl(scope, args, rv, true);
}
pub(super) fn mat_scale<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_scale_impl(scope, args, rv, false);
}
pub(super) fn mat_scale_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_scale_impl(scope, args, rv, true);
}
pub(super) fn mat_scale_3d<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_scale_3d_impl(scope, args, rv, false);
}
pub(super) fn mat_scale_3d_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_scale_3d_impl(scope, args, rv, true);
}
pub(super) fn mat_rotate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_rotate_impl(scope, args, rv, false);
}
pub(super) fn mat_rotate_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_rotate_impl(scope, args, rv, true);
}
pub(super) fn mat_rotate_from_vector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_rotate_from_vector_impl(scope, args, rv, false);
}
pub(super) fn mat_rotate_from_vector_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_rotate_from_vector_impl(scope, args, rv, true);
}
pub(super) fn mat_rotate_axis_angle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_rotate_axis_angle_impl(scope, args, rv, false);
}
pub(super) fn mat_rotate_axis_angle_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_rotate_axis_angle_impl(scope, args, rv, true);
}
pub(super) fn mat_skew_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_skew_x_impl(scope, args, rv, false);
}
pub(super) fn mat_skew_x_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_skew_x_impl(scope, args, rv, true);
}
pub(super) fn mat_skew_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_skew_y_impl(scope, args, rv, false);
}
pub(super) fn mat_skew_y_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_skew_y_impl(scope, args, rv, true);
}
pub(super) fn mat_multiply<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_multiply_impl(scope, args, rv, false, false);
}
pub(super) fn mat_multiply_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_multiply_impl(scope, args, rv, true, false);
}
pub(super) fn mat_pre_multiply_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mat_multiply_impl(scope, args, rv, true, true);
}

pub(super) fn mat_flip_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(m) = read_matrix(scope, args.this().into()) else {
        return;
    };
    if let Some(out) = new_dom_matrix(scope, m.flip_x()) {
        rv.set(out.into());
    }
}

pub(super) fn mat_flip_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(m) = read_matrix(scope, args.this().into()) else {
        return;
    };
    if let Some(out) = new_dom_matrix(scope, m.flip_y()) {
        rv.set(out.into());
    }
}

pub(super) fn mat_inverse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    apply_transform(scope, args.this(), &mut rv, false, Matrix4::invert_self);
}

pub(super) fn mat_invert_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    apply_transform(scope, args.this(), &mut rv, true, Matrix4::invert_self);
}

pub(super) fn mat_set_matrix_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setMatrixValue' on 'DOMMatrix': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    match parse_css_transform(&raw) {
        Ok(parsed) => {
            apply_transform(scope, args.this(), &mut rv, true, |m| *m = parsed);
        }
        Err(msg) => throw_dom_exception(
            scope,
            &format!("Failed to execute 'setMatrixValue' on 'DOMMatrix': {msg}"),
            "SyntaxError",
        ),
    }
}

pub(super) fn mat_transform_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(mat) = read_matrix(scope, args.this().into()) else {
        return;
    };
    let (x, y, z, w) = if args.length() >= 1
        && !args.get(0).is_undefined()
        && !args.get(0).is_null()
    {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to execute 'transformPoint' on 'DOMMatrixReadOnly': The provided value is not of type 'DOMPointInit'.",
            );
            return;
        };
        let Some(x) = dict_opt_f64(scope, obj, "x", 0.0) else {
            return;
        };
        let Some(y) = dict_opt_f64(scope, obj, "y", 0.0) else {
            return;
        };
        let Some(z) = dict_opt_f64(scope, obj, "z", 0.0) else {
            return;
        };
        let Some(w) = dict_opt_f64(scope, obj, "w", 1.0) else {
            return;
        };
        (x, y, z, w)
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };
    let (nx, ny, nz, nw) = mat.transform_point(x, y, z, w);
    if let Some(pt) = new_dom_point(scope, nx, ny, nz, nw) {
        rv.set(pt.into());
    }
}
