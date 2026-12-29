//! `fill`, `stroke`, `clip`, hit-testing (`isPointInPath`/`isPointInStroke`),
//! text rendering/measurement, and focus methods shared by
//! `CanvasRenderingContext2D` and `OffscreenCanvasRenderingContext2D`.

use deno_core::v8;

use super::context_path_text::replay_path_to_canvas;
use super::context_state::{clone_ctx_rc, resolve_canvas_id};
use super::context_state_ops::require_ctx_args;
use super::metrics_style::new_text_metrics;
use super::path2d::clone_path2d_rc;
use super::{stealth_canvas_params, with_canvas2d, with_canvas2d_mut};
use crate::canvas::text::TextMetrics as CanvasTextMetrics;
use crate::canvas::{Canvas2D, Path2D};
use crate::js_runtime::webidl::builder::{throw_type_error, to_rust_string};

pub(super) fn ctx_fill<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let ext_path = if args.length() >= 1 {
        clone_path2d_rc(scope, args.get(0)).map(|p| p.borrow().clone())
    } else {
        None
    };
    let Some(cid) = id else {
        return;
    };
    if let Some(path) = ext_path {
        let cur_backup = rc.borrow().current_path.clone();
        with_canvas2d_mut(scope, cid, |c| {
            replay_path_to_canvas(c, &path);
            c.fill();
            replay_path_to_canvas(c, &cur_backup);
        });
    } else {
        with_canvas2d_mut(scope, cid, Canvas2D::fill);
    }
}

pub(super) fn ctx_stroke<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let ext_path = if args.length() >= 1 {
        clone_path2d_rc(scope, args.get(0)).map(|p| p.borrow().clone())
    } else {
        None
    };
    let Some(cid) = id else {
        return;
    };
    if let Some(path) = ext_path {
        let cur_backup = rc.borrow().current_path.clone();
        with_canvas2d_mut(scope, cid, |c| {
            replay_path_to_canvas(c, &path);
            c.stroke();
            replay_path_to_canvas(c, &cur_backup);
        });
    } else {
        with_canvas2d_mut(scope, cid, Canvas2D::stroke);
    }
}

pub(super) fn ctx_clip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
    }
}

fn transformed_sk_path(path: &Path2D, m: [f64; 6], even_odd: bool) -> Option<skia_safe::Path> {
    let mut sk = path.to_skia_path()?;
    let mut mat = skia_safe::Matrix::new_identity();
    mat.set_9(&[
        m[0] as f32,
        m[2] as f32,
        m[4] as f32,
        m[1] as f32,
        m[3] as f32,
        m[5] as f32,
        0.0,
        0.0,
        1.0,
    ]);
    sk = sk.make_transform(&mat);
    sk.set_fill_type(if even_odd {
        skia_safe::PathFillType::EvenOdd
    } else {
        skia_safe::PathFillType::Winding
    });
    Some(sk)
}

pub(super) fn ctx_is_point_in_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "isPointInPath", 2) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    let (path, x, y, rule_arg) = if let Some(p_rc) = clone_path2d_rc(scope, args.get(0)) {
        if !require_ctx_args(scope, &args, "isPointInPath", 3) {
            return;
        }
        let Some(x) = args.get(1).number_value(scope) else {
            return;
        };
        let Some(y) = args.get(2).number_value(scope) else {
            return;
        };
        (p_rc.borrow().clone(), x, y, args.get(3))
    } else {
        let Some(x) = args.get(0).number_value(scope) else {
            return;
        };
        let Some(y) = args.get(1).number_value(scope) else {
            return;
        };
        (rc.borrow().current_path.clone(), x, y, args.get(2))
    };
    if !x.is_finite() || !y.is_finite() {
        rv.set_bool(false);
        return;
    }
    let even_odd = if !rule_arg.is_undefined() {
        let Some(rule) = to_rust_string(scope, rule_arg) else {
            return;
        };
        match rule.as_str() {
            "evenodd" => true,
            "nonzero" => false,
            other => {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to execute 'isPointInPath' on 'CanvasRenderingContext2D': The provided value '{other}' is not a valid enum value of type CanvasFillRule."
                    ),
                );
                return;
            }
        }
    } else {
        false
    };
    let m = rc.borrow().cur.matrix;
    let hit = transformed_sk_path(&path, m, even_odd)
        .map(|sk| sk.contains(skia_safe::Point::new(x as f32, y as f32)))
        .unwrap_or(false);
    rv.set_bool(hit);
}

pub(super) fn ctx_is_point_in_stroke<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "isPointInStroke", 2) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    let (path, x, y) = if let Some(p_rc) = clone_path2d_rc(scope, args.get(0)) {
        if !require_ctx_args(scope, &args, "isPointInStroke", 3) {
            return;
        }
        let Some(x) = args.get(1).number_value(scope) else {
            return;
        };
        let Some(y) = args.get(2).number_value(scope) else {
            return;
        };
        (p_rc.borrow().clone(), x, y)
    } else {
        let Some(x) = args.get(0).number_value(scope) else {
            return;
        };
        let Some(y) = args.get(1).number_value(scope) else {
            return;
        };
        (rc.borrow().current_path.clone(), x, y)
    };
    if !x.is_finite() || !y.is_finite() {
        rv.set_bool(false);
        return;
    }
    let (m, lw) = {
        let st = rc.borrow();
        (st.cur.matrix, st.cur.line_width as f32)
    };
    let hit = transformed_sk_path(&path, m, false)
        .map(|sk| {
            let mut paint = skia_safe::Paint::default();
            paint.set_style(skia_safe::PaintStyle::Stroke);
            paint.set_stroke_width(lw);
            let mut dst = skia_safe::PathBuilder::new();
            skia_safe::path_utils::fill_path_with_paint(&sk, &paint, &mut dst, None, None);
            dst.detach()
                .contains(skia_safe::Point::new(x as f32, y as f32))
        })
        .unwrap_or(false);
    rv.set_bool(hit);
}

pub(super) fn ctx_fill_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "fillText", 3) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(x) = args.get(1).number_value(scope) else {
        return;
    };
    let Some(y) = args.get(2).number_value(scope) else {
        return;
    };
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.fill_text(&text, x as f32, y as f32));
    }
}

pub(super) fn ctx_stroke_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "strokeText", 3) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(x) = args.get(1).number_value(scope) else {
        return;
    };
    let Some(y) = args.get(2).number_value(scope) else {
        return;
    };
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.stroke_text(&text, x as f32, y as f32));
    }
}

pub(super) fn ctx_measure_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "measureText", 1) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let font_str = rc.borrow().cur.font.clone();
    let (os_name, _) = stealth_canvas_params(scope);
    let metrics = id
        .and_then(|cid| with_canvas2d(scope, cid, |c| c.measure_text_metrics(&text)))
        .unwrap_or_else(CanvasTextMetrics::zero);
    if let Some(tm) = new_text_metrics(scope, metrics, &font_str, &os_name, &text) {
        rv.set(tm.into());
    }
}

pub(super) fn ctx_draw_focus_if_needed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _ = require_ctx_args(scope, &args, "drawFocusIfNeeded", 1);
}
