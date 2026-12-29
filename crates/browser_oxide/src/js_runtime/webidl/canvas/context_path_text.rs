//! Path construction and Skia path replay shared by `CanvasRenderingContext2D`
//! and `OffscreenCanvasRenderingContext2D`.

use deno_core::v8;

use super::context_state::{clone_ctx_rc, resolve_canvas_id};
use super::context_state_ops::{read_f64s, require_ctx_args};
use super::with_canvas2d_mut;
use crate::canvas::{Canvas2D, Path2D};
use crate::js_runtime::webidl::builder::{
    get_prop, throw_dom_exception, throw_range_error, throw_type_error, try_get_opt_f64,
};

/// Replay an arbitrary [`Path2D`] onto `canvas` via Skia path iteration so
/// `ctx.fill(path2d)` / `ctx.stroke(path2d)` render real pixels cleanly.
pub(super) fn replay_path_to_canvas(canvas: &mut Canvas2D, path: &Path2D) {
    canvas.begin_path();
    let Some(sk_path) = path.to_skia_path() else {
        return;
    };
    let mut iter = skia_safe::path::Iter::new(&sk_path, false);
    while let Some((verb, pts)) = iter.next() {
        match verb {
            skia_safe::path::Verb::Move if !pts.is_empty() => {
                canvas.move_to(pts[0].x, pts[0].y);
            }
            skia_safe::path::Verb::Line if pts.len() >= 2 => {
                canvas.line_to(pts[1].x, pts[1].y);
            }
            skia_safe::path::Verb::Quad if pts.len() >= 3 => {
                canvas.quadratic_curve_to(pts[1].x, pts[1].y, pts[2].x, pts[2].y);
            }
            skia_safe::path::Verb::Conic if pts.len() >= 3 => {
                let w = iter.conic_weight().unwrap_or(1.0);
                let mut quads = [skia_safe::Point::default(); 5];
                if let Some(n) = skia_safe::Path::convert_conic_to_quads(
                    pts[0], pts[1], pts[2], w, &mut quads, 1,
                ) {
                    for i in 0..n {
                        let q1 = quads[i * 2 + 1];
                        let q2 = quads[i * 2 + 2];
                        canvas.quadratic_curve_to(q1.x, q1.y, q2.x, q2.y);
                    }
                } else {
                    canvas.quadratic_curve_to(pts[1].x, pts[1].y, pts[2].x, pts[2].y);
                }
            }
            skia_safe::path::Verb::Cubic if pts.len() >= 4 => {
                canvas.bezier_curve_to(pts[1].x, pts[1].y, pts[2].x, pts[2].y, pts[3].x, pts[3].y);
            }
            skia_safe::path::Verb::Close => canvas.close_path(),
            _ => {}
        }
    }
}

pub(super) fn ctx_begin_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    rc.borrow_mut().current_path.clear();
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, Canvas2D::begin_path);
    }
}

pub(super) fn ctx_close_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    rc.borrow_mut().current_path.close_path();
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, Canvas2D::close_path);
    }
}

pub(super) fn ctx_move_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "moveTo", 2) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([x, y]) = read_f64s::<2>(scope, &args) else {
        return;
    };
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    rc.borrow_mut().current_path.move_to(x as f32, y as f32);
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.move_to(x as f32, y as f32));
    }
}

pub(super) fn ctx_line_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "lineTo", 2) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([x, y]) = read_f64s::<2>(scope, &args) else {
        return;
    };
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    rc.borrow_mut().current_path.line_to(x as f32, y as f32);
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.line_to(x as f32, y as f32));
    }
}

pub(super) fn ctx_quadratic_curve_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "quadraticCurveTo", 4) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([cpx, cpy, x, y]) = read_f64s::<4>(scope, &args) else {
        return;
    };
    if ![cpx, cpy, x, y].iter().all(|v| v.is_finite()) {
        return;
    }
    rc.borrow_mut()
        .current_path
        .quadratic_curve_to(cpx as f32, cpy as f32, x as f32, y as f32);
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.quadratic_curve_to(cpx as f32, cpy as f32, x as f32, y as f32)
        });
    }
}

pub(super) fn ctx_bezier_curve_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "bezierCurveTo", 6) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([cp1x, cp1y, cp2x, cp2y, x, y]) = read_f64s::<6>(scope, &args) else {
        return;
    };
    if ![cp1x, cp1y, cp2x, cp2y, x, y].iter().all(|v| v.is_finite()) {
        return;
    }
    rc.borrow_mut().current_path.bezier_curve_to(
        cp1x as f32,
        cp1y as f32,
        cp2x as f32,
        cp2y as f32,
        x as f32,
        y as f32,
    );
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.bezier_curve_to(
                cp1x as f32,
                cp1y as f32,
                cp2x as f32,
                cp2y as f32,
                x as f32,
                y as f32,
            )
        });
    }
}

pub(super) fn ctx_arc_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "arcTo", 5) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([x1, y1, x2, y2, r]) = read_f64s::<5>(scope, &args) else {
        return;
    };
    if ![x1, y1, x2, y2, r].iter().all(|v| v.is_finite()) {
        return;
    }
    if r < 0.0 {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'arcTo' on 'CanvasRenderingContext2D': The radius provided ({r}) is negative."
            ),
            "IndexSizeError",
        );
        return;
    }
    rc.borrow_mut()
        .current_path
        .arc_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, r as f32);
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.arc_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, r as f32)
        });
    }
}

pub(super) fn ctx_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "rect", 4) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([x, y, w, h]) = read_f64s::<4>(scope, &args) else {
        return;
    };
    if ![x, y, w, h].iter().all(|v| v.is_finite()) {
        return;
    }
    rc.borrow_mut()
        .current_path
        .rect(x as f32, y as f32, w as f32, h as f32);
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.move_to(x as f32, y as f32);
            c.line_to((x + w) as f32, y as f32);
            c.line_to((x + w) as f32, (y + h) as f32);
            c.line_to(x as f32, (y + h) as f32);
            c.close_path();
        });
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
        if x < 0.0 || y < 0.0 {
            throw_range_error(
                scope,
                "Failed to execute 'roundRect' on 'CanvasRenderingContext2D': Radius value is negative.",
            );
            return Err(());
        }
        return Ok(Some(if x == 0.0 || y == 0.0 {
            (0.0, 0.0)
        } else {
            (x as f32, y as f32)
        }));
    }
    let r = val.number_value(scope).ok_or(())?;
    if !r.is_finite() {
        return Ok(None);
    }
    if r < 0.0 {
        throw_range_error(
            scope,
            "Failed to execute 'roundRect' on 'CanvasRenderingContext2D': Radius value is negative.",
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
                    "Failed to execute 'roundRect' on 'CanvasRenderingContext2D': The provided value cannot be converted to a sequence.",
                );
                return Err(());
            };
            let iter_val = iter_fn.call(scope, obj.into(), &[]).ok_or(())?;
            let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
                return Err(());
            };
            let next_val = get_prop(scope, iter_obj, "next").ok_or(())?;
            let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
                return Err(());
            };
            let mut items = Vec::with_capacity(5);
            loop {
                let step = next_fn.call(scope, iter_obj.into(), &[]).ok_or(())?;
                let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step) else {
                    return Err(());
                };
                if get_prop(scope, step_obj, "done")
                    .ok_or(())?
                    .boolean_value(scope)
                {
                    break;
                }
                items.push(get_prop(scope, step_obj, "value").ok_or(())?);
                if items.len() > 4 {
                    break;
                }
            }
            if items.is_empty() || items.len() > 4 {
                throw_range_error(
                    scope,
                    &format!(
                        "Failed to execute 'roundRect' on 'CanvasRenderingContext2D': {} radii provided. Between one and four radii are necessary.",
                        items.len()
                    ),
                );
                return Err(());
            }
            let mut parsed = Vec::with_capacity(items.len());
            let mut non_finite = false;
            for item in items {
                match parse_single_radius(scope, item)? {
                    Some(p) => parsed.push(p),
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

pub(super) fn ctx_round_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "roundRect", 4) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([x, y, w, h]) = read_f64s::<4>(scope, &args) else {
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
    let snapshot = {
        let mut st = rc.borrow_mut();
        st.current_path
            .round_rect(x as f32, y as f32, w as f32, h as f32, radii);
        st.current_path.clone()
    };
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| replay_path_to_canvas(c, &snapshot));
    }
}

pub(super) fn ctx_arc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "arc", 5) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([x, y, r, start, end]) = read_f64s::<5>(scope, &args) else {
        return;
    };
    let ccw = args.length() >= 6 && args.get(5).boolean_value(scope);
    if ![x, y, r, start, end].iter().all(|v| v.is_finite()) {
        return;
    }
    if r < 0.0 {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'arc' on 'CanvasRenderingContext2D': The radius provided ({r}) is negative."
            ),
            "IndexSizeError",
        );
        return;
    }
    rc.borrow_mut()
        .current_path
        .arc(x as f32, y as f32, r as f32, start as f32, end as f32, ccw);
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.arc(x as f32, y as f32, r as f32, start as f32, end as f32, ccw)
        });
    }
}

pub(super) fn ctx_ellipse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "ellipse", 7) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some([x, y, rx, ry, rot, start, end]) = read_f64s::<7>(scope, &args) else {
        return;
    };
    let ccw = args.length() >= 8 && args.get(7).boolean_value(scope);
    if ![x, y, rx, ry, rot, start, end]
        .iter()
        .all(|v| v.is_finite())
    {
        return;
    }
    if rx < 0.0 || ry < 0.0 {
        throw_dom_exception(
            scope,
            "Failed to execute 'ellipse' on 'CanvasRenderingContext2D': The radius provided is negative.",
            "IndexSizeError",
        );
        return;
    }
    rc.borrow_mut().current_path.ellipse(
        x as f32,
        y as f32,
        rx as f32,
        ry as f32,
        rot as f32,
        start as f32,
        end as f32,
        ccw,
    );
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.ellipse(
                x as f32,
                y as f32,
                rx as f32,
                ry as f32,
                rot as f32,
                start as f32,
                end as f32,
                ccw,
            )
        });
    }
}
