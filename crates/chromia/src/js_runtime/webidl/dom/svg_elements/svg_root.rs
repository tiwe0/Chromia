//! Native V8 `SVGSVGElement` (`369`, `SVGGraphicsElement` subclass) with
//! coordinate/matrix/point/rect factories, viewport zoom/pan state, and
//! subtree `getElementById`.

use deno_core::v8;

use super::super::arena_ops::{child_element_ids, get_attr, with_dom};
use super::super::svg_element::require_svg_iface_id;
use super::super::wrapper::wrap_node;
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::geometry::{new_dom_matrix, new_dom_point, new_dom_rect, Matrix4};
use crate::js_runtime::webidl::store::InterfaceId;

const PRIV_SVG_CUR_SCALE: &str = "__bo_svg_cur_scale__";
const PRIV_SVG_CUR_TRANSLATE: &str = "__bo_svg_cur_translate__";
const PRIV_SVG_ZOOM_PAN: &str = "__bo_svg_zoom_pan__";
const PRIV_SVG_CUR_TIME: &str = "__bo_svg_cur_time__";

fn svgsvg_get_scale<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = get_private(scope, args.this(), PRIV_SVG_CUR_SCALE)
        .filter(|v| !v.is_undefined())
        .and_then(|v| v.number_value(scope))
        .filter(|v| v.is_finite())
        .unwrap_or(1.0);
    rv.set_double(v);
}

fn svgsvg_set_scale<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if n.is_finite() {
        let v = v8::Number::new(scope, n);
        set_private(scope, args.this(), PRIV_SVG_CUR_SCALE, v.into());
    }
}

fn svgsvg_get_translate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_SVG_CUR_TRANSLATE) {
        if existing.is_object() {
            rv.set(existing);
            return;
        }
    }
    if let Some(pt) = new_dom_point(scope, 0.0, 0.0, 0.0, 1.0) {
        set_private(scope, this, PRIV_SVG_CUR_TRANSLATE, pt.into());
        rv.set(pt.into());
    }
}

fn svgsvg_get_zoom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = get_private(scope, args.this(), PRIV_SVG_ZOOM_PAN)
        .filter(|v| !v.is_undefined())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(2);
    rv.set_uint32(v);
}

fn svgsvg_set_zoom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).uint32_value(scope) else {
        return;
    };
    if n <= 2 {
        let v = v8::Integer::new_from_unsigned(scope, n);
        set_private(scope, args.this(), PRIV_SVG_ZOOM_PAN, v.into());
    }
}

fn svgsvg_create_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(pt) = new_dom_point(scope, 0.0, 0.0, 0.0, 1.0) {
        rv.set(pt.into());
    }
}

fn svgsvg_create_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = new_dom_rect(scope, 0.0, 0.0, 0.0, 0.0) {
        rv.set(r.into());
    }
}

fn svgsvg_create_matrix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = new_dom_matrix(scope, Matrix4::identity()) {
        rv.set(m.into());
    }
}

fn svgsvg_create_value_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let obj = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "value") {
        let z = v8::Number::new(scope, 0.0);
        let _ = obj.create_data_property(scope, k.into(), z.into());
    }
    rv.set(obj.into());
}

fn svgsvg_get_element_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(root_id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgSvgElement) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getElementById' on 'SVGSVGElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(target_id) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if target_id.is_empty() {
        rv.set_null();
        return;
    }
    let found = with_dom(scope, |dom| {
        let mut stack = child_element_ids(dom, root_id);
        stack.reverse();
        let mut visited = 0usize;
        while let Some(cid) = stack.pop() {
            visited += 1;
            if visited > 100_000 {
                break;
            }
            if get_attr(dom, cid, "id").as_deref() == Some(target_id.as_str()) {
                return Some(cid);
            }
            let mut kids = child_element_ids(dom, cid);
            kids.reverse();
            stack.extend(kids);
        }
        None
    })
    .flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svgsvg_get_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = get_private(scope, args.this(), PRIV_SVG_CUR_TIME)
        .filter(|v| !v.is_undefined())
        .and_then(|v| v.number_value(scope))
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    rv.set_double(v);
}

fn svgsvg_set_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if n.is_finite() {
        let v = v8::Number::new(scope, n);
        set_private(scope, args.this(), PRIV_SVG_CUR_TIME, v.into());
    }
}

fn svgsvg_ret_false<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn svgsvg_ret_zero<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0);
}

fn svgsvg_ret_empty_arr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}

fn svgsvg_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

/// Register native `SVGSVGElement` (`369`, inherits `SVGGraphicsElement`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgSvgElement)
        .inherit(InterfaceId::SvgGraphicsElement)
        .constant_u32("SVG_ZOOMANDPAN_UNKNOWN", 0)
        .constant_u32("SVG_ZOOMANDPAN_DISABLE", 1)
        .constant_u32("SVG_ZOOMANDPAN_MAGNIFY", 2)
        .getter_setter("currentScale", svgsvg_get_scale, svgsvg_set_scale)
        .getter("currentTranslate", svgsvg_get_translate)
        .getter_setter("zoomAndPan", svgsvg_get_zoom, svgsvg_set_zoom)
        .method("animationsPaused", svgsvg_ret_false, 0)
        .method("checkEnclosure", svgsvg_ret_false, 2)
        .method("checkIntersection", svgsvg_ret_false, 2)
        .method("createSVGAngle", svgsvg_create_value_obj, 0)
        .method("createSVGLength", svgsvg_create_value_obj, 0)
        .method("createSVGMatrix", svgsvg_create_matrix, 0)
        .method("createSVGNumber", svgsvg_create_value_obj, 0)
        .method("createSVGPoint", svgsvg_create_point, 0)
        .method("createSVGRect", svgsvg_create_rect, 0)
        .method("createSVGTransform", svgsvg_create_value_obj, 0)
        .method("createSVGTransformFromMatrix", svgsvg_create_value_obj, 1)
        .method("deselectAll", svgsvg_noop, 0)
        .method("forceRedraw", svgsvg_noop, 0)
        .method("getCurrentTime", svgsvg_get_time, 0)
        .method("getElementById", svgsvg_get_element_by_id, 1)
        .method("getEnclosureList", svgsvg_ret_empty_arr, 2)
        .method("getIntersectionList", svgsvg_ret_empty_arr, 2)
        .method("pauseAnimations", svgsvg_noop, 0)
        .method("setCurrentTime", svgsvg_set_time, 1)
        .method("suspendRedraw", svgsvg_ret_zero, 1)
        .method("unpauseAnimations", svgsvg_noop, 0)
        .method("unsuspendRedraw", svgsvg_noop, 1)
        .method("unsuspendRedrawAll", svgsvg_noop, 0)
        .finish();
}
