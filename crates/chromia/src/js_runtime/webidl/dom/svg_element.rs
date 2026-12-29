//! Native V8 W3C `SVGElement` (`Element` subclass) and `SVGAnimatedString`
//! (`354`, `[Exposed=Window]`).
//!
//! In Wave 8, `SVGElement` is slimmed to its Chrome-148-exact surface
//! (`ownerSVGElement`, `viewportElement`, `className` returning `[SameObject]`
//! native `SVGAnimatedString`, `dataset`, `style`, `tabIndex`, `nonce`,
//! `autofocus`, `focus`, `blur`), while `getBBox`/`getCTM`/`getScreenCTM` live
//! on `SVGGraphicsElement` (`355`) and text metrics live on
//! `SVGTextContentElement` (`373`).

use super::arena_ops::{get_attr, with_dom};
use super::html_element::{
    blur_element_common, focus_element_common, get_or_create_inline_style, set_inline_style_val,
    set_reflected_attr,
};
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
    ReflectAttr,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_SVG_CLASSNAME: &str = "__bo_svg_classname__";
const PRIV_ANIM_STR_OWNER: &str = "__bo_svg_anim_str_owner__";

struct SvgAnimatedStringState {
    attr_name: &'static str,
    fallback_attr: Option<&'static str>,
}

/// Brand-check `this` against `iface` and return its arena `NodeId`.
pub(super) fn require_svg_iface_id(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    iface: InterfaceId,
) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), iface) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

// ---------------------------------------------------------------------------
// Native `SVGAnimatedString` (`InterfaceId::SvgAnimatedString`, 354)
// ---------------------------------------------------------------------------

fn anim_str_owner_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    let owner_val = get_private(scope, this, PRIV_ANIM_STR_OWNER)?;
    let owner_obj = v8::Local::<v8::Object>::try_from(owner_val).ok()?;
    try_node_id(scope, owner_obj.into())
}

fn anim_str_read_value(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<String> {
    let (attr_name, fallback_attr) = WebIdlStore::with_state::<SvgAnimatedStringState, _>(
        scope,
        this.into(),
        InterfaceId::SvgAnimatedString,
        |s| (s.attr_name, s.fallback_attr),
    )?;
    let Some(id) = anim_str_owner_id(scope, this) else {
        return Some(String::new());
    };
    let val = with_dom(scope, |dom| {
        get_attr(dom, id, attr_name).or_else(|| fallback_attr.and_then(|fb| get_attr(dom, id, fb)))
    })
    .flatten()
    .unwrap_or_default();
    Some(val)
}

fn anim_str_get_base<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(val) = anim_str_read_value(scope, args.this()) else {
        return;
    };
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn anim_str_set_base<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(attr_name) = WebIdlStore::with_state::<SvgAnimatedStringState, _>(
        scope,
        this.into(),
        InterfaceId::SvgAnimatedString,
        |s| s.attr_name,
    ) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(owner_val) = get_private(scope, this, PRIV_ANIM_STR_OWNER) else {
        return;
    };
    let Ok(owner_el) = v8::Local::<v8::Object>::try_from(owner_val) else {
        return;
    };
    let Some(id) = try_node_id(scope, owner_el.into()) else {
        return;
    };
    set_reflected_attr(scope, owner_el, id, attr_name, val);
}

/// Get or lazily create a `[SameObject]` native `SVGAnimatedString` bound to
/// `owner_el` via a cycle-free `v8::Private` edge (zero `v8::Global`).
pub(crate) fn get_or_create_animated_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_el: v8::Local<'s, v8::Object>,
    priv_key: &str,
    attr_name: &'static str,
    fallback_attr: Option<&'static str>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, owner_el, priv_key) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::SvgAnimatedString) {
                return Some(obj);
            }
        }
    }
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::SvgAnimatedString,
        SvgAnimatedStringState {
            attr_name,
            fallback_attr,
        },
    )?;
    set_private(scope, obj, PRIV_ANIM_STR_OWNER, owner_el.into());
    set_private(scope, owner_el, priv_key, obj.into());
    Some(obj)
}

/// Register native `SVGAnimatedString` (`354`, illegal ctor).
pub(crate) fn install_animated_string(scope: &mut v8::PinScope) {
    if WebIdlStore::get_template(scope, InterfaceId::SvgAnimatedString).is_some() {
        return;
    }
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgAnimatedString)
        .getter_setter("baseVal", anim_str_get_base, anim_str_set_base)
        .getter("animVal", anim_str_get_base)
        .finish();
}

// ---------------------------------------------------------------------------
// `SVGElement` callbacks
// ---------------------------------------------------------------------------

fn svg_get_owner_svg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgElement) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
                if el.name.local.eq_ignore_ascii_case("svg") {
                    return Some(nid.to_raw());
                }
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        None
    })
    .flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svg_get_viewport<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgElement) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
                let t = el.name.local.to_ascii_lowercase();
                if matches!(t.as_str(), "svg" | "symbol" | "image" | "foreignobject") {
                    return Some(nid.to_raw());
                }
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        None
    })
    .flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn svg_get_class_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_svg_iface_id(scope, this, InterfaceId::SvgElement).is_none() {
        return;
    }
    if let Some(obj) = get_or_create_animated_string(scope, this, PRIV_SVG_CLASSNAME, "class", None)
    {
        rv.set(obj.into());
    }
}

fn svg_get_dataset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_svg_iface_id(scope, this, InterfaceId::SvgElement).is_none() {
        return;
    }
    if let Some(ds) = super::dataset::get_or_create_dataset(scope, this) {
        rv.set(ds.into());
    }
}

fn svg_get_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_iface_id(scope, this, InterfaceId::SvgElement) else {
        return;
    };
    if let Some(st) = get_or_create_inline_style(scope, this, id) {
        rv.set(st.into());
    }
}

fn svg_set_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_iface_id(scope, this, InterfaceId::SvgElement) else {
        return;
    };
    set_inline_style_val(scope, this, id, args.get(0));
}

fn svg_get_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_svg_iface_id(scope, args.this(), InterfaceId::SvgElement) else {
        return;
    };
    let n = with_dom(scope, |dom| {
        get_attr(dom, id, "tabindex")
            .and_then(|raw| raw.trim().parse::<i32>().ok())
            .unwrap_or(-1)
    })
    .unwrap_or(-1);
    rv.set_int32(n);
}

fn svg_set_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_iface_id(scope, this, InterfaceId::SvgElement) else {
        return;
    };
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    set_reflected_attr(scope, this, id, "tabindex", n.to_string());
}

fn svg_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_iface_id(scope, this, InterfaceId::SvgElement) else {
        return;
    };
    focus_element_common(scope, this, id);
}

fn svg_blur<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_svg_iface_id(scope, this, InterfaceId::SvgElement) else {
        return;
    };
    blur_element_common(scope, this, id);
}

const SVG_ELEMENT_REFLECTS: &[ReflectAttr] =
    &[ReflectAttr::str("nonce"), ReflectAttr::bool("autofocus")];

/// Install native `SVGElement` (`Element` subclass) with its Chrome-148-exact
/// surface (`SVGAnimatedString` is registered alongside Wave 8 `svg_elements`).
pub(super) fn install(scope: &mut v8::PinScope) {
    install_animated_string(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SvgElement)
        .inherit(InterfaceId::Element)
        .getter("ownerSVGElement", svg_get_owner_svg)
        .getter("viewportElement", svg_get_viewport)
        .getter("className", svg_get_class_name)
        .getter("dataset", svg_get_dataset)
        .getter_setter("style", svg_get_style, svg_set_style)
        .getter_setter("tabIndex", svg_get_tab_index, svg_set_tab_index)
        .reflect_attrs(SVG_ELEMENT_REFLECTS)
        .method("focus", svg_focus, 0)
        .method("blur", svg_blur, 0)
        .finish();
}
