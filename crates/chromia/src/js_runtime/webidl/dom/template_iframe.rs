//! Native V8 WHATWG `HTMLTemplateElement` and `HTMLIFrameElement` interfaces
//! (Wave 3B, `[Exposed=Window]`).
//!
//! - `HTMLTemplateElement`: `[SameObject]` `.content` (`DocumentFragment`) backed
//!   by `DomWrapperCache.template_contents` + `PRIV_TEMPLATE_CONTENT`, `.innerHTML`
//!   parsing/serializing `.content`, and reflected declarative shadow-root attrs.
//! - `HTMLIFrameElement`: reflected attributes + `[SameObject]` `sandbox`
//!   (`DOMTokenList`) + `contentWindow`/`contentDocument`/`srcdoc` delegated cleanly
//!   to `dom_hooks` so child iframe realms, `window[N]`, and `srcdoc` stay 100% intact.

use super::arena_ops::{get_attr, has_attr, replace_children_with_html, with_dom, with_dom_mut};
use super::html_element::{remove_reflected_attr, set_reflected_attr};
use super::wrapper::{
    call_hook_iframe_content_document, call_hook_iframe_content_window,
    call_hook_iframe_get_srcdoc, call_hook_iframe_set_srcdoc, get_or_create_template_content_id,
    try_node_id, wrap_node, PRIV_TEMPLATE_CONTENT,
};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::collections::new_dom_token_list;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_IFRAME_SANDBOX: &str = "__bo_iframe_sandbox__";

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

fn get_or_create_template_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tpl_obj: v8::Local<'s, v8::Object>,
    tpl_id: u32,
) -> Option<(u32, v8::Local<'s, v8::Object>)> {
    let frag_id = get_or_create_template_content_id(scope, tpl_id)?;
    if let Some(existing) = get_private(scope, tpl_obj, PRIV_TEMPLATE_CONTENT) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if try_node_id(scope, obj.into()) == Some(frag_id) {
                return Some((frag_id, obj));
            }
        }
    }
    let frag_obj = wrap_node(scope, frag_id)?;
    set_private(scope, tpl_obj, PRIV_TEMPLATE_CONTENT, frag_obj.into());
    Some((frag_id, frag_obj))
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
    if let Some((_, frag)) = get_or_create_template_fragment(scope, this, id) {
        rv.set(frag.into());
    }
}

fn tpl_get_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_tpl_id(scope, this) else {
        return;
    };
    let Some((frag_id, _)) = get_or_create_template_fragment(scope, this, id) else {
        return;
    };
    let html = with_dom(scope, |dom| {
        dom.serialize_inner_html(NodeId::from_raw(frag_id))
    })
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &html) {
        rv.set(s.into());
    }
}

fn tpl_set_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_tpl_id(scope, this) else {
        return;
    };
    let Some(html) = super::node::legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    let Some((frag_id, _)) = get_or_create_template_fragment(scope, this, id) else {
        return;
    };
    let _ = with_dom_mut(scope, |dom| {
        replace_children_with_html(dom, frag_id, &html);
    });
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

fn iframe_get_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    attr: &str,
) {
    let Some(id) = require_iframe_id(scope, args.this()) else {
        return;
    };
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn iframe_set_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    attr: &str,
) {
    let this = args.this();
    let Some(id) = require_iframe_id(scope, this) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_reflected_attr(scope, this, id, attr, val);
}

fn iframe_get_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    attr: &str,
) {
    let Some(id) = require_iframe_id(scope, args.this()) else {
        return;
    };
    let present = with_dom(scope, |dom| has_attr(dom, id, attr)).unwrap_or(false);
    rv.set_bool(present);
}

fn iframe_set_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    attr: &str,
) {
    let this = args.this();
    let Some(id) = require_iframe_id(scope, this) else {
        return;
    };
    if args.get(0).boolean_value(scope) {
        set_reflected_attr(scope, this, id, attr, String::new());
    } else {
        remove_reflected_attr(scope, this, id, attr);
    }
}

fn iframe_get_src<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "src");
}
fn iframe_set_src<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "src");
}
fn iframe_get_name<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "name");
}
fn iframe_set_name<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "name");
}
fn iframe_get_allow<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "allow");
}
fn iframe_set_allow<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "allow");
}
fn iframe_get_width<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "width");
}
fn iframe_set_width<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "width");
}
fn iframe_get_height<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "height");
}
fn iframe_set_height<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "height");
}
fn iframe_get_referrer_policy<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "referrerpolicy");
}
fn iframe_set_referrer_policy<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "referrerpolicy");
}
fn iframe_get_loading<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "loading");
}
fn iframe_set_loading<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "loading");
}
fn iframe_get_csp<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "csp");
}
fn iframe_set_csp<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "csp");
}
fn iframe_get_align<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "align");
}
fn iframe_set_align<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "align");
}
fn iframe_get_scrolling<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "scrolling");
}
fn iframe_set_scrolling<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "scrolling");
}
fn iframe_get_frame_border<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "frameborder");
}
fn iframe_set_frame_border<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "frameborder");
}
fn iframe_get_long_desc<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "longdesc");
}
fn iframe_set_long_desc<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "longdesc");
}
fn iframe_get_margin_height<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "marginheight");
}
fn iframe_set_margin_height<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "marginheight");
}
fn iframe_get_margin_width<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_str(s, a, rv, "marginwidth");
}
fn iframe_set_margin_width<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "marginwidth");
}
fn iframe_get_allow_fullscreen<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_bool(s, a, rv, "allowfullscreen");
}
fn iframe_set_allow_fullscreen<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_bool(s, a, "allowfullscreen");
}
fn iframe_get_credentialless<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iframe_get_bool(s, a, rv, "credentialless");
}
fn iframe_set_credentialless<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_bool(s, a, "credentialless");
}

fn iframe_get_sandbox<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_iframe_id(scope, this) else {
        return;
    };
    if let Some(existing) = get_private(scope, this, PRIV_IFRAME_SANDBOX) {
        if !existing.is_undefined() {
            rv.set(existing);
            return;
        }
    }
    if let Some(list) = new_dom_token_list(scope, id, "sandbox") {
        set_private(scope, this, PRIV_IFRAME_SANDBOX, list.into());
        rv.set(list.into());
    }
}

fn iframe_set_sandbox<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    iframe_set_str(s, a, "sandbox");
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
    match call_hook_iframe_content_window(scope, this.into()) {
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
    match call_hook_iframe_content_document(scope, this.into()) {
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
    let Some(id) = require_iframe_id(scope, this) else {
        return;
    };
    let val = call_hook_iframe_get_srcdoc(scope, this.into())
        .or_else(|| with_dom(scope, |dom| get_attr(dom, id, "srcdoc")).flatten())
        .unwrap_or_default();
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
    if let Some(s) = v8_str(scope, &val) {
        call_hook_iframe_set_srcdoc(scope, this.into(), s.into());
    }
}

/// Install native `HTMLTemplateElement` and `HTMLIFrameElement`
/// (`HTMLElement` subclasses).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTemplateElement)
        .inherit(InterfaceId::HtmlElement)
        .getter("content", tpl_get_content)
        .getter_setter("innerHTML", tpl_get_inner_html, tpl_set_inner_html)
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
        .getter_setter("src", iframe_get_src, iframe_set_src)
        .getter_setter("srcdoc", iframe_get_srcdoc, iframe_set_srcdoc)
        .getter_setter("name", iframe_get_name, iframe_set_name)
        .getter_setter("sandbox", iframe_get_sandbox, iframe_set_sandbox)
        .getter_setter(
            "allowFullscreen",
            iframe_get_allow_fullscreen,
            iframe_set_allow_fullscreen,
        )
        .getter_setter("width", iframe_get_width, iframe_set_width)
        .getter_setter("height", iframe_get_height, iframe_set_height)
        .getter("contentDocument", iframe_get_content_document)
        .getter("contentWindow", iframe_get_content_window)
        .getter_setter(
            "referrerPolicy",
            iframe_get_referrer_policy,
            iframe_set_referrer_policy,
        )
        .getter_setter("csp", iframe_get_csp, iframe_set_csp)
        .getter_setter("allow", iframe_get_allow, iframe_set_allow)
        .getter_setter("loading", iframe_get_loading, iframe_set_loading)
        .getter_setter("align", iframe_get_align, iframe_set_align)
        .getter_setter("scrolling", iframe_get_scrolling, iframe_set_scrolling)
        .getter_setter(
            "frameBorder",
            iframe_get_frame_border,
            iframe_set_frame_border,
        )
        .getter_setter("longDesc", iframe_get_long_desc, iframe_set_long_desc)
        .getter_setter(
            "marginHeight",
            iframe_get_margin_height,
            iframe_set_margin_height,
        )
        .getter_setter(
            "marginWidth",
            iframe_get_margin_width,
            iframe_set_margin_width,
        )
        .getter_setter(
            "credentialless",
            iframe_get_credentialless,
            iframe_set_credentialless,
        )
        .method("getSVGDocument", iframe_get_content_document, 0)
        .finish();
}
