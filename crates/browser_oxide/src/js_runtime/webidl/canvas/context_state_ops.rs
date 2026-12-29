//! State stack (`save`/`restore`/`reset`), transforms, line dash, and
//! rectangle methods shared by `CanvasRenderingContext2D` and
//! `OffscreenCanvasRenderingContext2D`.

use deno_core::v8;

use super::context_state::{
    clone_ctx_rc, ctx_owner_canvas, resolve_canvas_id, PRIV_FILL_OBJ, PRIV_STROKE_OBJ,
    PRIV_STYLE_STACK,
};
use super::metrics_style::parse_dom_matrix_2d_init;
use super::{canvas_dimensions, with_canvas2d_mut};
use crate::canvas::Canvas2D;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::geometry::{new_dom_matrix, Matrix4};

pub(super) fn read_f64s<const N: usize>(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Option<[f64; N]> {
    let mut out = [0.0_f64; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        *slot = args.get(idx as i32).number_value(scope)?;
    }
    Some(out)
}

pub(super) fn require_ctx_args(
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
                "Failed to execute '{method}' on 'CanvasRenderingContext2D': {min} {noun} required, but only {} present.",
                args.length()
            ),
        );
        false
    } else {
        true
    }
}

// ============================================================================
// State stack & lifecycle
// ============================================================================

pub(super) fn ctx_save<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    {
        let mut st = rc.borrow_mut();
        let snap = st.cur.clone();
        st.stack.push(snap);
    }
    let stack_arr = match get_private(scope, args.this(), PRIV_STYLE_STACK)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        Some(a) => a,
        None => {
            let a = v8::Array::new(scope, 0);
            set_private(scope, args.this(), PRIV_STYLE_STACK, a.into());
            a
        }
    };
    let pair = v8::Array::new(scope, 2);
    let f_val = get_private(scope, args.this(), PRIV_FILL_OBJ)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let s_val = get_private(scope, args.this(), PRIV_STROKE_OBJ)
        .unwrap_or_else(|| v8::undefined(scope).into());
    pair.set_index(scope, 0, f_val);
    pair.set_index(scope, 1, s_val);
    let idx = stack_arr.length();
    stack_arr.set_index(scope, idx, pair.into());

    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, Canvas2D::save);
    }
}

pub(super) fn ctx_restore<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let restored = {
        let mut st = rc.borrow_mut();
        if let Some(prev) = st.stack.pop() {
            st.cur = prev;
            true
        } else {
            false
        }
    };
    if restored {
        if let Some(stack_arr) = get_private(scope, args.this(), PRIV_STYLE_STACK)
            .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        {
            let len = stack_arr.length();
            if len > 0 {
                let last_idx = len - 1;
                if let Some(pair) = stack_arr
                    .get_index(scope, last_idx)
                    .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
                {
                    if let Some(fv) = pair.get_index(scope, 0) {
                        if fv.is_undefined() {
                            delete_private(scope, args.this(), PRIV_FILL_OBJ);
                        } else {
                            set_private(scope, args.this(), PRIV_FILL_OBJ, fv);
                        }
                    }
                    if let Some(sv) = pair.get_index(scope, 1) {
                        if sv.is_undefined() {
                            delete_private(scope, args.this(), PRIV_STROKE_OBJ);
                        } else {
                            set_private(scope, args.this(), PRIV_STROKE_OBJ, sv);
                        }
                    }
                }
                let _ = stack_arr.delete_index(scope, last_idx);
                if let Some(lk) = v8_str(scope, "length") {
                    let new_len = v8::Integer::new_from_unsigned(scope, last_idx);
                    let _ = stack_arr.set(scope, lk.into(), new_len.into());
                }
            }
        }
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, Canvas2D::restore);
        }
    }
}

pub(super) fn ctx_reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let stack_depth = {
        let mut st = rc.borrow_mut();
        let depth = st.stack.len();
        st.reset_fields();
        depth
    };
    delete_private(scope, args.this(), PRIV_FILL_OBJ);
    delete_private(scope, args.this(), PRIV_STROKE_OBJ);
    delete_private(scope, args.this(), PRIV_STYLE_STACK);

    let (w, h) = ctx_owner_canvas(scope, args.this())
        .map(|c| canvas_dimensions(scope, c))
        .unwrap_or((300, 150));

    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            for _ in 0..stack_depth {
                c.restore();
            }
            c.reset_transform();
            c.begin_path();
            c.set_fill_color(0, 0, 0, 1.0);
            c.set_stroke_color(0, 0, 0, 1.0);
            c.set_line_width(1.0);
            c.set_global_alpha(1.0);
            c.set_global_composite_operation("source-over");
            c.set_font("10px sans-serif");
            c.set_shadow_blur(0.0);
            c.set_shadow_offset_x(0.0);
            c.set_shadow_offset_y(0.0);
            c.set_shadow_color(0, 0, 0, 0);
            c.set_filter("none");
            c.clear_rect(0.0, 0.0, w as f32, h as f32);
        });
    }
}

pub(super) fn ctx_is_context_lost<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

pub(super) fn ctx_get_context_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let st = rc.borrow();
    let obj = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "alpha") {
        let v = v8::Boolean::new(scope, st.alpha);
        let _ = obj.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "colorSpace") {
        if let Some(v) = v8_str(scope, &st.color_space) {
            let _ = obj.set(scope, k.into(), v.into());
        }
    }
    if let Some(k) = v8_str(scope, "desynchronized") {
        let v = v8::Boolean::new(scope, st.desynchronized);
        let _ = obj.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "willReadFrequently") {
        let v = v8::Boolean::new(scope, st.will_read_frequently);
        let _ = obj.set(scope, k.into(), v.into());
    }
    rv.set(obj.into());
}

// ============================================================================
// Transforms & line dash
// ============================================================================

pub(super) fn ctx_scale<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "scale", 2) {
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
    {
        let mut st = rc.borrow_mut();
        st.cur.matrix[0] *= x;
        st.cur.matrix[1] *= x;
        st.cur.matrix[2] *= y;
        st.cur.matrix[3] *= y;
    }
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.scale(x as f32, y as f32));
    }
}

pub(super) fn ctx_rotate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "rotate", 1) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(angle) = args.get(0).number_value(scope) else {
        return;
    };
    if !angle.is_finite() {
        return;
    }
    {
        let mut st = rc.borrow_mut();
        let (s, c) = angle.sin_cos();
        let [a, b, k, d, _, _] = st.cur.matrix;
        st.cur.matrix[0] = a * c + k * s;
        st.cur.matrix[1] = b * c + d * s;
        st.cur.matrix[2] = k * c - a * s;
        st.cur.matrix[3] = d * c - b * s;
    }
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.rotate(angle as f32));
    }
}

pub(super) fn ctx_translate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "translate", 2) {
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
    {
        let mut st = rc.borrow_mut();
        let m = &mut st.cur.matrix;
        m[4] += m[0] * x + m[2] * y;
        m[5] += m[1] * x + m[3] * y;
    }
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.translate(x as f32, y as f32));
    }
}

pub(super) fn ctx_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "transform", 6) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(n) = read_f64s::<6>(scope, &args) else {
        return;
    };
    if !n.iter().all(|v| v.is_finite()) {
        return;
    }
    let next = {
        let mut st = rc.borrow_mut();
        let [m0, m1, m2, m3, m4, m5] = st.cur.matrix;
        let next = [
            m0 * n[0] + m2 * n[1],
            m1 * n[0] + m3 * n[1],
            m0 * n[2] + m2 * n[3],
            m1 * n[2] + m3 * n[3],
            m0 * n[4] + m2 * n[5] + m4,
            m1 * n[4] + m3 * n[5] + m5,
        ];
        st.cur.matrix = next;
        next
    };
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.set_transform(
                next[0] as f32,
                next[1] as f32,
                next[2] as f32,
                next[3] as f32,
                next[4] as f32,
                next[5] as f32,
            );
        });
    }
}

pub(super) fn ctx_set_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let m = if args.length() == 0 {
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
    } else if args.length() == 1 {
        let Ok(parsed) = parse_dom_matrix_2d_init(
            scope,
            args.get(0),
            "CanvasRenderingContext2D",
            "setTransform",
        ) else {
            return;
        };
        parsed
    } else if args.length() >= 6 {
        let Some(vals) = read_f64s::<6>(scope, &args) else {
            return;
        };
        vals
    } else {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'setTransform' on 'CanvasRenderingContext2D': Valid arities are: [0, 1, 6], but {} arguments provided.",
                args.length()
            ),
        );
        return;
    };
    if !m.iter().all(|v| v.is_finite()) {
        return;
    }
    rc.borrow_mut().cur.matrix = m;
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.set_transform(
                m[0] as f32,
                m[1] as f32,
                m[2] as f32,
                m[3] as f32,
                m[4] as f32,
                m[5] as f32,
            );
        });
    }
}

pub(super) fn ctx_reset_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    rc.borrow_mut().cur.matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, Canvas2D::reset_transform);
    }
}

pub(super) fn ctx_get_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    let m = rc.borrow().cur.matrix;
    let mat = Matrix4::from_2d(m[0], m[1], m[2], m[3], m[4], m[5]);
    if let Some(dom_mat) = new_dom_matrix(scope, mat) {
        rv.set(dom_mat.into());
    }
}

pub(super) fn ctx_set_line_dash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "setLineDash", 1) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    let seq_val = args.get(0);
    let Ok(obj) = v8::Local::<v8::Object>::try_from(seq_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': The provided value cannot be converted to a sequence.",
        );
        return;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let Some(iter_prop) = obj.get(scope, sym_iter.into()) else {
        return;
    };
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_prop) else {
        throw_type_error(
            scope,
            "Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': The provided value cannot be converted to a sequence.",
        );
        return;
    };
    let Some(iter_val) = iter_fn.call(scope, obj.into(), &[]) else {
        return;
    };
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': Invalid iterable.",
        );
        return;
    };
    let Some(next_val) = get_prop(scope, iter_obj, "next") else {
        return;
    };
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': Iterator next is not callable.",
        );
        return;
    };
    let mut out = Vec::new();
    const MAX_DASH_SEGMENTS: usize = 65_536;
    loop {
        let Some(step) = next_fn.call(scope, iter_obj.into(), &[]) else {
            return;
        };
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step) else {
            throw_type_error(
                scope,
                "Failed to execute 'setLineDash' on 'CanvasRenderingContext2D': Iterator result is not an object.",
            );
            return;
        };
        let Some(done) = get_prop(scope, step_obj, "done") else {
            return;
        };
        if done.boolean_value(scope) {
            break;
        }
        let Some(elem) = get_prop(scope, step_obj, "value") else {
            return;
        };
        let Some(n) = elem.number_value(scope) else {
            return;
        };
        if !n.is_finite() || n < 0.0 {
            return;
        }
        out.push(if n == 0.0 { 0.0 } else { n });
        if out.len() >= MAX_DASH_SEGMENTS {
            break;
        }
    }
    if out.len() % 2 == 1 {
        let dup = out.clone();
        out.extend(dup);
    }
    rc.borrow_mut().cur.dash = out;
}

pub(super) fn ctx_get_line_dash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    let dash = rc.borrow().cur.dash.clone();
    let arr = v8::Array::new(scope, dash.len() as i32);
    for (i, v) in dash.iter().enumerate() {
        let num = v8::Number::new(scope, *v);
        arr.set_index(scope, i as u32, num.into());
    }
    rv.set(arr.into());
}

// ============================================================================
// Rectangles
// ============================================================================

pub(super) fn ctx_clear_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "clearRect", 4) {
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
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.clear_rect(x as f32, y as f32, w as f32, h as f32)
        });
    }
}

pub(super) fn ctx_fill_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "fillRect", 4) {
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
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.fill_rect(x as f32, y as f32, w as f32, h as f32)
        });
    }
}

pub(super) fn ctx_stroke_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_ctx_args(scope, &args, "strokeRect", 4) {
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
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| {
            c.stroke_rect(x as f32, y as f32, w as f32, h as f32)
        });
    }
}
