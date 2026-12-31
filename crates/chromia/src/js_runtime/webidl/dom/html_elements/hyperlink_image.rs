//! Native V8 WHATWG `HTMLAnchorElement` (`316`), `HTMLAreaElement` (`298`),
//! `HTMLImageElement` (`317`), and the named `Image(width?, height?)`
//! constructor.
//!
//! Implements full WHATWG `HTMLHyperlinkElementUtils` URL decomposition
//! (`href`, `origin`, `protocol`, `username`, `password`, `host`, `hostname`,
//! `port`, `pathname`, `search`, `hash`, `toString`) shared cleanly between
//! `<a>` and `<area>`.

use crate::dom::NodeId;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::builder::reflect::{parse_html_u32, resolve_reflected_url};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, define_on_global, make_resolved_promise, require_construct_call,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, get_attr, mark_layout_dirty, with_dom, with_dom_mut,
};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::html_element::computed_bounding_rect;
use crate::js_runtime::webidl::dom::{DomNodeState, try_node_id, wrap_node};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

// ---------------------------------------------------------------------------
// Shared WHATWG HTMLHyperlinkElementUtils (`<a>` & `<area>`)
// ---------------------------------------------------------------------------

fn parsed_link_url(scope: &mut v8::PinScope, id: u32) -> Option<url::Url> {
    let raw = with_dom(scope, |dom| get_attr(dom, id, "href")).flatten()?;
    let resolved = resolve_reflected_url(scope, &raw);
    if resolved.is_empty() {
        return None;
    }
    url::Url::parse(&resolved).ok()
}

fn link_get_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let raw = with_dom(scope, |dom| get_attr(dom, id, "href"))
        .flatten()
        .unwrap_or_default();
    let resolved = resolve_reflected_url(scope, &raw);
    if let Some(s) = v8_str(scope, &resolved) {
        rv.set(s.into());
    }
}

fn link_set_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_attribute_internal(scope, this, id, "href", val);
}

fn link_get_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_get_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .map(|u| format!("{}:", u.scheme()))
        .unwrap_or_else(|| ":".to_string());
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    let scheme = val.split(':').next().unwrap_or("");
    if u.set_scheme(scheme).is_ok() {
        set_attribute_internal(scope, this, id, "href", u.into());
    }
}

fn link_get_username<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .map(|u| u.username().to_string())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_username<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    if u.set_username(&val).is_ok() {
        set_attribute_internal(scope, this, id, "href", u.into());
    }
}

fn link_get_password<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .and_then(|u| u.password().map(ToString::to_string))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_password<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    let pw = if val.is_empty() {
        None
    } else {
        Some(val.as_str())
    };
    if u.set_password(pw).is_ok() {
        set_attribute_internal(scope, this, id, "href", u.into());
    }
}

fn link_get_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .map(|u| match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    if u.cannot_be_a_base() {
        return;
    }
    let prefix = val.split(['/', '?', '#']).next().unwrap_or("");
    if prefix.is_empty() {
        return;
    }
    let (host_part, port_part) = match prefix.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => match p.parse::<u16>() {
            Ok(port) => (h, Some(port)),
            Err(_) if p.is_empty() => (h, None),
            Err(_) => (prefix, None),
        },
        _ => (prefix, None),
    };
    if u.set_host(Some(host_part)).is_ok() {
        if let Some(port) = port_part {
            let _ = u.set_port(Some(port));
        }
        set_attribute_internal(scope, this, id, "href", u.into());
    }
}

fn link_get_hostname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .and_then(|u| u.host_str().map(ToString::to_string))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_hostname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    if u.set_host(Some(&val)).is_ok() {
        set_attribute_internal(scope, this, id, "href", u.into());
    }
}

fn link_get_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .and_then(|u| u.port().map(|p| p.to_string()))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    let port = if val.is_empty() {
        None
    } else if let Ok(p) = val.parse::<u16>() {
        Some(p)
    } else {
        return;
    };
    if u.set_port(port).is_ok() {
        set_attribute_internal(scope, this, id, "href", u.into());
    }
}

fn link_get_pathname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .map(|u| u.path().to_string())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_pathname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    u.set_path(&val);
    set_attribute_internal(scope, this, id, "href", u.into());
}

fn link_get_search<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .and_then(|u| u.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_search<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    let q = val.strip_prefix('?').unwrap_or(&val);
    u.set_query(if q.is_empty() { None } else { Some(q) });
    set_attribute_internal(scope, this, id, "href", u.into());
}

fn link_get_hash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let out = parsed_link_url(scope, id)
        .and_then(|u| {
            u.fragment()
                .filter(|f| !f.is_empty())
                .map(|f| format!("#{f}"))
        })
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn link_set_hash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mut u) = parsed_link_url(scope, id) else {
        return;
    };
    let f = val.strip_prefix('#').unwrap_or(&val);
    u.set_fragment(if f.is_empty() { None } else { Some(f) });
    set_attribute_internal(scope, this, id, "href", u.into());
}

fn anchor_get_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let txt = with_dom(scope, |dom| dom.text_content(NodeId::from_raw(id))).unwrap_or_default();
    if let Some(s) = v8_str(scope, &txt) {
        rv.set(s.into());
    }
}

fn anchor_set_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(txt) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let _ = with_dom_mut(scope, |dom| {
        let nid = NodeId::from_raw(id);
        for c in dom.children(nid) {
            dom.detach(c);
        }
        if !txt.is_empty() {
            let t = dom.create_text(txt);
            dom.append_child(nid, t);
        }
    });
    mark_layout_dirty(scope);
}

fn attach_hyperlink_utils<'s, 'p, 'i>(
    b: InterfaceBuilder<'s, 'p, 'i>,
) -> InterfaceBuilder<'s, 'p, 'i> {
    b.getter_setter("href", link_get_href, link_set_href)
        .getter("origin", link_get_origin)
        .getter_setter("protocol", link_get_protocol, link_set_protocol)
        .getter_setter("username", link_get_username, link_set_username)
        .getter_setter("password", link_get_password, link_set_password)
        .getter_setter("host", link_get_host, link_set_host)
        .getter_setter("hostname", link_get_hostname, link_set_hostname)
        .getter_setter("port", link_get_port, link_set_port)
        .getter_setter("pathname", link_get_pathname, link_set_pathname)
        .getter_setter("search", link_get_search, link_set_search)
        .getter_setter("hash", link_get_hash, link_set_hash)
        .method("toString", link_get_href, 0)
}

// ---------------------------------------------------------------------------
// HTMLImageElement & Named Constructor `Image(width?, height?)`
// ---------------------------------------------------------------------------

fn img_dim_from_attr(scope: &v8::PinScope, id: u32, attr: &str) -> u32 {
    with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .as_deref()
        .and_then(parse_html_u32)
        .unwrap_or(0)
}

fn img_get_natural_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let w = super::image_load::natural_width_override(scope, this)
        .unwrap_or_else(|| img_dim_from_attr(scope, id, "width"));
    rv.set_uint32(w);
}

fn img_get_natural_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let h = super::image_load::natural_height_override(scope, this)
        .unwrap_or_else(|| img_dim_from_attr(scope, id, "height"));
    rv.set_uint32(h);
}

fn img_get_complete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if try_node_id(scope, this.into()).is_none() {
        return;
    }
    let complete = super::image_load::complete_override(scope, this).unwrap_or(true);
    rv.set_bool(complete);
}

fn img_get_current_src<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let raw = with_dom(scope, |dom| get_attr(dom, id, "src"))
        .flatten()
        .unwrap_or_default();
    let resolved = resolve_reflected_url(scope, &raw);
    if let Some(s) = v8_str(scope, &resolved) {
        rv.set(s.into());
    }
}

fn img_get_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let r = computed_bounding_rect(scope, id);
    rv.set_int32(r.x.round() as i32);
}

fn img_get_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let r = computed_bounding_rect(scope, id);
    rv.set_int32(r.y.round() as i32);
}

fn img_decode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if try_node_id(scope, this.into()).is_none() {
        return;
    }
    if super::image_load::is_failed(scope, this) {
        let exc = WebIdlStore::get_constructor(scope, InterfaceId::DomException)
            .and_then(|ctor| {
                let msg = v8_str(scope, "The source image cannot be decoded.")?;
                let name = v8_str(scope, "EncodingError")?;
                ctor.new_instance(scope, &[msg.into(), name.into()])
                    .map(Into::into)
            })
            .or_else(|| {
                v8_str(scope, "The source image cannot be decoded.")
                    .map(|m| v8::Exception::error(scope, m))
            });
        if let Some(exc) = exc
            && let Some(p) = crate::js_runtime::webidl::builder::make_rejected_promise(scope, exc)
        {
            rv.set(p.into());
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn image_named_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Image") {
        return;
    }
    let width = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(w) = args.get(0).uint32_value(scope) else {
            return;
        };
        Some(w)
    } else {
        None
    };
    let height = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(h) = args.get(1).uint32_value(scope) else {
            return;
        };
        Some(h)
    } else {
        None
    };
    let Some(el_id) = with_dom_mut(scope, |dom| {
        dom.create_element(QualName::with_ns(HTML_NS, "img"), Vec::new())
            .to_raw()
    }) else {
        return;
    };
    let el = if let Some(obj) = WebIdlStore::new_instance(
        scope,
        InterfaceId::HtmlImageElement,
        DomNodeState { node_id: el_id },
    ) {
        crate::js_runtime::webidl::dom::wrapper::cache_wrapper(scope, el_id, obj);
        obj
    } else if let Some(obj) = wrap_node(scope, el_id) {
        obj
    } else {
        return;
    };
    if let Some(w) = width {
        set_attribute_internal(scope, el, el_id, "width", w.to_string());
    }
    if let Some(h) = height {
        set_attribute_internal(scope, el, el_id, "height", h.to_string());
    }
    rv.set(el.into());
}

/// Install the named `Image` constructor in the current Window context
/// (`Image.prototype === HTMLImageElement.prototype`, `Image !== HTMLImageElement`).
pub(super) fn install_image_named_ctor(scope: &mut v8::PinScope) {
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::HtmlImageElement) else {
        return;
    };
    let Some(ctor) = v8::Function::builder(image_named_ctor)
        .length(0)
        .build(scope)
    else {
        return;
    };
    if let Some(name) = v8_str(scope, "Image") {
        ctor.set_name(name);
    }
    if let Some(pk) = v8_str(scope, "prototype") {
        let _ = ctor.define_own_property(
            scope,
            pk.into(),
            proto.into(),
            v8::PropertyAttribute::READ_ONLY
                | v8::PropertyAttribute::DONT_ENUM
                | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    define_on_global(scope, "Image", ctor.into());
}

/// Register native `HTMLAnchorElement`, `HTMLAreaElement`, `HTMLImageElement`,
/// and the `Image` named constructor context hook.
pub(super) fn install(scope: &mut v8::PinScope) {
    let anchor = InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlAnchorElement)
        .inherit(InterfaceId::HtmlElement);
    attach_hyperlink_utils(anchor)
        .reflect_attrs(&[
            ReflectAttr::str("target"),
            ReflectAttr::str("download"),
            ReflectAttr::str("ping"),
            ReflectAttr::str("rel"),
            ReflectAttr::token_list("relList", "rel"),
            ReflectAttr::str("hreflang"),
            ReflectAttr::str("type"),
            ReflectAttr::str_attr("referrerPolicy", "referrerpolicy"),
            ReflectAttr::str("coords"),
            ReflectAttr::str("charset"),
            ReflectAttr::str("name"),
            ReflectAttr::str("rev"),
            ReflectAttr::str("shape"),
        ])
        .getter_setter("text", anchor_get_text, anchor_set_text)
        .finish();

    let area = InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlAreaElement)
        .inherit(InterfaceId::HtmlElement);
    attach_hyperlink_utils(area)
        .reflect_attrs(&[
            ReflectAttr::str("alt"),
            ReflectAttr::str("coords"),
            ReflectAttr::str("shape"),
            ReflectAttr::str("target"),
            ReflectAttr::str("download"),
            ReflectAttr::str("ping"),
            ReflectAttr::str("rel"),
            ReflectAttr::token_list("relList", "rel"),
            ReflectAttr::str_attr("referrerPolicy", "referrerpolicy"),
            ReflectAttr::bool_attr("noHref", "nohref"),
        ])
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlImageElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::str("alt"),
            ReflectAttr::url("src"),
            ReflectAttr::str("srcset"),
            ReflectAttr::str("sizes"),
            ReflectAttr::nullable_str("crossOrigin", "crossorigin"),
            ReflectAttr::str_attr("useMap", "usemap"),
            ReflectAttr::bool_attr("isMap", "ismap"),
            ReflectAttr::ulong("width", "width", 0),
            ReflectAttr::ulong("height", "height", 0),
            ReflectAttr::str_attr("referrerPolicy", "referrerpolicy"),
            ReflectAttr::str("decoding"),
            ReflectAttr::str("loading"),
            ReflectAttr::str_attr("fetchPriority", "fetchpriority"),
            ReflectAttr::str("name"),
            ReflectAttr::url("lowsrc"),
            ReflectAttr::str("align"),
            ReflectAttr::ulong("hspace", "hspace", 0),
            ReflectAttr::ulong("vspace", "vspace", 0),
            ReflectAttr::url_attr("longDesc", "longdesc"),
            ReflectAttr::str("border"),
        ])
        .getter("naturalWidth", img_get_natural_width)
        .getter("naturalHeight", img_get_natural_height)
        .getter("complete", img_get_complete)
        .getter("currentSrc", img_get_current_src)
        .getter("x", img_get_x)
        .getter("y", img_get_y)
        .method("decode", img_decode, 0)
        .finish();

    super::image_load::install(scope);
    install_image_named_ctor(scope);
    WebIdlStore::register_context_hook(scope, install_image_named_ctor);
}
