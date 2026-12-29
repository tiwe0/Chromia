//! Compact table-driven registration of the remaining 65 Chrome-148-exact
//! `SVG*Element` subclasses (`357..=368`, `370..=372`, `374`, `376..=424`)
//! with exact parent chains, SVG enum constants, `[SameObject]`
//! `SVGAnimatedString` `href`/`target` accessors, and reflected IDL attributes.

use deno_core::v8;

use super::super::arena_ops::with_dom;
use super::super::svg_element::{get_or_create_animated_string, require_svg_iface_id};
use super::super::wrapper::{try_node_id, wrap_node};
use super::constants::{
    COMP_TRANSFER_CONSTS, FEBLEND_CONSTS, FECOLORMATRIX_CONSTS, FECOMPOSITE_CONSTS,
    FECONVOLVE_CONSTS, FEDISPLACEMENT_CONSTS, FEMORPH_CONSTS, FETURBULENCE_CONSTS, MARKER_CONSTS,
    SPREAD_CONSTS, SVG_A_REFLECTS, SVG_IMAGE_REFLECTS, SVG_SCRIPT_REFLECTS, SVG_STYLE_REFLECTS,
    TEXTPATH_CONSTS, ZOOM_CONSTS,
};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    get_private, make_rejected_promise, make_resolved_promise, set_private, v8_str,
    InterfaceBuilder, ReflectAttr,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_SVG_HREF: &str = "__bo_svg_href__";
const PRIV_SVG_TARGET: &str = "__bo_svg_target__";
const PRIV_SVG_VIEW_ZOOM: &str = "__bo_svg_view_zoom__";
const PRIV_SVG_STYLE_DISABLED: &str = "__bo_svg_style_disabled__";

fn svg_get_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(obj) =
        get_or_create_animated_string(scope, this, PRIV_SVG_HREF, "href", Some("xlink:href"))
    {
        rv.set(obj.into());
    }
}

fn svg_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(obj) = get_or_create_animated_string(scope, this, PRIV_SVG_TARGET, "target", None) {
        rv.set(obj.into());
    }
}

fn svg_img_decode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::SvgImageElement) {
        if let Some(msg) = v8_str(scope, "Illegal invocation") {
            let err = v8::Exception::type_error(scope, msg);
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn svg_anim_target_el<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgAnimationElement)
    else {
        return;
    };
    let parent_id = with_dom(scope, |dom| {
        let p = dom.get(NodeId::from_raw(id))?.parent?;
        if dom.get(p)?.as_element().is_some() {
            Some(p.to_raw())
        } else {
            None
        }
    })
    .flatten();
    match parent_id.and_then(|pid| wrap_node(scope, pid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svg_ret_zero_f64<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(0.0);
}

fn svg_ret_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn svg_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn svg_style_get_disabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let b = get_private(scope, args.this(), PRIV_SVG_STYLE_DISABLED)
        .is_some_and(|v| v.boolean_value(scope));
    rv.set_bool(b);
}

fn svg_style_set_disabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let b = args.get(0).boolean_value(scope);
    let v = v8::Boolean::new(scope, b);
    set_private(scope, args.this(), PRIV_SVG_STYLE_DISABLED, v.into());
}

fn svg_view_get_zoom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = get_private(scope, args.this(), PRIV_SVG_VIEW_ZOOM)
        .filter(|v| !v.is_undefined())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(2);
    rv.set_uint32(v);
}

fn svg_view_set_zoom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).uint32_value(scope) else {
        return;
    };
    if n <= 2 && try_node_id(scope, args.this().into()).is_some() {
        let v = v8::Integer::new_from_unsigned(scope, n);
        set_private(scope, args.this(), PRIV_SVG_VIEW_ZOOM, v.into());
    }
}

struct SvgSubSpec {
    id: InterfaceId,
    parent: InterfaceId,
    has_href: bool,
    consts: &'static [(&'static str, u32)],
    reflects: &'static [ReflectAttr],
}

const fn spec(
    id: InterfaceId,
    parent: InterfaceId,
    has_href: bool,
    consts: &'static [(&'static str, u32)],
    reflects: &'static [ReflectAttr],
) -> SvgSubSpec {
    SvgSubSpec {
        id,
        parent,
        has_href,
        consts,
        reflects,
    }
}

/// Ordered parent-before-child table for all 65 remaining `SVG*Element`s.
const SVG_SUBCLASSES: &[SvgSubSpec] = &[
    // SVGGeometryElement children (357..=363)
    spec(
        InterfaceId::SvgCircleElement,
        InterfaceId::SvgGeometryElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgEllipseElement,
        InterfaceId::SvgGeometryElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgLineElement,
        InterfaceId::SvgGeometryElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgPathElement,
        InterfaceId::SvgGeometryElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgPolygonElement,
        InterfaceId::SvgGeometryElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgPolylineElement,
        InterfaceId::SvgGeometryElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgRectElement,
        InterfaceId::SvgGeometryElement,
        false,
        &[],
        &[],
    ),
    // SVGGraphicsElement children (364..=368, 370..=372)
    spec(
        InterfaceId::SvgAElement,
        InterfaceId::SvgGraphicsElement,
        true,
        &[],
        SVG_A_REFLECTS,
    ),
    spec(
        InterfaceId::SvgDefsElement,
        InterfaceId::SvgGraphicsElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgForeignObjectElement,
        InterfaceId::SvgGraphicsElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgGElement,
        InterfaceId::SvgGraphicsElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgImageElement,
        InterfaceId::SvgGraphicsElement,
        true,
        &[],
        SVG_IMAGE_REFLECTS,
    ),
    spec(
        InterfaceId::SvgSwitchElement,
        InterfaceId::SvgGraphicsElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgSymbolElement,
        InterfaceId::SvgGraphicsElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgUseElement,
        InterfaceId::SvgGraphicsElement,
        true,
        &[],
        &[],
    ),
    // SVGText* children (374, 376..=377)
    spec(
        InterfaceId::SvgTextPathElement,
        InterfaceId::SvgTextContentElement,
        true,
        TEXTPATH_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgTextElement,
        InterfaceId::SvgTextPositioningElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgTSpanElement,
        InterfaceId::SvgTextPositioningElement,
        false,
        &[],
        &[],
    ),
    // SVGGradientElement + children (378..=380)
    spec(
        InterfaceId::SvgGradientElement,
        InterfaceId::SvgElement,
        true,
        SPREAD_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgLinearGradientElement,
        InterfaceId::SvgGradientElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgRadialGradientElement,
        InterfaceId::SvgGradientElement,
        false,
        &[],
        &[],
    ),
    // SVGAnimationElement + children (381..=385)
    spec(
        InterfaceId::SvgAnimationElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgAnimateElement,
        InterfaceId::SvgAnimationElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgAnimateMotionElement,
        InterfaceId::SvgAnimationElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgAnimateTransformElement,
        InterfaceId::SvgAnimationElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgSetElement,
        InterfaceId::SvgAnimationElement,
        false,
        &[],
        &[],
    ),
    // SVGComponentTransferFunctionElement + children (386..=390)
    spec(
        InterfaceId::SvgComponentTransferFunctionElement,
        InterfaceId::SvgElement,
        false,
        COMP_TRANSFER_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEFuncAElement,
        InterfaceId::SvgComponentTransferFunctionElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEFuncBElement,
        InterfaceId::SvgComponentTransferFunctionElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEFuncGElement,
        InterfaceId::SvgComponentTransferFunctionElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEFuncRElement,
        InterfaceId::SvgComponentTransferFunctionElement,
        false,
        &[],
        &[],
    ),
    // Direct SVGElement subclasses (391..=424)
    spec(
        InterfaceId::SvgClipPathElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgDescElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFilterElement,
        InterfaceId::SvgElement,
        true,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgMPathElement,
        InterfaceId::SvgElement,
        true,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgMarkerElement,
        InterfaceId::SvgElement,
        false,
        MARKER_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgMaskElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgMetadataElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgPatternElement,
        InterfaceId::SvgElement,
        true,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgScriptElement,
        InterfaceId::SvgElement,
        true,
        &[],
        SVG_SCRIPT_REFLECTS,
    ),
    spec(
        InterfaceId::SvgStopElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgStyleElement,
        InterfaceId::SvgElement,
        false,
        &[],
        SVG_STYLE_REFLECTS,
    ),
    spec(
        InterfaceId::SvgTitleElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgViewElement,
        InterfaceId::SvgElement,
        false,
        ZOOM_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEBlendElement,
        InterfaceId::SvgElement,
        false,
        FEBLEND_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEColorMatrixElement,
        InterfaceId::SvgElement,
        false,
        FECOLORMATRIX_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEComponentTransferElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFECompositeElement,
        InterfaceId::SvgElement,
        false,
        FECOMPOSITE_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEConvolveMatrixElement,
        InterfaceId::SvgElement,
        false,
        FECONVOLVE_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEDiffuseLightingElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEDisplacementMapElement,
        InterfaceId::SvgElement,
        false,
        FEDISPLACEMENT_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEDistantLightElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEDropShadowElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEFloodElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEGaussianBlurElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEImageElement,
        InterfaceId::SvgElement,
        true,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEMergeElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEMergeNodeElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEMorphologyElement,
        InterfaceId::SvgElement,
        false,
        FEMORPH_CONSTS,
        &[],
    ),
    spec(
        InterfaceId::SvgFEOffsetElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFEPointLightElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFESpecularLightingElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFESpotLightElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFETileElement,
        InterfaceId::SvgElement,
        false,
        &[],
        &[],
    ),
    spec(
        InterfaceId::SvgFETurbulenceElement,
        InterfaceId::SvgElement,
        false,
        FETURBULENCE_CONSTS,
        &[],
    ),
];

/// Install all 65 table-driven `SVG*Element` subclasses.
pub(super) fn install(scope: &mut v8::PinScope) {
    for entry in SVG_SUBCLASSES {
        let mut b = InterfaceBuilder::illegal_constructor(scope, entry.id).inherit(entry.parent);
        if entry.has_href {
            b = b.getter("href", svg_get_href);
        }
        if !entry.reflects.is_empty() {
            b = b.reflect_attrs(entry.reflects);
        }
        for &(cname, val) in entry.consts {
            b = b.constant_u32(cname, val);
        }
        match entry.id {
            InterfaceId::SvgAElement => {
                b = b.getter("target", svg_get_target);
            }
            InterfaceId::SvgImageElement => {
                b = b.method_unchecked("decode", svg_img_decode, 0);
            }
            InterfaceId::SvgAnimationElement => {
                b = b
                    .getter("targetElement", svg_anim_target_el)
                    .method("beginElement", svg_noop, 0)
                    .method("beginElementAt", svg_noop, 1)
                    .method("endElement", svg_noop, 0)
                    .method("endElementAt", svg_noop, 1)
                    .method("getCurrentTime", svg_ret_zero_f64, 0)
                    .method("getSimpleDuration", svg_ret_zero_f64, 0)
                    .method("getStartTime", svg_ret_zero_f64, 0);
            }
            InterfaceId::SvgMarkerElement => {
                b = b.method("setOrientToAuto", svg_noop, 0).method(
                    "setOrientToAngle",
                    svg_noop,
                    1,
                );
            }
            InterfaceId::SvgStyleElement => {
                b = b.getter("sheet", svg_ret_null).getter_setter(
                    "disabled",
                    svg_style_get_disabled,
                    svg_style_set_disabled,
                );
            }
            InterfaceId::SvgViewElement => {
                b = b.getter_setter("zoomAndPan", svg_view_get_zoom, svg_view_set_zoom);
            }
            InterfaceId::SvgFEDropShadowElement | InterfaceId::SvgFEGaussianBlurElement => {
                b = b.method("setStdDeviation", svg_noop, 2);
            }
            _ => {}
        }
        b.finish();
    }
}
