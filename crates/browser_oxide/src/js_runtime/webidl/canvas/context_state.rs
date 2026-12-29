//! Shared backing state, core style accessors, and interface registration for
//! native `CanvasRenderingContext2D` (`174`, Window-only) and
//! `OffscreenCanvasRenderingContext2D` (`180`, Window + Worker).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::context_draw;
use super::context_hit_text;
use super::context_path_text;
use super::context_props;
use super::context_state_ops;
use super::css_color::parse_css_color;
use super::metrics_style::{clone_gradient_from_value, clone_pattern_from_value};
use super::{canvas_generation, ensure_canvas_id, with_canvas2d_mut, PRIV_CTX_CANVAS};
use crate::canvas::canvas2d::Color;
use crate::canvas::Path2D;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, to_rust_string, try_get_opt_bool, try_get_opt_string,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) const PRIV_FILL_OBJ: &str = "__bo_ctx_fill_obj__";
pub(super) const PRIV_STROKE_OBJ: &str = "__bo_ctx_stroke_obj__";
pub(super) const PRIV_STYLE_STACK: &str = "__bo_ctx_style_stack__";

/// Snapshot pushed onto the drawing-state stack by `ctx.save()`.
#[derive(Clone)]
pub(super) struct SavedDrawingState {
    pub(super) matrix: [f64; 6],
    pub(super) dash: Vec<f64>,
    pub(super) dash_offset: f64,
    pub(super) fill_style: String,
    pub(super) stroke_style: String,
    pub(super) fill_is_obj: bool,
    pub(super) stroke_is_obj: bool,
    pub(super) line_width: f64,
    pub(super) line_cap: String,
    pub(super) line_join: String,
    pub(super) miter_limit: f64,
    pub(super) global_alpha: f64,
    pub(super) global_composite_operation: String,
    pub(super) font: String,
    pub(super) text_align: String,
    pub(super) text_baseline: String,
    pub(super) direction: String,
    pub(super) letter_spacing: String,
    pub(super) word_spacing: String,
    pub(super) font_kerning: String,
    pub(super) font_stretch: String,
    pub(super) font_variant_caps: String,
    pub(super) text_rendering: String,
    pub(super) shadow_blur: f64,
    pub(super) shadow_color: String,
    pub(super) shadow_offset_x: f64,
    pub(super) shadow_offset_y: f64,
    pub(super) filter: String,
    pub(super) image_smoothing_enabled: bool,
    pub(super) image_smoothing_quality: String,
}

impl Default for SavedDrawingState {
    fn default() -> Self {
        Self {
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            dash: Vec::new(),
            dash_offset: 0.0,
            fill_style: "#000000".to_string(),
            stroke_style: "#000000".to_string(),
            fill_is_obj: false,
            stroke_is_obj: false,
            line_width: 1.0,
            line_cap: "butt".to_string(),
            line_join: "miter".to_string(),
            miter_limit: 10.0,
            global_alpha: 1.0,
            global_composite_operation: "source-over".to_string(),
            font: "10px sans-serif".to_string(),
            text_align: "start".to_string(),
            text_baseline: "alphabetic".to_string(),
            direction: "inherit".to_string(),
            letter_spacing: "0px".to_string(),
            word_spacing: "0px".to_string(),
            font_kerning: "auto".to_string(),
            font_stretch: "normal".to_string(),
            font_variant_caps: "normal".to_string(),
            text_rendering: "auto".to_string(),
            shadow_blur: 0.0,
            shadow_color: "rgba(0, 0, 0, 0)".to_string(),
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            filter: "none".to_string(),
            image_smoothing_enabled: true,
            image_smoothing_quality: "low".to_string(),
        }
    }
}

/// Pure-Rust backing state shared by `CanvasRenderingContext2D` and
/// `OffscreenCanvasRenderingContext2D`.
pub(super) struct Context2DState {
    pub(super) cur: SavedDrawingState,
    pub(super) stack: Vec<SavedDrawingState>,
    pub(super) current_path: Path2D,
    pub(super) canvas_gen: u32,
    pub(super) alpha: bool,
    pub(super) color_space: String,
    pub(super) desynchronized: bool,
    pub(super) will_read_frequently: bool,
}

impl Context2DState {
    pub(super) fn new(canvas_gen: u32) -> Self {
        Self {
            cur: SavedDrawingState::default(),
            stack: Vec::new(),
            current_path: Path2D::new(),
            canvas_gen,
            alpha: true,
            color_space: "srgb".to_string(),
            desynchronized: false,
            will_read_frequently: false,
        }
    }

    pub(super) fn reset_fields(&mut self) {
        self.cur = SavedDrawingState::default();
        self.stack.clear();
        self.current_path.clear();
    }
}

/// Serialize a parsed CSS color using Chrome's canonical Canvas 2D string form.
pub(super) fn serialize_color(c: Color) -> String {
    if c.a == 255 {
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    } else if c.a == 0 && c.r == 0 && c.g == 0 && c.b == 0 {
        "rgba(0, 0, 0, 0)".to_string()
    } else {
        let a = f64::from(c.a) / 255.0;
        let rounded = (a * 1000.0).round() / 1000.0;
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, rounded)
    }
}

/// Clone the `Rc<RefCell<Context2DState>>` for either
/// `CanvasRenderingContext2D` or `OffscreenCanvasRenderingContext2D`.
pub(super) fn clone_ctx_rc(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Rc<RefCell<Context2DState>>> {
    WebIdlStore::clone_rc::<Context2DState>(scope, val, InterfaceId::CanvasRenderingContext2D)
        .or_else(|| {
            WebIdlStore::clone_rc::<Context2DState>(
                scope,
                val,
                InterfaceId::OffscreenCanvasRenderingContext2D,
            )
        })
}

/// Create a native `CanvasRenderingContext2D` or
/// `OffscreenCanvasRenderingContext2D` bound to `canvas_obj`.
/// Returns `Err(())` if reading an options dictionary property threw a JS
/// exception so the caller bails immediately without clobbering the exception.
pub(super) fn new_context_2d<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
    canvas_obj: v8::Local<'s, v8::Object>,
    opts: Option<v8::Local<'s, v8::Value>>,
) -> Result<Option<v8::Local<'s, v8::Object>>, ()> {
    let gen = canvas_generation(scope, canvas_obj);
    let mut state = Context2DState::new(gen);
    if let Some(opt_val) = opts {
        if let Ok(opt_obj) = v8::Local::<v8::Object>::try_from(opt_val) {
            if let Some(a) = try_get_opt_bool(scope, opt_obj, "alpha")? {
                state.alpha = a;
            }
            if let Some(d) = try_get_opt_bool(scope, opt_obj, "desynchronized")? {
                state.desynchronized = d;
            }
            if let Some(w) = try_get_opt_bool(scope, opt_obj, "willReadFrequently")? {
                state.will_read_frequently = w;
            }
            if let Some(cs) = try_get_opt_string(scope, opt_obj, "colorSpace")? {
                if cs == "display-p3" || cs == "srgb" {
                    state.color_space = cs;
                }
            }
        }
    }
    let Some(ctx_obj) = WebIdlStore::new_instance(scope, id, Rc::new(RefCell::new(state))) else {
        return Ok(None);
    };
    set_private(scope, ctx_obj, PRIV_CTX_CANVAS, canvas_obj.into());
    let _ = ensure_canvas_id(scope, canvas_obj);
    Ok(Some(ctx_obj))
}

/// Read the owning canvas object (`HTMLCanvasElement` or `OffscreenCanvas`) from
/// a 2D context's private slot.
pub(super) fn ctx_owner_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let val = get_private(scope, ctx_obj, PRIV_CTX_CANVAS)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

/// Ensure the context's backing `CanvasState` handle is live and synchronized
/// with any canvas resize (`width`/`height` assignment resets context state).
pub(super) fn resolve_canvas_id(
    scope: &mut v8::PinScope,
    ctx_obj: v8::Local<v8::Object>,
    rc: &Rc<RefCell<Context2DState>>,
) -> Option<i32> {
    let canvas_obj = ctx_owner_canvas(scope, ctx_obj)?;
    let id = ensure_canvas_id(scope, canvas_obj);
    let current_gen = canvas_generation(scope, canvas_obj);
    let mut st = rc.borrow_mut();
    if st.canvas_gen != current_gen {
        st.canvas_gen = current_gen;
        st.reset_fields();
        drop(st);
        delete_private(scope, ctx_obj, PRIV_FILL_OBJ);
        delete_private(scope, ctx_obj, PRIV_STROKE_OBJ);
        delete_private(scope, ctx_obj, PRIV_STYLE_STACK);
    }
    id
}

/// Register either `CanvasRenderingContext2D` (`174`) or
/// `OffscreenCanvasRenderingContext2D` (`180`) with full Chrome 148 properties
/// and methods.
pub(super) fn install_2d_context_interface(scope: &mut v8::PinScope, id: InterfaceId) {
    let mut builder = InterfaceBuilder::illegal_constructor(scope, id)
        .getter("canvas", ctx_get_canvas)
        .getter_setter("globalAlpha", ctx_get_global_alpha, ctx_set_global_alpha)
        .getter_setter(
            "globalCompositeOperation",
            ctx_get_global_composite_operation,
            ctx_set_global_composite_operation,
        )
        .getter_setter("fillStyle", ctx_get_fill_style, ctx_set_fill_style)
        .getter_setter("strokeStyle", ctx_get_stroke_style, ctx_set_stroke_style)
        .getter_setter("lineWidth", ctx_get_line_width, ctx_set_line_width)
        .getter_setter(
            "lineCap",
            context_props::ctx_get_line_cap,
            context_props::ctx_set_line_cap,
        )
        .getter_setter(
            "lineJoin",
            context_props::ctx_get_line_join,
            context_props::ctx_set_line_join,
        )
        .getter_setter(
            "miterLimit",
            context_props::ctx_get_miter_limit,
            context_props::ctx_set_miter_limit,
        )
        .getter_setter(
            "lineDashOffset",
            context_props::ctx_get_line_dash_offset,
            context_props::ctx_set_line_dash_offset,
        )
        .getter_setter(
            "font",
            context_props::ctx_get_font,
            context_props::ctx_set_font,
        )
        .getter_setter(
            "textAlign",
            context_props::ctx_get_text_align,
            context_props::ctx_set_text_align,
        )
        .getter_setter(
            "textBaseline",
            context_props::ctx_get_text_baseline,
            context_props::ctx_set_text_baseline,
        )
        .getter_setter(
            "direction",
            context_props::ctx_get_direction,
            context_props::ctx_set_direction,
        )
        .getter_setter(
            "letterSpacing",
            context_props::ctx_get_letter_spacing,
            context_props::ctx_set_letter_spacing,
        )
        .getter_setter(
            "wordSpacing",
            context_props::ctx_get_word_spacing,
            context_props::ctx_set_word_spacing,
        )
        .getter_setter(
            "fontKerning",
            context_props::ctx_get_font_kerning,
            context_props::ctx_set_font_kerning,
        )
        .getter_setter(
            "fontStretch",
            context_props::ctx_get_font_stretch,
            context_props::ctx_set_font_stretch,
        )
        .getter_setter(
            "fontVariantCaps",
            context_props::ctx_get_font_variant_caps,
            context_props::ctx_set_font_variant_caps,
        )
        .getter_setter(
            "textRendering",
            context_props::ctx_get_text_rendering,
            context_props::ctx_set_text_rendering,
        )
        .getter_setter(
            "shadowBlur",
            context_props::ctx_get_shadow_blur,
            context_props::ctx_set_shadow_blur,
        )
        .getter_setter(
            "shadowColor",
            context_props::ctx_get_shadow_color,
            context_props::ctx_set_shadow_color,
        )
        .getter_setter(
            "shadowOffsetX",
            context_props::ctx_get_shadow_offset_x,
            context_props::ctx_set_shadow_offset_x,
        )
        .getter_setter(
            "shadowOffsetY",
            context_props::ctx_get_shadow_offset_y,
            context_props::ctx_set_shadow_offset_y,
        )
        .getter_setter(
            "filter",
            context_props::ctx_get_filter,
            context_props::ctx_set_filter,
        )
        .getter_setter(
            "imageSmoothingEnabled",
            context_props::ctx_get_image_smoothing_enabled,
            context_props::ctx_set_image_smoothing_enabled,
        )
        .getter_setter(
            "imageSmoothingQuality",
            context_props::ctx_get_image_smoothing_quality,
            context_props::ctx_set_image_smoothing_quality,
        )
        .method("save", context_state_ops::ctx_save, 0)
        .method("restore", context_state_ops::ctx_restore, 0)
        .method("reset", context_state_ops::ctx_reset, 0)
        .method("isContextLost", context_state_ops::ctx_is_context_lost, 0)
        .method(
            "getContextAttributes",
            context_state_ops::ctx_get_context_attributes,
            0,
        )
        .method("scale", context_state_ops::ctx_scale, 2)
        .method("rotate", context_state_ops::ctx_rotate, 1)
        .method("translate", context_state_ops::ctx_translate, 2)
        .method("transform", context_state_ops::ctx_transform, 6)
        .method("setTransform", context_state_ops::ctx_set_transform, 0)
        .method("getTransform", context_state_ops::ctx_get_transform, 0)
        .method("resetTransform", context_state_ops::ctx_reset_transform, 0)
        .method("setLineDash", context_state_ops::ctx_set_line_dash, 1)
        .method("getLineDash", context_state_ops::ctx_get_line_dash, 0)
        .method("clearRect", context_state_ops::ctx_clear_rect, 4)
        .method("fillRect", context_state_ops::ctx_fill_rect, 4)
        .method("strokeRect", context_state_ops::ctx_stroke_rect, 4)
        .method("beginPath", context_path_text::ctx_begin_path, 0)
        .method("closePath", context_path_text::ctx_close_path, 0)
        .method("moveTo", context_path_text::ctx_move_to, 2)
        .method("lineTo", context_path_text::ctx_line_to, 2)
        .method(
            "quadraticCurveTo",
            context_path_text::ctx_quadratic_curve_to,
            4,
        )
        .method("bezierCurveTo", context_path_text::ctx_bezier_curve_to, 6)
        .method("arcTo", context_path_text::ctx_arc_to, 5)
        .method("rect", context_path_text::ctx_rect, 4)
        .method("roundRect", context_path_text::ctx_round_rect, 4)
        .method("arc", context_path_text::ctx_arc, 5)
        .method("ellipse", context_path_text::ctx_ellipse, 7)
        .method("fill", context_hit_text::ctx_fill, 0)
        .method("stroke", context_hit_text::ctx_stroke, 0)
        .method("clip", context_hit_text::ctx_clip, 0)
        .method("isPointInPath", context_hit_text::ctx_is_point_in_path, 2)
        .method(
            "isPointInStroke",
            context_hit_text::ctx_is_point_in_stroke,
            2,
        )
        .method("fillText", context_hit_text::ctx_fill_text, 3)
        .method("strokeText", context_hit_text::ctx_stroke_text, 3)
        .method("measureText", context_hit_text::ctx_measure_text, 1)
        .method(
            "createLinearGradient",
            context_draw::ctx_create_linear_gradient,
            4,
        )
        .method(
            "createRadialGradient",
            context_draw::ctx_create_radial_gradient,
            6,
        )
        .method(
            "createConicGradient",
            context_draw::ctx_create_conic_gradient,
            3,
        )
        .method("createPattern", context_draw::ctx_create_pattern, 2)
        .method("createImageData", context_draw::ctx_create_image_data, 1)
        .method("getImageData", context_draw::ctx_get_image_data, 4)
        .method("putImageData", context_draw::ctx_put_image_data, 3)
        .method("drawImage", context_draw::ctx_draw_image, 3);

    if id == InterfaceId::CanvasRenderingContext2D {
        builder = builder.method(
            "drawFocusIfNeeded",
            context_hit_text::ctx_draw_focus_if_needed,
            1,
        );
    }

    builder.finish();
}

// ============================================================================
// Core style getters & setters
// ============================================================================

fn ctx_get_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_CTX_CANVAS) {
        rv.set(val);
    } else {
        rv.set_null();
    }
}

fn ctx_get_global_alpha<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_double(rc.borrow().cur.global_alpha);
    }
}

fn ctx_set_global_alpha<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    if v.is_finite() && (0.0..=1.0).contains(&v) {
        rc.borrow_mut().cur.global_alpha = v;
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| c.set_global_alpha(v as f32));
        }
    }
}

const VALID_COMPOSITE_OPS: &[&str] = &[
    "source-over",
    "source-in",
    "source-out",
    "source-atop",
    "destination-over",
    "destination-in",
    "destination-out",
    "destination-atop",
    "lighter",
    "copy",
    "xor",
    "multiply",
    "screen",
    "overlay",
    "darken",
    "lighten",
    "color-dodge",
    "color-burn",
    "hard-light",
    "soft-light",
    "difference",
    "exclusion",
    "hue",
    "saturation",
    "color",
    "luminosity",
];

fn ctx_get_global_composite_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        let s = rc.borrow().cur.global_composite_operation.clone();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn ctx_set_global_composite_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if VALID_COMPOSITE_OPS.contains(&s.as_str()) {
        rc.borrow_mut().cur.global_composite_operation = s.clone();
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| c.set_global_composite_operation(&s));
        }
    }
}

fn ctx_get_fill_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    if rc.borrow().cur.fill_is_obj {
        if let Some(obj_val) = get_private(scope, args.this(), PRIV_FILL_OBJ) {
            rv.set(obj_val);
            return;
        }
    }
    let s = rc.borrow().cur.fill_style.clone();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn ctx_set_fill_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let val = args.get(0);
    if let Some(grad) = clone_gradient_from_value(scope, val) {
        set_private(scope, args.this(), PRIV_FILL_OBJ, val);
        rc.borrow_mut().cur.fill_is_obj = true;
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| c.set_fill_gradient(grad));
        }
        return;
    }
    if let Some(pat) = clone_pattern_from_value(scope, val) {
        set_private(scope, args.this(), PRIV_FILL_OBJ, val);
        rc.borrow_mut().cur.fill_is_obj = true;
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| c.set_fill_pattern(pat));
        }
        return;
    }
    let Some(raw) = to_rust_string(scope, val) else {
        return;
    };
    if let Some(color) = parse_css_color(&raw) {
        delete_private(scope, args.this(), PRIV_FILL_OBJ);
        {
            let mut st = rc.borrow_mut();
            st.cur.fill_is_obj = false;
            st.cur.fill_style = serialize_color(color);
        }
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| {
                c.set_fill_color(color.r, color.g, color.b, color.alpha())
            });
        }
    }
}

fn ctx_get_stroke_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    if rc.borrow().cur.stroke_is_obj {
        if let Some(obj_val) = get_private(scope, args.this(), PRIV_STROKE_OBJ) {
            rv.set(obj_val);
            return;
        }
    }
    let s = rc.borrow().cur.stroke_style.clone();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn ctx_set_stroke_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let val = args.get(0);
    if let Some(grad) = clone_gradient_from_value(scope, val) {
        set_private(scope, args.this(), PRIV_STROKE_OBJ, val);
        rc.borrow_mut().cur.stroke_is_obj = true;
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| c.set_stroke_gradient(grad));
        }
        return;
    }
    if let Some(pat) = clone_pattern_from_value(scope, val) {
        set_private(scope, args.this(), PRIV_STROKE_OBJ, val);
        rc.borrow_mut().cur.stroke_is_obj = true;
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| c.set_stroke_pattern(pat));
        }
        return;
    }
    let Some(raw) = to_rust_string(scope, val) else {
        return;
    };
    if let Some(color) = parse_css_color(&raw) {
        delete_private(scope, args.this(), PRIV_STROKE_OBJ);
        {
            let mut st = rc.borrow_mut();
            st.cur.stroke_is_obj = false;
            st.cur.stroke_style = serialize_color(color);
        }
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| {
                c.set_stroke_color(color.r, color.g, color.b, color.alpha())
            });
        }
    }
}

fn ctx_get_line_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_double(rc.borrow().cur.line_width);
    }
}

fn ctx_set_line_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    if v.is_finite() && v > 0.0 {
        rc.borrow_mut().cur.line_width = v;
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| c.set_line_width(v as f32));
        }
    }
}
