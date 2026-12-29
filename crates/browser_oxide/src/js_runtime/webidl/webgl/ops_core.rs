//! Core WebGL accessor, pixel rendering (`clear`, `readPixels`), and
//! viewport/scissor callbacks shared by `WebGLRenderingContext` and
//! `WebGL2RenderingContext`.
//!
//! Pixel-producing operations bridge directly to `CanvasState` in `OpState`
//! via `JsRuntime::op_state_from` so `canvas.toDataURL()` and
//! `gl.readPixels()` share one pixel buffer and preserve deterministic
//! `canvas_seed` fingerprint noise.

use deno_core::{v8, JsRuntime};

use super::state::{clone_ctx_state, MAX_WEBGL_BUFFER_BYTES, PRIV_WEBGL_CANVAS};
use super::{sync_canvas_backing, sync_canvas_dims};
use crate::js_runtime::extensions::canvas_ext::CanvasState;
use crate::js_runtime::webidl::builder::{get_private, get_prop, to_rust_string, v8_str};

// ---------------------------------------------------------------------------
// Accessors (6 on both WebGLRenderingContext and WebGL2RenderingContext)
// ---------------------------------------------------------------------------

pub(super) fn gl_get_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) =
        get_private(scope, args.this(), PRIV_WEBGL_CANVAS).filter(|v| !v.is_undefined())
    {
        rv.set(v);
    } else {
        rv.set_null();
    }
}

pub(super) fn gl_get_drawing_buffer_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(rc) = clone_ctx_state(scope, this) {
        let (w, _) = sync_canvas_dims(scope, this, &rc);
        rv.set_int32(w as i32);
    }
}

pub(super) fn gl_get_drawing_buffer_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(rc) = clone_ctx_state(scope, this) {
        let (_, h) = sync_canvas_dims(scope, this, &rc);
        rv.set_int32(h as i32);
    }
}

pub(super) fn gl_get_drawing_buffer_color_space<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let cs = rc.borrow().drawing_buffer_color_space.clone();
        if let Some(s) = v8_str(scope, &cs) {
            rv.set(s.into());
        }
    }
}

pub(super) fn gl_set_drawing_buffer_color_space<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if val != "srgb" && val != "display-p3" {
        return;
    }
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().drawing_buffer_color_space = val;
    }
}

pub(super) fn gl_get_unpack_color_space<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let cs = rc.borrow().unpack_color_space.clone();
        if let Some(s) = v8_str(scope, &cs) {
            rv.set(s.into());
        }
    }
}

pub(super) fn gl_set_unpack_color_space<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if val != "srgb" && val != "display-p3" {
        return;
    }
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().unpack_color_space = val;
    }
}

pub(super) fn gl_get_drawing_buffer_format<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rv.set_uint32(rc.borrow().drawing_buffer_format);
    }
}

// ---------------------------------------------------------------------------
// Pixel & viewport operations (backed by CanvasState in OpState)
// ---------------------------------------------------------------------------

#[inline]
pub(super) fn clamp_unit(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(0.0, 1.0)
    }
}

pub(super) fn gl_clear_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(r) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(g) = args.get(1).number_value(scope) else {
        return;
    };
    let Some(b) = args.get(2).number_value(scope) else {
        return;
    };
    let Some(a) = args.get(3).number_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().clear_color = [
            clamp_unit(r as f32),
            clamp_unit(g as f32),
            clamp_unit(b as f32),
            clamp_unit(a as f32),
        ];
    }
}

pub(super) fn gl_clear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(mask) = args.get(0).uint32_value(scope) else {
        return;
    };
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    // COLOR_BUFFER_BIT = 0x4000
    if (mask & 0x4000) == 0 {
        return;
    }
    let (canvas_id, w, h) = sync_canvas_backing(scope, this, &rc);
    if canvas_id <= 0 || w == 0 || h == 0 {
        return;
    }
    let cc = rc.borrow().clear_color;
    let r = (cc[0] * 255.0).round() as u8;
    let g = (cc[1] * 255.0).round() as u8;
    let b = (cc[2] * 255.0).round() as u8;
    let color = format!("rgba({r},{g},{b},{})", cc[3]);
    let op_state_rc = JsRuntime::op_state_from(scope);
    if let Ok(mut op_state) = op_state_rc.try_borrow_mut() {
        if let Some(canvas_state) = op_state.try_borrow_mut::<CanvasState>() {
            if let Some(c) = canvas_state.get_canvas_mut(canvas_id) {
                c.set_fill_color_str(&color);
                c.fill_rect(0.0, 0.0, w as f32, h as f32);
            }
        }
    };
}

/// Write `src` bytes into a destination `ArrayBufferView` or plain JS `Array`
/// safely without `get_backing_store` or `unsafe`.
fn copy_bytes_into_pixels(
    scope: &mut v8::PinScope,
    pixels_val: v8::Local<v8::Value>,
    src: Vec<u8>,
) {
    if src.is_empty() {
        return;
    }
    if let Ok(abv) = v8::Local::<v8::ArrayBufferView>::try_from(pixels_val) {
        let byte_len = abv.byte_length();
        let write_len = src.len().min(byte_len);
        if write_len == 0 {
            return;
        }
        let Some(dst_ab) = abv.buffer(scope) else {
            return;
        };
        let dst_off = abv.byte_offset();
        let Some(dst_u8) = v8::Uint8Array::new(scope, dst_ab, dst_off, write_len) else {
            return;
        };
        let mut trimmed = src;
        trimmed.truncate(write_len);
        let store = v8::ArrayBuffer::new_backing_store_from_vec(trimmed).make_shared();
        let src_ab = v8::ArrayBuffer::with_backing_store(scope, &store);
        let Some(src_u8) = v8::Uint8Array::new(scope, src_ab, 0, write_len) else {
            return;
        };
        if let Some(set_fn) = get_prop(scope, dst_u8.into(), "set")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            v8::tc_scope!(let tc, scope);
            let _ = set_fn.call(tc, dst_u8.into(), &[src_u8.into()]);
        }
        return;
    }
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(pixels_val) {
        let n = src.len().min(arr.length() as usize);
        for (i, &b) in src[..n].iter().enumerate() {
            let v = v8::Integer::new_from_unsigned(scope, u32::from(b));
            arr.set_index(scope, i as u32, v.into());
        }
    }
}

pub(super) fn gl_read_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    let Some(x) = args.get(0).int32_value(scope) else {
        return;
    };
    let Some(y) = args.get(1).int32_value(scope) else {
        return;
    };
    let Some(w) = args.get(2).int32_value(scope) else {
        return;
    };
    let Some(h) = args.get(3).int32_value(scope) else {
        return;
    };
    if args.length() >= 5 && args.get(4).uint32_value(scope).is_none() {
        return;
    }
    if args.length() >= 6 && args.get(5).uint32_value(scope).is_none() {
        return;
    }
    if w < 0 || h < 0 {
        rc.borrow_mut().record_error(0x0501); // INVALID_VALUE
        return;
    }
    if w == 0 || h == 0 || args.length() < 7 {
        return;
    }
    let byte_count = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .unwrap_or(usize::MAX);
    if byte_count > MAX_WEBGL_BUFFER_BYTES {
        rc.borrow_mut().record_error(0x0505); // OUT_OF_MEMORY
        return;
    }
    let pixels_val = args.get(6);
    if pixels_val.is_null() || pixels_val.is_undefined() {
        return;
    }

    let (canvas_id, _, ctx_h_u32) = sync_canvas_backing(scope, this, &rc);
    if canvas_id <= 0 || ctx_h_u32 == 0 {
        return;
    }
    // Canvas2D stores rows top-down; WebGL readPixels is bottom-up.
    let ctx_h = ctx_h_u32 as i32;
    let flipped_y = ctx_h.saturating_sub(y).saturating_sub(h).max(0) as u32;
    let src_x = x.max(0) as u32;
    let data_opt: Option<Vec<u8>> = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let guard = op_state_rc.try_borrow().ok();
        guard.and_then(|op_state| {
            op_state
                .try_borrow::<CanvasState>()
                .and_then(|cs| cs.get_canvas(canvas_id))
                .map(|c| c.get_image_data(src_x, flipped_y, w as u32, h as u32))
        })
    };
    if let Some(mut data) = data_opt {
        let row_bytes = (w as usize) * 4;
        let rows = if row_bytes > 0 {
            data.len() / row_bytes
        } else {
            0
        };
        for top in 0..(rows / 2) {
            let bot = rows - 1 - top;
            let (lo, hi) = data.split_at_mut(bot * row_bytes);
            lo[top * row_bytes..(top + 1) * row_bytes].swap_with_slice(&mut hi[..row_bytes]);
        }
        copy_bytes_into_pixels(scope, pixels_val, data);
    }
}

pub(super) fn gl_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(x) = args.get(0).int32_value(scope) else {
        return;
    };
    let Some(y) = args.get(1).int32_value(scope) else {
        return;
    };
    let Some(w) = args.get(2).int32_value(scope) else {
        return;
    };
    let Some(h) = args.get(3).int32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        if w < 0 || h < 0 {
            st.record_error(0x0501);
            return;
        }
        st.viewport = [x, y, w, h];
    }
}

pub(super) fn gl_scissor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(x) = args.get(0).int32_value(scope) else {
        return;
    };
    let Some(y) = args.get(1).int32_value(scope) else {
        return;
    };
    let Some(w) = args.get(2).int32_value(scope) else {
        return;
    };
    let Some(h) = args.get(3).int32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        if w < 0 || h < 0 {
            st.record_error(0x0501);
            return;
        }
        st.scissor_box = [x, y, w, h];
    }
}
