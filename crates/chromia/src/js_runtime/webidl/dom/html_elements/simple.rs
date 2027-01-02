//! Compact table-driven registration of simple/structural native `HTML*Element`
//! subclasses (`InterfaceId` `272..=315` excluding rich Link/Style/Script/Dialog/
//! Area/Object which live in sibling modules).
//!
//! Every subclass uses [`InterfaceBuilder::reflect_attrs`] for genuine V8
//! `FunctionTemplate` + `v8::Signature` `[native code]` accessors with zero
//! per-attribute boilerplate and zero `v8::Global` roots.

use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{InterfaceBuilder, ReflectAttr, to_rust_string, v8_str};
use crate::js_runtime::webidl::collections::new_html_collection;
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::node_mutations::set_text;
use crate::js_runtime::webidl::dom::{try_node_id, wrap_node};
use crate::js_runtime::webidl::navigation::current_url;
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

struct SimpleElementSpec {
    id: InterfaceId,
    attrs: &'static [ReflectAttr],
}

const SIMPLE_ELEMENTS: &[SimpleElementSpec] = &[
    SimpleElementSpec {
        id: InterfaceId::HtmlHtmlElement,
        attrs: &[ReflectAttr::str("version")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlHeadElement,
        attrs: &[],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlBodyElement,
        attrs: &[
            ReflectAttr::str("text"),
            ReflectAttr::str("link"),
            ReflectAttr::str_attr("vLink", "vlink"),
            ReflectAttr::str_attr("aLink", "alink"),
            ReflectAttr::str_attr("bgColor", "bgcolor"),
            ReflectAttr::str("background"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlDivElement,
        attrs: &[ReflectAttr::str("align")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlSpanElement,
        attrs: &[],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlParagraphElement,
        attrs: &[ReflectAttr::str("align")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlHeadingElement,
        attrs: &[ReflectAttr::str("align")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlBrElement,
        attrs: &[ReflectAttr::str("clear")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlHrElement,
        attrs: &[
            ReflectAttr::str("align"),
            ReflectAttr::str("color"),
            ReflectAttr::bool_attr("noShade", "noshade"),
            ReflectAttr::str("size"),
            ReflectAttr::str("width"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlPreElement,
        attrs: &[ReflectAttr::long("width", "width", 0)],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlQuoteElement,
        attrs: &[ReflectAttr::url("cite")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlOListElement,
        attrs: &[
            ReflectAttr::bool("reversed"),
            ReflectAttr::long("start", "start", 1),
            ReflectAttr::str("type"),
            ReflectAttr::bool("compact"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlUListElement,
        attrs: &[ReflectAttr::bool("compact"), ReflectAttr::str("type")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlDListElement,
        attrs: &[ReflectAttr::bool("compact")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlLiElement,
        attrs: &[
            ReflectAttr::long("value", "value", 0),
            ReflectAttr::str("type"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlMenuElement,
        attrs: &[ReflectAttr::bool("compact")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlDirectoryElement,
        attrs: &[ReflectAttr::bool("compact")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlDataElement,
        attrs: &[ReflectAttr::str("value")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlTimeElement,
        attrs: &[ReflectAttr::str_attr("dateTime", "datetime")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlModElement,
        attrs: &[
            ReflectAttr::url("cite"),
            ReflectAttr::str_attr("dateTime", "datetime"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlPictureElement,
        attrs: &[],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlSourceElement,
        attrs: &[
            ReflectAttr::url("src"),
            ReflectAttr::str("type"),
            ReflectAttr::str("srcset"),
            ReflectAttr::str("sizes"),
            ReflectAttr::str("media"),
            ReflectAttr::ulong("width", "width", 0),
            ReflectAttr::ulong("height", "height", 0),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlEmbedElement,
        attrs: &[
            ReflectAttr::url("src"),
            ReflectAttr::str("type"),
            ReflectAttr::str("width"),
            ReflectAttr::str("height"),
            ReflectAttr::str("align"),
            ReflectAttr::str("name"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlParamElement,
        attrs: &[
            ReflectAttr::str("name"),
            ReflectAttr::str("value"),
            ReflectAttr::str("type"),
            ReflectAttr::str_attr("valueType", "valuetype"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlFontElement,
        attrs: &[
            ReflectAttr::str("color"),
            ReflectAttr::str("face"),
            ReflectAttr::str("size"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlMarqueeElement,
        attrs: &[
            ReflectAttr::str("behavior"),
            ReflectAttr::str_attr("bgColor", "bgcolor"),
            ReflectAttr::str("direction"),
            ReflectAttr::str("height"),
            ReflectAttr::ulong("hspace", "hspace", 0),
            ReflectAttr::long("loop", "loop", -1),
            ReflectAttr::ulong("scrollAmount", "scrollamount", 6),
            ReflectAttr::ulong("scrollDelay", "scrolldelay", 85),
            ReflectAttr::bool_attr("trueSpeed", "truespeed"),
            ReflectAttr::ulong("vspace", "vspace", 0),
            ReflectAttr::str("width"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlFrameSetElement,
        attrs: &[ReflectAttr::str("cols"), ReflectAttr::str("rows")],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlGeolocationElement,
        attrs: &[],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlSelectedContentElement,
        attrs: &[],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlUnknownElement,
        attrs: &[],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlMetaElement,
        attrs: &[
            ReflectAttr::str("name"),
            ReflectAttr::str_attr("httpEquiv", "http-equiv"),
            ReflectAttr::str("content"),
            ReflectAttr::str("media"),
            ReflectAttr::str("scheme"),
        ],
    },
    SimpleElementSpec {
        id: InterfaceId::HtmlDetailsElement,
        attrs: &[ReflectAttr::bool("open"), ReflectAttr::str("name")],
    },
];

// ---------------------------------------------------------------------------
// Custom callbacks for Base, Title, Track, Map, Frame, FencedFrame
// ---------------------------------------------------------------------------

/// The address in a `<base>` is relative to that of the document, not to what
/// the `<base>` says.
fn base_get_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let here = current_url(scope);
    let href = match with_dom(scope, |dom| get_attr(dom, id, "href")).flatten() {
        Some(written) => here.join(&written).map_or(written, Into::into),
        None => here.into(),
    };
    if let Some(s) = v8_str(scope, &href) {
        rv.set(s.into());
    }
}

fn base_set_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(id) = try_node_id(scope, this.into())
        && let Some(href) = to_rust_string(scope, args.get(0))
    {
        set_attribute_internal(scope, this, id, "href", href);
    }
}

fn title_get_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let text = with_dom(scope, |dom| dom.child_text(NodeId::from_raw(id))).unwrap_or_default();
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}

fn title_set_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_text(scope, id, text);
}

fn track_get_ready_state<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0);
}

fn null_getter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn map_get_areas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ids: Vec<u32> = with_dom(scope, |dom| {
        dom.get_elements_by_tag_name(NodeId::from_raw(id), "area")
            .into_iter()
            .map(NodeId::to_raw)
            .collect()
    })
    .unwrap_or_default();
    let items: Vec<v8::Local<v8::Value>> = ids
        .into_iter()
        .filter_map(|aid| wrap_node(scope, aid).map(Into::into))
        .collect();
    if let Some(coll) = new_html_collection(scope, &items) {
        rv.set(coll.into());
    }
}

fn fenced_can_load_opaque_url<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

/// Register all compact/structural `HTML*Element` subclasses on `WebIdlStore`.
pub(super) fn install(scope: &mut v8::PinScope) {
    for spec in SIMPLE_ELEMENTS {
        InterfaceBuilder::illegal_constructor(scope, spec.id)
            .inherit(InterfaceId::HtmlElement)
            .reflect_attrs(spec.attrs)
            .finish();
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlBaseElement)
        .inherit(InterfaceId::HtmlElement)
        .getter_setter("href", base_get_href, base_set_href)
        .reflect_attrs(&[ReflectAttr::str("target")])
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTitleElement)
        .inherit(InterfaceId::HtmlElement)
        .getter_setter("text", title_get_text, title_set_text)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTrackElement)
        .inherit(InterfaceId::HtmlElement)
        .constant_u32("NONE", 0)
        .constant_u32("LOADING", 1)
        .constant_u32("LOADED", 2)
        .constant_u32("ERROR", 3)
        .reflect_attrs(&[
            ReflectAttr::str("kind"),
            ReflectAttr::url("src"),
            ReflectAttr::str("srclang"),
            ReflectAttr::str("label"),
            ReflectAttr::bool("default"),
        ])
        .getter("readyState", track_get_ready_state)
        .getter("track", null_getter)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlMapElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::str("name")])
        .getter("areas", map_get_areas)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlFrameElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::str("name"),
            ReflectAttr::str("scrolling"),
            ReflectAttr::url("src"),
            ReflectAttr::str_attr("frameBorder", "frameborder"),
            ReflectAttr::url_attr("longDesc", "longdesc"),
            ReflectAttr::bool_attr("noResize", "noresize"),
            ReflectAttr::str_attr("marginHeight", "marginheight"),
            ReflectAttr::str_attr("marginWidth", "marginwidth"),
        ])
        .getter("contentDocument", null_getter)
        .getter("contentWindow", null_getter)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlFencedFrameElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::str("width"),
            ReflectAttr::str("height"),
            ReflectAttr::str("allow"),
        ])
        .static_method("canLoadOpaqueURL", fenced_can_load_opaque_url, 0)
        .finish();
}
