//! Native V8 implementations of `CanvasGradient` (`175`), `CanvasPattern`
//! (`176`), and `TextMetrics` (`177`), all `[Exposed=(Window,Worker)]`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::css_color::{font_family_width_delta, parse_css_color, primary_font_family};
use crate::canvas::canvas2d::{Color, Gradient, Pattern};
use crate::canvas::text::TextMetrics as CanvasTextMetrics;
use crate::js_runtime::webidl::builder::{
    throw_dom_exception, throw_type_error, to_rust_string, try_get_opt_f64, InterfaceBuilder,
};
use crate::js_runtime::webidl::geometry::Matrix4;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Internal kind of a `CanvasGradient`.
#[derive(Debug, Clone)]
pub(super) enum GradientKind {
    Linear {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Radial {
        x0: f32,
        y0: f32,
        r0: f32,
        x1: f32,
        y1: f32,
        r1: f32,
    },
    Conic {
        cx: f32,
        cy: f32,
        start_angle: f32,
    },
}

/// Backing state for native `CanvasGradient`.
#[derive(Debug, Clone)]
pub(super) struct CanvasGradientState {
    kind: GradientKind,
    stops: Vec<(f32, Color)>,
}

impl CanvasGradientState {
    /// Convert into the Skia-backed [`Gradient`] consumed by `Canvas2D`.
    pub(super) fn to_canvas_gradient(&self) -> Gradient {
        let mut stops = self.stops.clone();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        match self.kind {
            GradientKind::Linear { x0, y0, x1, y1 } => Gradient::Linear {
                x0,
                y0,
                x1,
                y1,
                stops,
            },
            GradientKind::Radial {
                x0,
                y0,
                r0,
                x1,
                y1,
                r1,
            } => Gradient::Radial {
                x0,
                y0,
                r0,
                x1,
                y1,
                r1,
                stops,
            },
            GradientKind::Conic {
                cx,
                cy,
                start_angle,
            } => Gradient::Conic {
                cx,
                cy,
                start_angle,
                stops,
            },
        }
    }
}

/// Backing state for native `CanvasPattern`.
#[derive(Debug, Clone)]
pub(super) struct CanvasPatternState {
    pub(super) pattern: Pattern,
    pub(super) transform: [f64; 6],
}

/// Backing state for native `TextMetrics` (all 12 Chrome 148 properties).
#[derive(Debug, Clone, Copy)]
pub(super) struct TextMetricsState {
    pub(super) width: f64,
    pub(super) actual_bounding_box_left: f64,
    pub(super) actual_bounding_box_right: f64,
    pub(super) actual_bounding_box_ascent: f64,
    pub(super) actual_bounding_box_descent: f64,
    pub(super) font_bounding_box_ascent: f64,
    pub(super) font_bounding_box_descent: f64,
    pub(super) em_height_ascent: f64,
    pub(super) em_height_descent: f64,
    pub(super) hanging_baseline: f64,
    pub(super) alphabetic_baseline: f64,
    pub(super) ideographic_baseline: f64,
}

/// Register and install `CanvasGradient`, `CanvasPattern`, and `TextMetrics`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CanvasGradient)
        .method("addColorStop", grad_add_color_stop, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CanvasPattern)
        .method("setTransform", pattern_set_transform, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::TextMetrics)
        .getter("width", tm_width)
        .getter("actualBoundingBoxLeft", tm_actual_left)
        .getter("actualBoundingBoxRight", tm_actual_right)
        .getter("actualBoundingBoxAscent", tm_actual_ascent)
        .getter("actualBoundingBoxDescent", tm_actual_descent)
        .getter("fontBoundingBoxAscent", tm_font_ascent)
        .getter("fontBoundingBoxDescent", tm_font_descent)
        .getter("emHeightAscent", tm_em_ascent)
        .getter("emHeightDescent", tm_em_descent)
        .getter("hangingBaseline", tm_hanging)
        .getter("alphabeticBaseline", tm_alphabetic)
        .getter("ideographicBaseline", tm_ideographic)
        .finish();
}

pub(super) fn new_gradient<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: GradientKind,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::CanvasGradient,
        Rc::new(RefCell::new(CanvasGradientState {
            kind,
            stops: Vec::new(),
        })),
    )
}

pub(super) fn clone_gradient_from_value(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Gradient> {
    let rc = WebIdlStore::clone_rc::<CanvasGradientState>(scope, val, InterfaceId::CanvasGradient)?;
    let g = rc.borrow().to_canvas_gradient();
    Some(g)
}

pub(super) fn new_pattern<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pattern: Pattern,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::CanvasPattern,
        Rc::new(RefCell::new(CanvasPatternState {
            pattern,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        })),
    )
}

pub(super) fn clone_pattern_from_value(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Pattern> {
    let rc = WebIdlStore::clone_rc::<CanvasPatternState>(scope, val, InterfaceId::CanvasPattern)?;
    let p = rc.borrow().pattern.clone();
    Some(p)
}

pub(super) fn new_text_metrics<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    metrics: CanvasTextMetrics,
    font_str: &str,
    os_name: &str,
    text: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let fam = primary_font_family(font_str);
    let delta_per_char = font_family_width_delta(fam.as_deref(), os_name);
    let utf16_len = text.encode_utf16().count().max(1) as f64;
    let width_delta = delta_per_char * utf16_len * 0.25;

    let state = TextMetricsState {
        width: f64::from(metrics.width) + width_delta,
        actual_bounding_box_left: f64::from(metrics.actual_bounding_box_left),
        actual_bounding_box_right: f64::from(metrics.actual_bounding_box_right) + width_delta,
        actual_bounding_box_ascent: f64::from(metrics.actual_bounding_box_ascent),
        actual_bounding_box_descent: f64::from(metrics.actual_bounding_box_descent),
        font_bounding_box_ascent: f64::from(metrics.font_bounding_box_ascent),
        font_bounding_box_descent: f64::from(metrics.font_bounding_box_descent),
        em_height_ascent: f64::from(metrics.em_height_ascent),
        em_height_descent: f64::from(metrics.em_height_descent),
        hanging_baseline: f64::from(metrics.hanging_baseline),
        alphabetic_baseline: f64::from(metrics.alphabetic_baseline),
        ideographic_baseline: f64::from(metrics.ideographic_baseline),
    };
    WebIdlStore::new_instance(scope, InterfaceId::TextMetrics, state)
}

/// Parse an optional `DOMMatrix2DInit` argument (`CanvasPattern.setTransform` /
/// `CanvasRenderingContext2D.setTransform`).
pub(super) fn parse_dom_matrix_2d_init(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    iface: &str,
    method: &str,
) -> Result<[f64; 6], ()> {
    if val.is_undefined() || val.is_null() {
        return Ok([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    }
    if let Some(rc) = WebIdlStore::clone_rc::<Matrix4>(scope, val, InterfaceId::DomMatrixReadOnly) {
        let m = *rc.borrow();
        return Ok([m.m[0], m.m[1], m.m[4], m.m[5], m.m[12], m.m[13]]);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on '{iface}': The provided value is not of type 'DOMMatrix2DInit'."
            ),
        );
        return Err(());
    };
    let reconcile = |scope: &mut v8::PinScope,
                     short: Option<f64>,
                     long: Option<f64>,
                     def: f64|
     -> Result<f64, ()> {
        match (short, long) {
            (Some(s), Some(l)) if s != l && !(s.is_nan() && l.is_nan()) => {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to execute '{method}' on '{iface}': Property mismatch on matrix initialization."
                    ),
                );
                Err(())
            }
            (Some(v), _) | (None, Some(v)) => Ok(v),
            (None, None) => Ok(def),
        }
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
    Ok([
        reconcile(scope, a, m11, 1.0)?,
        reconcile(scope, b, m12, 0.0)?,
        reconcile(scope, c, m21, 0.0)?,
        reconcile(scope, d, m22, 1.0)?,
        reconcile(scope, e, m41, 0.0)?,
        reconcile(scope, f, m42, 0.0)?,
    ])
}

fn grad_add_color_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'addColorStop' on 'CanvasGradient': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(offset) = args.get(0).number_value(scope) else {
        return;
    };
    if !offset.is_finite() {
        throw_type_error(
            scope,
            "Failed to execute 'addColorStop' on 'CanvasGradient': The provided double value is non-finite.",
        );
        return;
    }
    if !(0.0..=1.0).contains(&offset) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'addColorStop' on 'CanvasGradient': The provided value ({offset}) is outside the range (0.0, 1.0)."
            ),
            "IndexSizeError",
        );
        return;
    }
    let Some(color_str) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(color) = parse_css_color(&color_str) else {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'addColorStop' on 'CanvasGradient': The value provided ('{color_str}') could not be parsed as a color."
            ),
            "SyntaxError",
        );
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<CanvasGradientState>(
        scope,
        args.this().into(),
        InterfaceId::CanvasGradient,
    ) {
        rc.borrow_mut().stops.push((offset as f32, color));
    }
}

fn pattern_set_transform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Ok(m) = parse_dom_matrix_2d_init(scope, val, "CanvasPattern", "setTransform") else {
        return;
    };
    if !m.iter().all(|v| v.is_finite()) {
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<CanvasPatternState>(
        scope,
        args.this().into(),
        InterfaceId::CanvasPattern,
    ) {
        rc.borrow_mut().transform = m;
    }
}

fn read_tm(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    pick: fn(&TextMetricsState) -> f64,
) {
    if let Some(v) = WebIdlStore::with_state::<TextMetricsState, _>(
        scope,
        args.this().into(),
        InterfaceId::TextMetrics,
        pick,
    ) {
        rv.set_double(v);
    }
}

fn tm_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.width);
}
fn tm_actual_left<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.actual_bounding_box_left);
}
fn tm_actual_right<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.actual_bounding_box_right);
}
fn tm_actual_ascent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.actual_bounding_box_ascent);
}
fn tm_actual_descent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.actual_bounding_box_descent);
}
fn tm_font_ascent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.font_bounding_box_ascent);
}
fn tm_font_descent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.font_bounding_box_descent);
}
fn tm_em_ascent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.em_height_ascent);
}
fn tm_em_descent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.em_height_descent);
}
fn tm_hanging<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.hanging_baseline);
}
fn tm_alphabetic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.alphabetic_baseline);
}
fn tm_ideographic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    read_tm(scope, &args, rv, |s| s.ideographic_baseline);
}
