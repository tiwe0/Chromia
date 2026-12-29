//! Native V8 implementation of HTML §4.12.5.1.14 `Path2D`
//! (`[Exposed=(Window,Worker)]`), backed directly by [`crate::canvas::Path2D`].

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use crate::canvas::Path2D;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_prop, require_construct_call, throw_dom_exception, throw_range_error,
    throw_type_error, to_rust_string, try_get_opt_f64,
};
use crate::js_runtime::webidl::geometry::Matrix4;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Register `Path2D`'s `v8::FunctionTemplate` and install `Path2D` on `globalThis`.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Path2D, path2d_ctor, 0)
        .method("addPath", path2d_add_path, 1)
        .method("closePath", path2d_close_path, 0)
        .method("moveTo", path2d_move_to, 2)
        .method("lineTo", path2d_line_to, 2)
        .method("quadraticCurveTo", path2d_quadratic_curve_to, 4)
        .method("bezierCurveTo", path2d_bezier_curve_to, 6)
        .method("arcTo", path2d_arc_to, 5)
        .method("rect", path2d_rect, 4)
        .method("roundRect", path2d_round_rect, 4)
        .method("arc", path2d_arc, 5)
        .method("ellipse", path2d_ellipse, 7)
        .finish();
}

/// Read the underlying [`Path2D`] handle from a JS value, if it is a native `Path2D`.
pub fn clone_path2d_rc(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Rc<RefCell<Path2D>>> {
    WebIdlStore::clone_rc::<Path2D>(scope, val, InterfaceId::Path2D)
}

fn require_args(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    method: &str,
    min: i32,
) -> bool {
    if args.length() < min {
        let noun = if min == 1 { "argument" } else { "arguments" };
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'Path2D': {min} {noun} required, but only {} present.",
                args.length()
            ),
        );
        false
    } else {
        true
    }
}

fn read_f64_args<const N: usize>(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Option<[f64; N]> {
    let mut out = [0.0_f64; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args.get(idx as i32).number_value(scope)?;
    }
    Some(out)
}

fn path2d_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Path2D") {
        return;
    }
    let path = if args.length() == 0 || args.get(0).is_undefined() {
        Path2D::new()
    } else {
        let arg0 = args.get(0);
        if let Some(other_rc) = WebIdlStore::clone_rc::<Path2D>(scope, arg0, InterfaceId::Path2D) {
            other_rc.borrow().clone()
        } else {
            let Some(svg) = to_rust_string(scope, arg0) else {
                return;
            };
            Path2D::from_svg(&svg)
        }
    };
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::Path2D,
        Rc::new(RefCell::new(path)),
    );
}

fn reconcile_2d(
    scope: &mut v8::PinScope,
    short: Option<f64>,
    long: Option<f64>,
    default: f64,
) -> Result<f64, ()> {
    match (short, long) {
        (Some(s), Some(l)) => {
            if s != l && !(s.is_nan() && l.is_nan()) {
                throw_type_error(
                    scope,
                    "Failed to execute 'addPath' on 'Path2D': Property mismatch on matrix initialization.",
                );
                return Err(());
            }
            Ok(s)
        }
        (Some(v), None) | (None, Some(v)) => Ok(v),
        (None, None) => Ok(default),
    }
}

/// Parse an optional `DOMMatrix2DInit` argument for `Path2D.prototype.addPath`.
/// Returns `Ok(None)` for identity/omitted, `Ok(Some(m))` for parsed 6-element
/// 2D affine entries, or `Err(())` if a JS exception was thrown.
fn parse_matrix_2d_init(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<Option<[f64; 6]>, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    if let Some(mat_rc) =
        WebIdlStore::clone_rc::<Matrix4>(scope, val, InterfaceId::DomMatrixReadOnly)
    {
        let m = *mat_rc.borrow();
        return Ok(Some([m.m[0], m.m[1], m.m[4], m.m[5], m.m[12], m.m[13]]));
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            "Failed to execute 'addPath' on 'Path2D': The provided value is not of type 'DOMMatrix2DInit'.",
        );
        return Err(());
    };
    let a = try_get_opt_f64(scope, obj, "a")?;
    let b = try_get_opt_f64(scope, obj, "b")?;
    let c = try_get_opt_f64(scope, obj, "c")?;
    let d = try_get_opt_f64(scope, obj, "d")?;
    let e = try_get_opt_f64(scope, obj, "e")?;
    let f = try_get_opt_f64(scope, obj, "f")?;

    let m11 = try_get_opt_f64(scope, obj, "m11")?;
    let m12 = try_get_opt_f64(scope, obj, "m12")?;
    let m21 = try_get_opt_f64(scope, obj, "m21")?;
    let m22 = try_get_opt_f64(scope, obj, "m22")?;
    let m41 = try_get_opt_f64(scope, obj, "m41")?;
    let m42 = try_get_opt_f64(scope, obj, "m42")?;

    Ok(Some([
        reconcile_2d(scope, a, m11, 1.0)?,
        reconcile_2d(scope, b, m12, 0.0)?,
        reconcile_2d(scope, c, m21, 0.0)?,
        reconcile_2d(scope, d, m22, 1.0)?,
        reconcile_2d(scope, e, m41, 0.0)?,
        reconcile_2d(scope, f, m42, 0.0)?,
    ]))
}

fn path2d_add_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "addPath", 1) {
        return;
    }
    let Some(self_rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    else {
        return;
    };
    let Some(other_rc) = WebIdlStore::clone_rc::<Path2D>(scope, args.get(0), InterfaceId::Path2D)
    else {
        throw_type_error(
            scope,
            "Failed to execute 'addPath' on 'Path2D': parameter 1 is not of type 'Path2D'.",
        );
        return;
    };
    let matrix = if args.length() >= 2 {
        match parse_matrix_2d_init(scope, args.get(1)) {
            Ok(Some(m)) => {
                if !m.iter().all(|v| v.is_finite()) {
                    return;
                }
                Some([
                    m[0] as f32,
                    m[1] as f32,
                    m[2] as f32,
                    m[3] as f32,
                    m[4] as f32,
                    m[5] as f32,
                ])
            }
            Ok(None) => None,
            Err(()) => return,
        }
    } else {
        None
    };
    // Clone `other` before mutably borrowing `self` so `p.addPath(p)` never aliases.
    let other_snapshot = other_rc.borrow().clone();
    self_rc.borrow_mut().add_path(&other_snapshot, matrix);
}

fn path2d_close_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut().close_path();
    }
}

fn path2d_move_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "moveTo", 2) {
        return;
    }
    let Some([x, y]) = read_f64_args::<2>(scope, &args) else {
        return;
    };
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut().move_to(x as f32, y as f32);
    }
}

fn path2d_line_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "lineTo", 2) {
        return;
    }
    let Some([x, y]) = read_f64_args::<2>(scope, &args) else {
        return;
    };
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut().line_to(x as f32, y as f32);
    }
}

fn path2d_quadratic_curve_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "quadraticCurveTo", 4) {
        return;
    }
    let Some([cpx, cpy, x, y]) = read_f64_args::<4>(scope, &args) else {
        return;
    };
    if ![cpx, cpy, x, y].iter().all(|v| v.is_finite()) {
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut()
            .quadratic_curve_to(cpx as f32, cpy as f32, x as f32, y as f32);
    }
}

fn path2d_bezier_curve_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "bezierCurveTo", 6) {
        return;
    }
    let Some([cp1x, cp1y, cp2x, cp2y, x, y]) = read_f64_args::<6>(scope, &args) else {
        return;
    };
    if ![cp1x, cp1y, cp2x, cp2y, x, y].iter().all(|v| v.is_finite()) {
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut().bezier_curve_to(
            cp1x as f32,
            cp1y as f32,
            cp2x as f32,
            cp2y as f32,
            x as f32,
            y as f32,
        );
    }
}

fn path2d_arc_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "arcTo", 5) {
        return;
    }
    let Some([x1, y1, x2, y2, radius]) = read_f64_args::<5>(scope, &args) else {
        return;
    };
    if ![x1, y1, x2, y2, radius].iter().all(|v| v.is_finite()) {
        return;
    }
    if radius < 0.0 {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'arcTo' on 'Path2D': The radius provided ({radius}) is negative."
            ),
            "IndexSizeError",
        );
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut()
            .arc_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, radius as f32);
    }
}

fn path2d_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "rect", 4) {
        return;
    }
    let Some([x, y, w, h]) = read_f64_args::<4>(scope, &args) else {
        return;
    };
    if ![x, y, w, h].iter().all(|v| v.is_finite()) {
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut().rect(x as f32, y as f32, w as f32, h as f32);
    }
}

fn parse_single_radius(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<Option<(f32, f32)>, ()> {
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let x = try_get_opt_f64(scope, obj, "x")?.unwrap_or(0.0);
        let y = try_get_opt_f64(scope, obj, "y")?.unwrap_or(0.0);
        if !x.is_finite() || !y.is_finite() {
            return Ok(None);
        }
        if x < 0.0 {
            throw_range_error(
                scope,
                &format!(
                    "Failed to execute 'roundRect' on 'Path2D': Radius value {x} is negative."
                ),
            );
            return Err(());
        }
        if y < 0.0 {
            throw_range_error(
                scope,
                &format!(
                    "Failed to execute 'roundRect' on 'Path2D': Radius value {y} is negative."
                ),
            );
            return Err(());
        }
        if x == 0.0 || y == 0.0 {
            return Ok(Some((0.0, 0.0)));
        }
        return Ok(Some((x as f32, y as f32)));
    }
    let r = val.number_value(scope).ok_or(())?;
    if !r.is_finite() {
        return Ok(None);
    }
    if r < 0.0 {
        throw_range_error(
            scope,
            &format!("Failed to execute 'roundRect' on 'Path2D': Radius value {r} is negative."),
        );
        return Err(());
    }
    Ok(Some((r as f32, r as f32)))
}

fn parse_round_rect_radii(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<Option<[(f32, f32); 4]>, ()> {
    if val.is_undefined() {
        return Ok(Some([(0.0, 0.0); 4]));
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let sym_iter = v8::Symbol::get_iterator(scope);
        let iter_prop = obj.get(scope, sym_iter.into()).ok_or(())?;
        if !iter_prop.is_undefined() && !iter_prop.is_null() {
            let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_prop) else {
                throw_type_error(
                    scope,
                    "Failed to execute 'roundRect' on 'Path2D': The provided value cannot be converted to a sequence.",
                );
                return Err(());
            };
            let iter_val = iter_fn.call(scope, obj.into(), &[]).ok_or(())?;
            let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
                throw_type_error(
                    scope,
                    "Failed to execute 'roundRect' on 'Path2D': Invalid radii iterator.",
                );
                return Err(());
            };
            let next_val = get_prop(scope, iter_obj, "next").ok_or(())?;
            let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
                throw_type_error(
                    scope,
                    "Failed to execute 'roundRect' on 'Path2D': Iterator next is not callable.",
                );
                return Err(());
            };
            let mut items = Vec::with_capacity(5);
            loop {
                let step = next_fn.call(scope, iter_obj.into(), &[]).ok_or(())?;
                let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step) else {
                    throw_type_error(
                        scope,
                        "Failed to execute 'roundRect' on 'Path2D': Iterator result is not an object.",
                    );
                    return Err(());
                };
                if get_prop(scope, step_obj, "done")
                    .ok_or(())?
                    .boolean_value(scope)
                {
                    break;
                }
                let elem = get_prop(scope, step_obj, "value").ok_or(())?;
                items.push(elem);
                // Cap iteration past 4 elements to prevent infinite-iterator DoS.
                if items.len() > 4 {
                    break;
                }
            }
            if items.is_empty() || items.len() > 4 {
                throw_range_error(
                    scope,
                    &format!(
                        "Failed to execute 'roundRect' on 'Path2D': {} radii provided. Between one and four radii are necessary.",
                        items.len()
                    ),
                );
                return Err(());
            }
            let mut parsed = Vec::with_capacity(items.len());
            let mut non_finite = false;
            for item in items {
                match parse_single_radius(scope, item)? {
                    Some(pair) => parsed.push(pair),
                    None => non_finite = true,
                }
            }
            if non_finite {
                return Ok(None);
            }
            return Ok(Some(match parsed.as_slice() {
                [r0] => [*r0, *r0, *r0, *r0],
                [r0, r1] => [*r0, *r1, *r0, *r1],
                [r0, r1, r2] => [*r0, *r1, *r2, *r1],
                [r0, r1, r2, r3] => [*r0, *r1, *r2, *r3],
                _ => return Ok(None),
            }));
        }
    }
    let Some(r) = parse_single_radius(scope, val)? else {
        return Ok(None);
    };
    Ok(Some([r, r, r, r]))
}

fn path2d_round_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "roundRect", 4) {
        return;
    }
    let Some([x, y, w, h]) = read_f64_args::<4>(scope, &args) else {
        return;
    };
    let radii_val = if args.length() >= 5 {
        args.get(4)
    } else {
        v8::undefined(scope).into()
    };
    let radii = match parse_round_rect_radii(scope, radii_val) {
        Ok(Some(r)) => r,
        Ok(None) | Err(()) => return,
    };
    if ![x, y, w, h].iter().all(|v| v.is_finite()) {
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut()
            .round_rect(x as f32, y as f32, w as f32, h as f32, radii);
    }
}

fn path2d_arc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "arc", 5) {
        return;
    }
    let Some([x, y, r, start, end]) = read_f64_args::<5>(scope, &args) else {
        return;
    };
    let ccw = args.length() >= 6 && args.get(5).boolean_value(scope);
    if ![x, y, r, start, end].iter().all(|v| v.is_finite()) {
        return;
    }
    if r < 0.0 {
        throw_dom_exception(
            scope,
            &format!("Failed to execute 'arc' on 'Path2D': The radius provided ({r}) is negative."),
            "IndexSizeError",
        );
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut()
            .arc(x as f32, y as f32, r as f32, start as f32, end as f32, ccw);
    }
}

fn path2d_ellipse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "ellipse", 7) {
        return;
    }
    let Some([x, y, rx, ry, rot, start, end]) = read_f64_args::<7>(scope, &args) else {
        return;
    };
    let ccw = args.length() >= 8 && args.get(7).boolean_value(scope);
    if ![x, y, rx, ry, rot, start, end]
        .iter()
        .all(|v| v.is_finite())
    {
        return;
    }
    if rx < 0.0 {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'ellipse' on 'Path2D': The major-axis radius provided ({rx}) is negative."
            ),
            "IndexSizeError",
        );
        return;
    }
    if ry < 0.0 {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'ellipse' on 'Path2D': The minor-axis radius provided ({ry}) is negative."
            ),
            "IndexSizeError",
        );
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<Path2D>(scope, args.this().into(), InterfaceId::Path2D)
    {
        rc.borrow_mut().ellipse(
            x as f32,
            y as f32,
            rx as f32,
            ry as f32,
            rot as f32,
            start as f32,
            end as f32,
            ccw,
        );
    }
}
