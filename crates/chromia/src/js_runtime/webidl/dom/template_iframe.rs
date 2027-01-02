//! Native V8 WHATWG `HTMLTemplateElement` and `HTMLIFrameElement` interfaces
//! (Wave 3B, `[Exposed=Window]`).
//!
//! - `HTMLTemplateElement`: `[SameObject]` `.content` (`DocumentFragment`) backed
//!   by `Dom::template_content` + `PRIV_TEMPLATE_CONTENT`, and reflected
//!   declarative shadow-root attrs.
//! - `HTMLIFrameElement`: reflected attributes + `[SameObject]` `sandbox`
//!   (`DOMTokenList`) + `contentWindow`/`contentDocument`/`srcdoc` delegated cleanly
//!   to `dom_hooks` so child iframe realms, `window[N]`, and `srcdoc` stay 100% intact.

use super::arena_ops::{get_attr, has_attr, with_dom};
use super::html_element::{remove_reflected_attr, set_reflected_attr};
use super::iframe_realm;
use super::wrapper::{
    PRIV_TEMPLATE_CONTENT, get_or_create_template_content_id, try_node_id, wrap_node,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, set_private, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

// ---------------------------------------------------------------------------
// HTMLTemplateElement
// ---------------------------------------------------------------------------

fn require_tpl_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::HtmlTemplateElement) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

fn tpl_get_content<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_tpl_id(scope, this) else {
        return;
    };
    let content = get_or_create_template_content_id(scope, id);
    let Some(content) = content.and_then(|content| wrap_node(scope, content)) else {
        return;
    };
    // The template keeps the object alive, with what scripts add to it.
    set_private(scope, this, PRIV_TEMPLATE_CONTENT, content.into());
    rv.set(content.into());
}

fn tpl_get_shadow_root_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_tpl_id(scope, args.this()) else {
        return;
    };
    let raw = with_dom(scope, |dom| get_attr(dom, id, "shadowrootmode"))
        .flatten()
        .unwrap_or_default();
    let norm = match raw.to_ascii_lowercase().as_str() {
        "open" => "open",
        "closed" => "closed",
        _ => "",
    };
    if let Some(s) = v8_str(scope, norm) {
        rv.set(s.into());
    }
}

fn tpl_set_shadow_root_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_tpl_id(scope, this) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_reflected_attr(scope, this, id, "shadowrootmode", val);
}

fn tpl_get_bool_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    attr: &str,
) {
    let Some(id) = require_tpl_id(scope, args.this()) else {
        return;
    };
    let present = with_dom(scope, |dom| has_attr(dom, id, attr)).unwrap_or(false);
    rv.set_bool(present);
}

fn tpl_set_bool_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    attr: &str,
) {
    let this = args.this();
    let Some(id) = require_tpl_id(scope, this) else {
        return;
    };
    if args.get(0).boolean_value(scope) {
        set_reflected_attr(scope, this, id, attr, String::new());
    } else {
        remove_reflected_attr(scope, this, id, attr);
    }
}

fn tpl_get_sr_delegates<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tpl_get_bool_attr(s, a, rv, "shadowrootdelegatesfocus");
}
fn tpl_set_sr_delegates<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    tpl_set_bool_attr(s, a, "shadowrootdelegatesfocus");
}
fn tpl_get_sr_clonable<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tpl_get_bool_attr(s, a, rv, "shadowrootclonable");
}
fn tpl_set_sr_clonable<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    tpl_set_bool_attr(s, a, "shadowrootclonable");
}
fn tpl_get_sr_serializable<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tpl_get_bool_attr(s, a, rv, "shadowrootserializable");
}
fn tpl_set_sr_serializable<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    tpl_set_bool_attr(s, a, "shadowrootserializable");
}

// ---------------------------------------------------------------------------
// HTMLIFrameElement
// ---------------------------------------------------------------------------

fn require_iframe_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::HtmlIFrameElement) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

fn iframe_get_content_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_iframe_id(scope, this).is_none() {
        return;
    }
    match iframe_realm::get_iframe_content_window(scope, this) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn iframe_get_content_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_iframe_id(scope, this).is_none() {
        return;
    }
    match iframe_realm::get_iframe_content_document(scope, this) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn iframe_get_srcdoc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_iframe_id(scope, this).is_none() {
        return;
    }
    let val = iframe_realm::get_iframe_srcdoc(scope, this);
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn iframe_set_srcdoc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_iframe_id(scope, this) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_reflected_attr(scope, this, id, "srcdoc", val.clone());
    iframe_realm::on_iframe_srcdoc_set(scope, this, &val);
}

/// Install native `HTMLTemplateElement` and `HTMLIFrameElement`
/// (`HTMLElement` subclasses).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTemplateElement)
        .inherit(InterfaceId::HtmlElement)
        .getter("content", tpl_get_content)
        .getter_setter(
            "shadowRootMode",
            tpl_get_shadow_root_mode,
            tpl_set_shadow_root_mode,
        )
        .getter_setter(
            "shadowRootDelegatesFocus",
            tpl_get_sr_delegates,
            tpl_set_sr_delegates,
        )
        .getter_setter(
            "shadowRootClonable",
            tpl_get_sr_clonable,
            tpl_set_sr_clonable,
        )
        .getter_setter(
            "shadowRootSerializable",
            tpl_get_sr_serializable,
            tpl_set_sr_serializable,
        )
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlIFrameElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::url("src")])
        .getter_setter("srcdoc", iframe_get_srcdoc, iframe_set_srcdoc)
        .reflect_attrs(&[
            ReflectAttr::str("name"),
            ReflectAttr::token_list("sandbox", "sandbox"),
            ReflectAttr::bool_attr("allowFullscreen", "allowfullscreen"),
            ReflectAttr::str("width"),
            ReflectAttr::str("height"),
        ])
        .getter("contentDocument", iframe_get_content_document)
        .getter("contentWindow", iframe_get_content_window)
        .reflect_attrs(&[
            ReflectAttr::str_attr("referrerPolicy", "referrerpolicy"),
            ReflectAttr::str("csp"),
            ReflectAttr::str("allow"),
            ReflectAttr::str("loading"),
            ReflectAttr::str("align"),
            ReflectAttr::str("scrolling"),
            ReflectAttr::str_attr("frameBorder", "frameborder"),
            ReflectAttr::url_attr("longDesc", "longdesc"),
            ReflectAttr::str_attr("marginHeight", "marginheight"),
            ReflectAttr::str_attr("marginWidth", "marginwidth"),
            ReflectAttr::bool("credentialless"),
        ])
        .method("getSVGDocument", iframe_get_content_document, 0)
        .finish();
}
