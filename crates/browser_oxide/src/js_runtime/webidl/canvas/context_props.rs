//! Typography, line-style, shadow, filter, and image-smoothing property
//! accessors shared by `CanvasRenderingContext2D` and
//! `OffscreenCanvasRenderingContext2D`.

use deno_core::v8;

use super::context_state::{clone_ctx_rc, resolve_canvas_id, serialize_color, SavedDrawingState};
use super::css_color::parse_css_color;
use super::with_canvas2d_mut;
use crate::js_runtime::webidl::builder::{to_rust_string, v8_str};

fn get_str_prop(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    pick: fn(&SavedDrawingState) -> &str,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        let s = pick(&rc.borrow().cur).to_string();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn set_enum_prop(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    allowed: &[&str],
    assign: fn(&mut SavedDrawingState, String),
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if allowed.contains(&s.as_str()) {
        assign(&mut rc.borrow_mut().cur, s);
    }
}

pub(super) fn ctx_get_line_cap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.line_cap);
}
pub(super) fn ctx_set_line_cap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(scope, &args, &["butt", "round", "square"], |s, v| {
        s.line_cap = v
    });
}
pub(super) fn ctx_get_line_join<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.line_join);
}
pub(super) fn ctx_set_line_join<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(scope, &args, &["round", "bevel", "miter"], |s, v| {
        s.line_join = v
    });
}

pub(super) fn ctx_get_miter_limit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_double(rc.borrow().cur.miter_limit);
    }
}
pub(super) fn ctx_set_miter_limit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    if let Some(v) = args.get(0).number_value(scope) {
        if v.is_finite() && v > 0.0 {
            rc.borrow_mut().cur.miter_limit = v;
        }
    }
}

pub(super) fn ctx_get_line_dash_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_double(rc.borrow().cur.dash_offset);
    }
}
pub(super) fn ctx_set_line_dash_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    if let Some(v) = args.get(0).number_value(scope) {
        if v.is_finite() {
            rc.borrow_mut().cur.dash_offset = v;
        }
    }
}

pub(super) fn ctx_get_font<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.font);
}
pub(super) fn ctx_set_font<'s>(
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
    rc.borrow_mut().cur.font = s.clone();
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.set_font(&s));
    }
}

pub(super) fn ctx_get_text_align<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.text_align);
}
pub(super) fn ctx_set_text_align<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(
        scope,
        &args,
        &["start", "end", "left", "right", "center"],
        |s, v| s.text_align = v,
    );
}
pub(super) fn ctx_get_text_baseline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.text_baseline);
}
pub(super) fn ctx_set_text_baseline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(
        scope,
        &args,
        &[
            "top",
            "hanging",
            "middle",
            "alphabetic",
            "ideographic",
            "bottom",
        ],
        |s, v| s.text_baseline = v,
    );
}
pub(super) fn ctx_get_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.direction);
}
pub(super) fn ctx_set_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(scope, &args, &["ltr", "rtl", "inherit"], |s, v| {
        s.direction = v
    });
}
pub(super) fn ctx_get_letter_spacing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.letter_spacing);
}
pub(super) fn ctx_set_letter_spacing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    if let Some(s) = to_rust_string(scope, args.get(0)) {
        rc.borrow_mut().cur.letter_spacing = s;
    }
}
pub(super) fn ctx_get_word_spacing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.word_spacing);
}
pub(super) fn ctx_set_word_spacing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    if let Some(s) = to_rust_string(scope, args.get(0)) {
        rc.borrow_mut().cur.word_spacing = s;
    }
}
pub(super) fn ctx_get_font_kerning<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.font_kerning);
}
pub(super) fn ctx_set_font_kerning<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(scope, &args, &["auto", "normal", "none"], |s, v| {
        s.font_kerning = v
    });
}
pub(super) fn ctx_get_font_stretch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.font_stretch);
}
pub(super) fn ctx_set_font_stretch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(
        scope,
        &args,
        &[
            "ultra-condensed",
            "extra-condensed",
            "condensed",
            "semi-condensed",
            "normal",
            "semi-expanded",
            "expanded",
            "extra-expanded",
            "ultra-expanded",
        ],
        |s, v| s.font_stretch = v,
    );
}
pub(super) fn ctx_get_font_variant_caps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.font_variant_caps);
}
pub(super) fn ctx_set_font_variant_caps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(
        scope,
        &args,
        &[
            "normal",
            "small-caps",
            "all-small-caps",
            "petite-caps",
            "all-petite-caps",
            "unicase",
            "titling-caps",
        ],
        |s, v| s.font_variant_caps = v,
    );
}
pub(super) fn ctx_get_text_rendering<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.text_rendering);
}
pub(super) fn ctx_set_text_rendering<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(
        scope,
        &args,
        &[
            "auto",
            "optimizeSpeed",
            "optimizeLegibility",
            "geometricPrecision",
        ],
        |s, v| s.text_rendering = v,
    );
}

pub(super) fn ctx_get_shadow_blur<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_double(rc.borrow().cur.shadow_blur);
    }
}
pub(super) fn ctx_set_shadow_blur<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    if let Some(v) = args.get(0).number_value(scope) {
        if v.is_finite() && v >= 0.0 {
            rc.borrow_mut().cur.shadow_blur = v;
            if let Some(cid) = id {
                with_canvas2d_mut(scope, cid, |c| c.set_shadow_blur(v as f32));
            }
        }
    }
}

pub(super) fn ctx_get_shadow_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.shadow_color);
}
pub(super) fn ctx_set_shadow_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(color) = parse_css_color(&raw) {
        rc.borrow_mut().cur.shadow_color = serialize_color(color);
        if let Some(cid) = id {
            with_canvas2d_mut(scope, cid, |c| {
                c.set_shadow_color(color.r, color.g, color.b, color.a)
            });
        }
    }
}

pub(super) fn ctx_get_shadow_offset_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_double(rc.borrow().cur.shadow_offset_x);
    }
}
pub(super) fn ctx_set_shadow_offset_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    if let Some(v) = args.get(0).number_value(scope) {
        if v.is_finite() {
            rc.borrow_mut().cur.shadow_offset_x = v;
            if let Some(cid) = id {
                with_canvas2d_mut(scope, cid, |c| c.set_shadow_offset_x(v as f32));
            }
        }
    }
}

pub(super) fn ctx_get_shadow_offset_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_double(rc.borrow().cur.shadow_offset_y);
    }
}
pub(super) fn ctx_set_shadow_offset_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    if let Some(v) = args.get(0).number_value(scope) {
        if v.is_finite() {
            rc.borrow_mut().cur.shadow_offset_y = v;
            if let Some(cid) = id {
                with_canvas2d_mut(scope, cid, |c| c.set_shadow_offset_y(v as f32));
            }
        }
    }
}

pub(super) fn ctx_get_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.filter);
}
pub(super) fn ctx_set_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let id = resolve_canvas_id(scope, args.this(), &rc);
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let trimmed = raw.trim();
    let canonical = if trimmed.is_empty() {
        "none".to_string()
    } else {
        trimmed.to_string()
    };
    rc.borrow_mut().cur.filter = canonical.clone();
    if let Some(cid) = id {
        with_canvas2d_mut(scope, cid, |c| c.set_filter(&canonical));
    }
}

pub(super) fn ctx_get_image_smoothing_enabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_rc(scope, args.this().into()) {
        let _ = resolve_canvas_id(scope, args.this(), &rc);
        rv.set_bool(rc.borrow().cur.image_smoothing_enabled);
    }
}
pub(super) fn ctx_set_image_smoothing_enabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_rc(scope, args.this().into()) else {
        return;
    };
    let _ = resolve_canvas_id(scope, args.this(), &rc);
    rc.borrow_mut().cur.image_smoothing_enabled = args.get(0).boolean_value(scope);
}

pub(super) fn ctx_get_image_smoothing_quality<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_prop(scope, &args, rv, |s| &s.image_smoothing_quality);
}
pub(super) fn ctx_set_image_smoothing_quality<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_enum_prop(scope, &args, &["low", "medium", "high"], |s, v| {
        s.image_smoothing_quality = v
    });
}
