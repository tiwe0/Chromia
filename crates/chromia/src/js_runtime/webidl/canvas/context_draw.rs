//! Gradient, pattern, ImageData, and `drawImage` methods shared by
//! `CanvasRenderingContext2D` and `OffscreenCanvasRenderingContext2D`.

use deno_core::v8;

use super::context_state::{clone_ctx_rc, resolve_canvas_id};
use super::image_data::{
    extract_image_data_pixels, image_data_meta, new_image_data, parse_color_space_settings,
};
use super::metrics_style::{GradientKind, new_gradient, new_pattern};
use super::{
    MAX_CANVAS_BYTES, MAX_CANVAS_DIM, canvas_dimensions, ensure_canvas_id, with_canvas2d,
    with_canvas2d_mut,
};
use crate::canvas::canvas2d::{Pattern, PatternRepetition};
use crate::dom::NodeId;
use crate::dom::node::NodeData;
use crate::js_runtime::webidl::builder::{
    throw_dom_exception, throw_range_error, throw_type_error, to_rust_string, try_get_opt_u32,
};
use crate::js_runtime::webidl::clone_encoding::clone_image_bitmap_pixels;
use crate::js_runtime::webidl::dom;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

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
                "Failed to execute '{method}' on 'CanvasRenderingContext2D': {min} {noun} required, but only {} present.",
                args.length()
            ),
        );
        false
    } else {
        true
    }
}

fn read_finite_f64s<const N: usize>(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    method: &str,
) -> Option<[f64; N]> {
    let mut out = [0.0_f64; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        let v = args.get(idx as i32).number_value(scope)?;
        if !v.is_finite() {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute '{method}' on 'CanvasRenderingContext2D': The provided double value is non-finite."
                ),
            );
            return None;
        }
        *slot = v;
    }
    Some(out)
}

/// Extract `(width, height, rgba_pixels)` from a `CanvasImageSource`
/// (`HTMLCanvasElement`, `OffscreenCanvas`, `ImageBitmap`, or `HTMLImageElement`).
fn extract_image_source(
    scope: &mut v8::PinScope,
    source: v8::Local<v8::Value>,
    method: &str,
) -> Result<(u32, u32, Vec<u8>), ()> {
    if WebIdlStore::is_instance(scope, source, InterfaceId::ImageBitmap) {
        match clone_image_bitmap_pixels(scope, source) {
            Ok(Some((w, h, pixels))) => return Ok((w, h, pixels)),
            Ok(None) => {}
            Err(()) => {
                throw_dom_exception(
                    scope,
                    &format!(
                        "Failed to execute '{method}' on 'CanvasRenderingContext2D': The input ImageBitmap has been detached."
                    ),
                    "InvalidStateError",
                );
                return Err(());
            }
        }
    }

    let Ok(obj) = v8::Local::<v8::Object>::try_from(source) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'CanvasRenderingContext2D': The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'."
            ),
        );
        return Err(());
    };

    if WebIdlStore::is_instance(scope, source, InterfaceId::OffscreenCanvas)
        || super::html_canvas::is_html_canvas_element(scope, obj)
    {
        let (w, h) = canvas_dimensions(scope, obj);
        if w == 0 || h == 0 {
            return Ok((0, 0, Vec::new()));
        }
        let pixels = ensure_canvas_id(scope, obj)
            .and_then(|cid| with_canvas2d(scope, cid, |c| c.get_image_data(0, 0, w, h)))
            .unwrap_or_default();
        return Ok((w, h, pixels));
    }

    // `HTMLImageElement` / `HTMLVideoElement` / `SVGImageElement` ONLY — reject
    // arbitrary Elements like `<div>` with `TypeError` per HTML §4.12.5.1.
    if WebIdlStore::is_instance(scope, source, InterfaceId::Element) {
        let is_svg = WebIdlStore::is_instance(scope, source, InterfaceId::SvgElement);
        let valid_tag = dom::try_node_id(scope, source)
            .and_then(|nid| {
                dom::arena_ops::with_dom(scope, |arena| {
                    let node = arena.get(NodeId::from_raw(nid))?;
                    match &node.data {
                        NodeData::Element(el) => {
                            let tag: &str = el.name.local.as_ref();
                            Some(if is_svg {
                                tag.eq_ignore_ascii_case("image")
                            } else {
                                tag.eq_ignore_ascii_case("img") || tag.eq_ignore_ascii_case("video")
                            })
                        }
                        _ => None,
                    }
                })
                .flatten()
            })
            .unwrap_or(false);
        if valid_tag {
            let nw = try_get_opt_u32(scope, obj, "naturalWidth")?.filter(|&v| v > 0);
            let w = match nw {
                Some(v) => v,
                None => try_get_opt_u32(scope, obj, "width")?.unwrap_or(0),
            };
            let nh = try_get_opt_u32(scope, obj, "naturalHeight")?.filter(|&v| v > 0);
            let h = match nh {
                Some(v) => v,
                None => try_get_opt_u32(scope, obj, "height")?.unwrap_or(0),
            };
            return Ok((w, h, Vec::new()));
        }
    }

    throw_type_error(
        scope,
        &format!(
            "Failed to execute '{method}' on 'CanvasRenderingContext2D': The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'."
        ),
    );
    Err(())
}

// ============================================================================
// Gradients & Patterns
// ============================================================================

pub(super) fn ctx_create_linear_gradient<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "createLinearGradient", 4) {
        return;
    }
    let Some([x0, y0, x1, y1]) = read_finite_f64s::<4>(scope, &args, "createLinearGradient") else {
        return;
    };
    if let Some(g) = new_gradient(
        scope,
        GradientKind::Linear {
            x0: x0 as f32,
            y0: y0 as f32,
            x1: x1 as f32,
            y1: y1 as f32,
        },
    ) {
        rv.set(g.into());
    }
}

pub(super) fn ctx_create_radial_gradient<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "createRadialGradient", 6) {
        return;
    }
    let Some([x0, y0, r0, x1, y1, r1]) =
        read_finite_f64s::<6>(scope, &args, "createRadialGradient")
    else {
        return;
    };
    if r0 < 0.0 || r1 < 0.0 {
        throw_dom_exception(
            scope,
            "Failed to execute 'createRadialGradient' on 'CanvasRenderingContext2D': The radius provided is negative.",
            "IndexSizeError",
        );
        return;
    }
    if let Some(g) = new_gradient(
        scope,
        GradientKind::Radial {
            x0: x0 as f32,
            y0: y0 as f32,
            r0: r0 as f32,
            x1: x1 as f32,
            y1: y1 as f32,
            r1: r1 as f32,
        },
    ) {
        rv.set(g.into());
    }
}

pub(super) fn ctx_create_conic_gradient<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "createConicGradient", 3) {
        return;
    }
    let Some([start_angle, x, y]) = read_finite_f64s::<3>(scope, &args, "createConicGradient")
    else {
        return;
    };
    if let Some(g) = new_gradient(
        scope,
        GradientKind::Conic {
            cx: x as f32,
            cy: y as f32,
            start_angle: start_angle as f32,
        },
    ) {
        rv.set(g.into());
    }
}

pub(super) fn ctx_create_pattern<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "createPattern", 2) {
        return;
    }
    let Ok((w, h, pixels)) = extract_image_source(scope, args.get(0), "createPattern") else {
        return;
    };
    let rep_str = if args.get(1).is_null() {
        "repeat".to_string()
    } else {
        let Some(s) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        s
    };
    let repetition = match rep_str.as_str() {
        "" | "repeat" => PatternRepetition::Repeat,
        "repeat-x" => PatternRepetition::RepeatX,
        "repeat-y" => PatternRepetition::RepeatY,
        "no-repeat" => PatternRepetition::NoRepeat,
        other => {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute 'createPattern' on 'CanvasRenderingContext2D': The provided type ('{other}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'."
                ),
                "SyntaxError",
            );
            return;
        }
    };
    if w == 0 || h == 0 {
        rv.set_null();
        return;
    }
    let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    let rgba = if pixels.len() == expected {
        pixels
    } else {
        vec![0u8; expected.min(MAX_CANVAS_BYTES)]
    };
    if let Some(pat) = new_pattern(
        scope,
        Pattern {
            rgba,
            width: w,
            height: h,
            repetition,
        },
    ) {
        rv.set(pat.into());
    }
}

// ============================================================================
// ImageData & drawImage
// ============================================================================

pub(super) fn ctx_create_image_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "createImageData", 1) {
        return;
    }
    if args.length() == 1 {
        if let Some((w, h, cs)) = image_data_meta(scope, args.get(0)) {
            if let Some(obj) = new_image_data(scope, w, h, &[], &cs) {
                rv.set(obj.into());
            }
            return;
        }
        throw_type_error(
            scope,
            "Failed to execute 'createImageData' on 'CanvasRenderingContext2D': parameter 1 is not of type 'ImageData'.",
        );
        return;
    }
    let Some(sw_raw) = args.get(0).int32_value(scope) else {
        return;
    };
    let Some(sh_raw) = args.get(1).int32_value(scope) else {
        return;
    };
    let sw = sw_raw.unsigned_abs();
    let sh = sh_raw.unsigned_abs();
    if sw == 0 || sh == 0 {
        throw_dom_exception(
            scope,
            "Failed to execute 'createImageData' on 'CanvasRenderingContext2D': The source width or height is 0.",
            "IndexSizeError",
        );
        return;
    }
    let settings_val = if args.length() >= 3 {
        args.get(2)
    } else {
        v8::undefined(scope).into()
    };
    let Ok(cs) = parse_color_space_settings(
        scope,
        settings_val,
        "Failed to execute 'createImageData' on 'CanvasRenderingContext2D'",
    ) else {
        return;
    };
    let Some(byte_len) = (sw as usize)
        .checked_mul(sh as usize)
        .and_then(|p| p.checked_mul(4))
    else {
        throw_range_error(
            scope,
            "Failed to execute 'createImageData' on 'CanvasRenderingContext2D': Dimensions out of bounds.",
        );
        return;
    };
    if sw > MAX_CANVAS_DIM || sh > MAX_CANVAS_DIM || byte_len > MAX_CANVAS_BYTES {
        throw_range_error(
            scope,
            "Failed to execute 'createImageData' on 'CanvasRenderingContext2D': Dimensions exceed limits.",
        );
        return;
    }
    if let Some(obj) = new_image_data(scope, sw, sh, &[], &cs) {
        rv.set(obj.into());
    }
}

pub(super) fn ctx_get_image_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "getImageData", 4) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(sx_raw) = args.get(0).int32_value(scope) else {
        return;
    };
    let Some(sy_raw) = args.get(1).int32_value(scope) else {
        return;
    };
    let Some(sw_raw) = args.get(2).int32_value(scope) else {
        return;
    };
    let Some(sh_raw) = args.get(3).int32_value(scope) else {
        return;
    };
    if sw_raw == 0 || sh_raw == 0 {
        throw_dom_exception(
            scope,
            "Failed to execute 'getImageData' on 'CanvasRenderingContext2D': The source width or height is 0.",
            "IndexSizeError",
        );
        return;
    }
    let settings_val = if args.length() >= 5 {
        args.get(4)
    } else {
        v8::undefined(scope).into()
    };
    let Ok(cs) = parse_color_space_settings(
        scope,
        settings_val,
        "Failed to execute 'getImageData' on 'CanvasRenderingContext2D'",
    ) else {
        return;
    };
    let origin_x = if sw_raw < 0 {
        sx_raw.saturating_add(sw_raw)
    } else {
        sx_raw
    };
    let origin_y = if sh_raw < 0 {
        sy_raw.saturating_add(sh_raw)
    } else {
        sy_raw
    };
    let w = sw_raw.unsigned_abs();
    let h = sh_raw.unsigned_abs();
    let Some(byte_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|p| p.checked_mul(4))
    else {
        throw_range_error(
            scope,
            "Failed to execute 'getImageData' on 'CanvasRenderingContext2D': Dimensions out of bounds.",
        );
        return;
    };
    if w > MAX_CANVAS_DIM || h > MAX_CANVAS_DIM || byte_len > MAX_CANVAS_BYTES {
        throw_range_error(
            scope,
            "Failed to execute 'getImageData' on 'CanvasRenderingContext2D': Dimensions exceed limits.",
        );
        return;
    }

    let pixels = if origin_x >= 0 && origin_y >= 0 {
        let ox = origin_x as u32;
        let oy = origin_y as u32;
        id.and_then(|cid| {
            with_canvas2d(scope, cid, |c| {
                let cw = c.width();
                let ch = c.height();
                if ox.saturating_add(w) <= cw && oy.saturating_add(h) <= ch {
                    c.get_image_data(ox, oy, w, h)
                } else {
                    read_padded_region(c, origin_x, origin_y, w, h)
                }
            })
        })
        .unwrap_or_else(|| vec![0u8; byte_len])
    } else {
        id.and_then(|cid| {
            with_canvas2d(scope, cid, |c| {
                read_padded_region(c, origin_x, origin_y, w, h)
            })
        })
        .unwrap_or_else(|| vec![0u8; byte_len])
    };

    if let Some(obj) = new_image_data(scope, w, h, &pixels, &cs) {
        rv.set(obj.into());
    }
}

fn read_padded_region(c: &crate::canvas::Canvas2D, ox: i32, oy: i32, w: u32, h: u32) -> Vec<u8> {
    let cw = c.width();
    let ch = c.height();
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let x0 = ox.max(0) as u32;
    let y0 = oy.max(0) as u32;
    let x1 = (i64::from(ox) + i64::from(w)).min(i64::from(cw)).max(0) as u32;
    let y1 = (i64::from(oy) + i64::from(h)).min(i64::from(ch)).max(0) as u32;
    if x0 >= x1 || y0 >= y1 {
        return out;
    }
    let sub_w = x1 - x0;
    let sub_h = y1 - y0;
    let sub = c.get_image_data(x0, y0, sub_w, sub_h);
    let dst_x = (i64::from(x0) - i64::from(ox)) as usize;
    let dst_y = (i64::from(y0) - i64::from(oy)) as usize;
    for row in 0..(sub_h as usize) {
        let s_off = row * (sub_w as usize) * 4;
        let d_off = ((dst_y + row) * (w as usize) + dst_x) * 4;
        let row_bytes = (sub_w as usize) * 4;
        if s_off + row_bytes <= sub.len() && d_off + row_bytes <= out.len() {
            out[d_off..d_off + row_bytes].copy_from_slice(&sub[s_off..s_off + row_bytes]);
        }
    }
    out
}

pub(super) fn ctx_put_image_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_args(scope, &args, "putImageData", 3) {
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let (img_w, img_h, pixels) = match extract_image_data_pixels(scope, args.get(0), "putImageData")
    {
        Ok(Some(parts)) => parts,
        Ok(None) => {
            throw_type_error(
                scope,
                "Failed to execute 'putImageData' on 'CanvasRenderingContext2D': parameter 1 is not of type 'ImageData'.",
            );
            return;
        }
        Err(()) => return,
    };
    let Some(dx_i32) = args.get(1).int32_value(scope) else {
        return;
    };
    let Some(dy_i32) = args.get(2).int32_value(scope) else {
        return;
    };
    let Some(cid) = id else {
        return;
    };
    let dx = i64::from(dx_i32);
    let dy = i64::from(dy_i32);
    let (mut rx0, mut ry0, rx1, ry1) = if args.length() >= 7 {
        let Some(dirty_x) = args.get(3).int32_value(scope) else {
            return;
        };
        let Some(dirty_y) = args.get(4).int32_value(scope) else {
            return;
        };
        let Some(dirty_w) = args.get(5).int32_value(scope) else {
            return;
        };
        let Some(dirty_h) = args.get(6).int32_value(scope) else {
            return;
        };
        let mut x0 = i64::from(dirty_x);
        let mut y0 = i64::from(dirty_y);
        let mut rw = i64::from(dirty_w);
        let mut rh = i64::from(dirty_h);
        if rw < 0 {
            x0 += rw;
            rw = -rw;
        }
        if rh < 0 {
            y0 += rh;
            rh = -rh;
        }
        let x1 = (x0 + rw).min(i64::from(img_w));
        let y1 = (y0 + rh).min(i64::from(img_h));
        (x0.max(0), y0.max(0), x1, y1)
    } else {
        (0_i64, 0_i64, i64::from(img_w), i64::from(img_h))
    };
    // Crop any pixels landing left/above (0, 0) instead of shifting them.
    let dst_x0 = dx + rx0;
    let dst_y0 = dy + ry0;
    let clip_left = (-dst_x0).max(0);
    let clip_top = (-dst_y0).max(0);
    rx0 += clip_left;
    ry0 += clip_top;
    if rx0 >= rx1 || ry0 >= ry1 {
        return;
    }
    let cw = (rx1 - rx0) as u32;
    let ch = (ry1 - ry0) as u32;
    let target_x = (dst_x0 + clip_left) as u32;
    let target_y = (dst_y0 + clip_top) as u32;
    if rx0 == 0 && ry0 == 0 && cw == img_w && ch == img_h {
        with_canvas2d_mut(scope, cid, |c| {
            c.put_image_data(&pixels, target_x, target_y, cw, ch);
        });
        return;
    }
    let mut cropped = vec![0u8; (cw as usize) * (ch as usize) * 4];
    for row in 0..(ch as usize) {
        let src_off = (((ry0 as usize) + row) * (img_w as usize) + (rx0 as usize)) * 4;
        let dst_off = row * (cw as usize) * 4;
        let len = (cw as usize) * 4;
        if src_off + len <= pixels.len() {
            cropped[dst_off..dst_off + len].copy_from_slice(&pixels[src_off..src_off + len]);
        }
    }
    with_canvas2d_mut(scope, cid, |c| {
        c.put_image_data(&cropped, target_x, target_y, cw, ch);
    });
}

pub(super) fn ctx_draw_image<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let argc = args.length();
    if argc < 3 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'drawImage' on 'CanvasRenderingContext2D': 3 arguments required, but only {argc} present."
            ),
        );
        return;
    }
    if !matches!(argc, 3 | 5 | 9) && argc < 9 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'drawImage' on 'CanvasRenderingContext2D': Valid arities are: [3, 5, 9], but {argc} arguments provided."
            ),
        );
        return;
    }
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Ok((src_w, src_h, pixels)) = extract_image_source(scope, args.get(0), "drawImage") else {
        return;
    };
    if src_w == 0 || src_h == 0 || pixels.is_empty() {
        return;
    }
    let (sx, sy, sw, sh, dx, dy, dw, dh) = if argc == 3 {
        let Some(dx) = args.get(1).number_value(scope) else {
            return;
        };
        let Some(dy) = args.get(2).number_value(scope) else {
            return;
        };
        (
            0.0,
            0.0,
            f64::from(src_w),
            f64::from(src_h),
            dx,
            dy,
            f64::from(src_w),
            f64::from(src_h),
        )
    } else if argc == 5 {
        let Some(dx) = args.get(1).number_value(scope) else {
            return;
        };
        let Some(dy) = args.get(2).number_value(scope) else {
            return;
        };
        let Some(dw) = args.get(3).number_value(scope) else {
            return;
        };
        let Some(dh) = args.get(4).number_value(scope) else {
            return;
        };
        (0.0, 0.0, f64::from(src_w), f64::from(src_h), dx, dy, dw, dh)
    } else {
        let Some(sx) = args.get(1).number_value(scope) else {
            return;
        };
        let Some(sy) = args.get(2).number_value(scope) else {
            return;
        };
        let Some(sw) = args.get(3).number_value(scope) else {
            return;
        };
        let Some(sh) = args.get(4).number_value(scope) else {
            return;
        };
        let Some(dx) = args.get(5).number_value(scope) else {
            return;
        };
        let Some(dy) = args.get(6).number_value(scope) else {
            return;
        };
        let Some(dw) = args.get(7).number_value(scope) else {
            return;
        };
        let Some(dh) = args.get(8).number_value(scope) else {
            return;
        };
        (sx, sy, sw, sh, dx, dy, dw, dh)
    };
    if ![sx, sy, sw, sh, dx, dy, dw, dh]
        .iter()
        .all(|v| v.is_finite())
        || sw == 0.0
        || sh == 0.0
        || dw == 0.0
        || dh == 0.0
    {
        return;
    }
    let Some(cid) = id else {
        return;
    };
    if sx == 0.0
        && sy == 0.0
        && sw == f64::from(src_w)
        && sh == f64::from(src_h)
        && dw == f64::from(src_w)
        && dh == f64::from(src_h)
        && dx >= 0.0
        && dy >= 0.0
    {
        with_canvas2d_mut(scope, cid, |c| {
            c.draw_image_pixels(&pixels, src_w, src_h, dx as f32, dy as f32);
        });
        return;
    }
    let out_w = (dw.abs().round() as u32).clamp(1, MAX_CANVAS_DIM);
    let out_h = (dh.abs().round() as u32).clamp(1, MAX_CANVAS_DIM);
    let dst_x = (if dw < 0.0 { dx + dw } else { dx }).floor() as i64;
    let dst_y = (if dh < 0.0 { dy + dh } else { dy }).floor() as i64;
    let skip_x = (-dst_x).max(0);
    let skip_y = (-dst_y).max(0);
    if skip_x >= i64::from(out_w) || skip_y >= i64::from(out_h) {
        return;
    }
    let vis_w = out_w - (skip_x as u32);
    let vis_h = out_h - (skip_y as u32);
    let out_bytes = (vis_w as usize)
        .saturating_mul(vis_h as usize)
        .saturating_mul(4);
    if out_bytes > MAX_CANVAS_BYTES {
        return;
    }
    let mut scaled = vec![0u8; out_bytes];
    for vy in 0..vis_h {
        let y = vy + (skip_y as u32);
        let src_y = (sy + (f64::from(y) + 0.5) * sh / f64::from(out_h)).floor() as i64;
        if src_y < 0 || src_y >= i64::from(src_h) {
            continue;
        }
        for vx in 0..vis_w {
            let x = vx + (skip_x as u32);
            let src_x = (sx + (f64::from(x) + 0.5) * sw / f64::from(out_w)).floor() as i64;
            if src_x < 0 || src_x >= i64::from(src_w) {
                continue;
            }
            let s_off = ((src_y as usize) * (src_w as usize) + (src_x as usize)) * 4;
            let d_off = ((vy as usize) * (vis_w as usize) + (vx as usize)) * 4;
            if s_off + 4 <= pixels.len() && d_off + 4 <= scaled.len() {
                scaled[d_off..d_off + 4].copy_from_slice(&pixels[s_off..s_off + 4]);
            }
        }
    }
    let tx = dst_x.max(0) as f32;
    let ty = dst_y.max(0) as f32;
    with_canvas2d_mut(scope, cid, |c| {
        c.draw_image_pixels(&scaled, vis_w, vis_h, tx, ty);
    });
}
