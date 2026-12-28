//! Native V8 WHATWG `HTMLElement` interface (Wave 3B, `[Exposed=Window]`).
//!
//! Inherits `Element`, provides reflected HTML attributes, native WHATWG
//! `innerText`/`outerText`, `[SameObject]` `style` (`CSSStyleDeclaration`) and
//! `dataset` (`DOMStringMap`), Taffy-backed `offset*` layout metrics, and
//! `focus()`/`blur()`/`click()`.

mod inner_text;

use super::arena_ops::{get_attr, has_attr, is_connected, with_dom};
use super::element_attrs::{remove_attribute_internal, set_attribute_internal};
use super::wrapper::{try_node_id, wrap_node, DomWrapperCache};
use crate::dom::NodeId;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::cssom::{new_inline_style, set_style_css_text};
use crate::js_runtime::webidl::events::{dispatch_event_on, new_event};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::layout::{DOMRect as Rect, LayoutRule, Viewport};
use deno_core::{v8, JsRuntime};
use inner_text::{
    html_get_inner_text, html_set_inner_text, html_set_outer_text, inline_style_prop,
    is_offset_parent_null_style,
};

const PRIV_EL_STYLE: &str = "__bo_el_style__";

/// Set an attribute on an element, mark layout dirty if style-affecting, and
/// dispatch direct Rust `MutationObserver` + CustomElement attribute callbacks.
pub(crate) fn set_reflected_attr(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    name: &str,
    value: String,
) {
    set_attribute_internal(scope, el, node_id, name, value);
}

/// Remove an attribute on an element, evicting any cached `Attr` wrapper from
/// `NamedNodeMap`, marking layout dirty, and notifying MO + CE.
pub(crate) fn remove_reflected_attr(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    name: &str,
) {
    let _ = remove_attribute_internal(scope, el, node_id, name);
}

/// Return `[SameObject]` inline `CSSStyleDeclaration` cached in `PRIV_EL_STYLE`.
pub(crate) fn get_or_create_inline_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<v8::Object>,
    node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, el, PRIV_EL_STYLE) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let style_obj = new_inline_style(scope, node_id as i32)?;
    set_private(scope, el, PRIV_EL_STYLE, style_obj.into());
    Some(style_obj)
}

/// `[PutForwards=cssText]` setter shared by `HTMLElement.style` & `SVGElement.style`.
pub(crate) fn set_inline_style_val(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    val: v8::Local<v8::Value>,
) {
    if let Some(style_obj) = get_or_create_inline_style(scope, el, node_id) {
        set_style_css_text(scope, style_obj, val);
    }
}

/// Compute Taffy layout if dirty and run `f` against `LayoutEngine`.
pub(crate) fn with_computed_layout<T>(
    scope: &v8::PinScope,
    f: impl FnOnce(&crate::layout::LayoutEngine) -> T,
) -> Option<T> {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    let profile_vp = op_state
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .or_else(|| {
            op_state
                .try_borrow::<DomState>()
                .and_then(|d| d.stealth_profile.as_ref())
        })
        .and_then(|p| {
            (p.inner_width > 0 && p.inner_height > 0).then_some(Viewport {
                width: p.inner_width as f32,
                height: p.inner_height as f32,
                device_pixel_ratio: p.device_pixel_ratio as f32,
            })
        });
    let ds = op_state.try_borrow_mut::<DomState>()?;
    if let Some(vp) = profile_vp {
        ds.layout_engine.set_viewport(vp);
    }
    if ds.cached_rules.is_empty() && !ds.stylesheets.is_empty() {
        ds.update_cached_rules();
    }
    if ds.layout_engine.needs_layout(ds.cached_rules.len()) {
        let rules: Vec<LayoutRule<'_>> = ds
            .cached_rules
            .iter()
            .map(|r| LayoutRule {
                selectors: &r.selectors,
                declarations: &r.declarations,
            })
            .collect();
        ds.layout_engine.compute_with_rules(&ds.dom, &rules);
    }
    Some(f(&ds.layout_engine))
}

pub(crate) fn computed_bounding_rect(scope: &v8::PinScope, node_id: u32) -> Rect {
    with_computed_layout(scope, |eng| {
        eng.computed_bounding_rect(NodeId::from_raw(node_id))
    })
    .unwrap_or_default()
}

pub(super) fn require_html_id(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::HtmlElement) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

// ---------------------------------------------------------------------------
// Reflected HTML attribute getters/setters
// ---------------------------------------------------------------------------

fn html_get_str_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    attr: &str,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn html_set_str_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    attr: &str,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_reflected_attr(scope, this, id, attr, val);
}

fn html_get_title<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    html_get_str_attr(s, a, rv, "title");
}
fn html_set_title<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    html_set_str_attr(s, a, "title");
}
fn html_get_lang<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    html_get_str_attr(s, a, rv, "lang");
}
fn html_set_lang<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    html_set_str_attr(s, a, "lang");
}
fn html_get_access_key<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    html_get_str_attr(s, a, rv, "accesskey");
}
fn html_set_access_key<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    html_set_str_attr(s, a, "accesskey");
}
fn html_get_nonce<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    html_get_str_attr(s, a, rv, "nonce");
}
fn html_set_nonce<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    html_set_str_attr(s, a, "nonce");
}

fn html_get_dir<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let raw = with_dom(scope, |dom| get_attr(dom, id, "dir"))
        .flatten()
        .unwrap_or_default();
    let norm = match raw.to_ascii_lowercase().as_str() {
        "ltr" => "ltr",
        "rtl" => "rtl",
        "auto" => "auto",
        _ => "",
    };
    if let Some(s) = v8_str(scope, norm) {
        rv.set(s.into());
    }
}

fn html_set_dir<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    html_set_str_attr(s, a, "dir");
}

fn html_get_hidden<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    rv.set_bool(with_dom(scope, |dom| has_attr(dom, id, "hidden")).unwrap_or(false));
}

fn html_set_hidden<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    if args.get(0).boolean_value(scope) {
        set_reflected_attr(scope, this, id, "hidden", String::new());
    } else {
        remove_reflected_attr(scope, this, id, "hidden");
    }
}

fn html_get_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let val = with_dom(scope, |dom| {
        if let Some(raw) = get_attr(dom, id, "tabindex") {
            if let Ok(n) = raw.trim().parse::<i32>() {
                return n;
            }
        }
        let tag = dom
            .get(NodeId::from_raw(id))
            .and_then(|n| n.as_element())
            .map(|e| e.name.local.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(
            tag.as_str(),
            "a" | "area" | "button" | "input" | "select" | "textarea" | "iframe" | "summary"
        ) {
            0
        } else {
            -1
        }
    })
    .unwrap_or(-1);
    rv.set_int32(val);
}

fn html_set_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    set_reflected_attr(scope, this, id, "tabindex", n.to_string());
}

fn html_get_content_editable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let res = with_dom(scope, |dom| match get_attr(dom, id, "contenteditable") {
        Some(v) if v.is_empty() || v.eq_ignore_ascii_case("true") => "true",
        Some(v) if v.eq_ignore_ascii_case("false") => "false",
        Some(v) if v.eq_ignore_ascii_case("plaintext-only") => "plaintext-only",
        _ => "inherit",
    })
    .unwrap_or("inherit");
    if let Some(s) = v8_str(scope, res) {
        rv.set(s.into());
    }
}

fn html_set_content_editable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "inherit" => remove_reflected_attr(scope, this, id, "contenteditable"),
        "true" | "false" | "plaintext-only" => {
            set_reflected_attr(scope, this, id, "contenteditable", lower);
        }
        _ => throw_dom_exception(
            scope,
            &format!("The value provided ('{raw}') is not one of 'true', 'false', 'plaintext-only', or 'inherit'."),
            "SyntaxError",
        ),
    }
}

fn html_get_is_content_editable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let editable = with_dom(scope, |dom| {
        let mut cur = Some(NodeId::from_raw(id));
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            if let Some(v) = get_attr(dom, nid.to_raw(), "contenteditable") {
                if v.is_empty()
                    || v.eq_ignore_ascii_case("true")
                    || v.eq_ignore_ascii_case("plaintext-only")
                {
                    return true;
                }
                if v.eq_ignore_ascii_case("false") {
                    return false;
                }
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        false
    })
    .unwrap_or(false);
    rv.set_bool(editable);
}

fn html_get_draggable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let val = with_dom(scope, |dom| {
        if let Some(v) = get_attr(dom, id, "draggable") {
            if v.eq_ignore_ascii_case("true") {
                return true;
            }
            if v.eq_ignore_ascii_case("false") {
                return false;
            }
        }
        let el = dom.get(NodeId::from_raw(id)).and_then(|n| n.as_element());
        el.is_some_and(|e| {
            e.name.local.eq_ignore_ascii_case("img")
                || (e.name.local.eq_ignore_ascii_case("a") && has_attr(dom, id, "href"))
        })
    })
    .unwrap_or(false);
    rv.set_bool(val);
}

fn html_set_draggable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let s = if args.get(0).boolean_value(scope) {
        "true"
    } else {
        "false"
    };
    set_reflected_attr(scope, this, id, "draggable", s.to_string());
}

fn html_get_spellcheck<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let val = with_dom(scope, |dom| {
        !get_attr(dom, id, "spellcheck").is_some_and(|v| v.eq_ignore_ascii_case("false"))
    })
    .unwrap_or(true);
    rv.set_bool(val);
}

fn html_set_spellcheck<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let s = if args.get(0).boolean_value(scope) {
        "true"
    } else {
        "false"
    };
    set_reflected_attr(scope, this, id, "spellcheck", s.to_string());
}

fn html_get_dataset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_html_id(scope, this).is_none() {
        return;
    }
    if let Some(ds) = super::dataset::get_or_create_dataset(scope, this) {
        rv.set(ds.into());
    }
}

fn html_get_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    if let Some(st) = get_or_create_inline_style(scope, this, id) {
        rv.set(st.into());
    }
}

fn html_set_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    set_inline_style_val(scope, this, id, args.get(0));
}

// ---------------------------------------------------------------------------
// Offset layout metrics & focus/blur/click
// ---------------------------------------------------------------------------

fn html_get_offset_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let w = with_computed_layout(scope, |e| e.computed_offset_width(NodeId::from_raw(id)))
        .unwrap_or(0.0);
    rv.set_int32(w.round() as i32);
}

fn html_get_offset_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let h = with_computed_layout(scope, |e| e.computed_offset_height(NodeId::from_raw(id)))
        .unwrap_or(0.0);
    rv.set_int32(h.round() as i32);
}

fn html_get_offset_top<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let t =
        with_computed_layout(scope, |e| e.computed_offset_top(NodeId::from_raw(id))).unwrap_or(0.0);
    rv.set_int32(t.round() as i32);
}

fn html_get_offset_left<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let l = with_computed_layout(scope, |e| e.computed_offset_left(NodeId::from_raw(id)))
        .unwrap_or(0.0);
    rv.set_int32(l.round() as i32);
}

fn html_get_offset_parent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    if is_offset_parent_null_style(scope, id) {
        rv.set_null();
        return;
    }
    let parent_id = with_dom(scope, |dom| {
        if !is_connected(dom, id) {
            return None;
        }
        let tag = dom
            .get(NodeId::from_raw(id))
            .and_then(|n| n.as_element())
            .map(|e| e.name.local.to_ascii_lowercase())
            .unwrap_or_default();
        if tag == "body" || tag == "html" {
            return None;
        }
        let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
                let t = el.name.local.to_ascii_lowercase();
                if t == "body" || t == "td" || t == "th" || t == "table" {
                    return Some(nid.to_raw());
                }
                if let Some(st) = get_attr(dom, nid.to_raw(), "style") {
                    if let Some(pos) = inline_style_prop(&st, "position") {
                        if !pos.eq_ignore_ascii_case("static") {
                            return Some(nid.to_raw());
                        }
                    }
                }
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        dom.get_elements_by_tag_name(NodeId::DOCUMENT, "body")
            .into_iter()
            .next()
            .map(NodeId::to_raw)
    })
    .flatten();
    match parent_id.and_then(|pid| wrap_node(scope, pid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(crate) fn focus_element_common(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, id: u32) {
    DomWrapperCache::ensure(scope);
    if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
        cache.active_element = Some(id);
    }
    if let Some(ev) = new_event(scope, "focus", false, false) {
        let _ = dispatch_event_on(scope, el, ev);
    }
}

pub(crate) fn blur_element_common(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, id: u32) {
    if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
        if cache.active_element == Some(id) {
            cache.active_element = None;
        }
    }
    if let Some(ev) = new_event(scope, "blur", false, false) {
        let _ = dispatch_event_on(scope, el, ev);
    }
}

fn html_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    focus_element_common(scope, this, id);
}

fn html_blur<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    blur_element_common(scope, this, id);
}

fn html_click<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_html_id(scope, this).is_none() {
        return;
    }
    if let Some(ev) = new_event(scope, "click", true, true) {
        let _ = dispatch_event_on(scope, this, ev);
    }
}

/// Install native `HTMLElement` (`Element` subclass).
pub(crate) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlElement)
        .inherit(InterfaceId::Element)
        .getter_setter("title", html_get_title, html_set_title)
        .getter_setter("lang", html_get_lang, html_set_lang)
        .getter_setter("dir", html_get_dir, html_set_dir)
        .getter_setter("hidden", html_get_hidden, html_set_hidden)
        .getter_setter("tabIndex", html_get_tab_index, html_set_tab_index)
        .getter_setter("accessKey", html_get_access_key, html_set_access_key)
        .getter_setter(
            "contentEditable",
            html_get_content_editable,
            html_set_content_editable,
        )
        .getter("isContentEditable", html_get_is_content_editable)
        .getter_setter("draggable", html_get_draggable, html_set_draggable)
        .getter_setter("spellcheck", html_get_spellcheck, html_set_spellcheck)
        .getter_setter("nonce", html_get_nonce, html_set_nonce)
        .getter("dataset", html_get_dataset)
        .getter_setter("style", html_get_style, html_set_style)
        .getter_setter("innerText", html_get_inner_text, html_set_inner_text)
        .getter_setter("outerText", html_get_inner_text, html_set_outer_text)
        .getter("offsetWidth", html_get_offset_width)
        .getter("offsetHeight", html_get_offset_height)
        .getter("offsetTop", html_get_offset_top)
        .getter("offsetLeft", html_get_offset_left)
        .getter("offsetParent", html_get_offset_parent)
        .method("focus", html_focus, 0)
        .method("blur", html_blur, 0)
        .method("click", html_click, 0)
        .finish();
}
