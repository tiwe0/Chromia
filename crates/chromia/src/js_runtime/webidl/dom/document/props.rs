//! Structural, URL, metadata, visibility, and active-element properties for
//! native V8 `Document` (Wave 3B).

use super::super::arena_ops::{
    child_element_ids, get_attr, is_ancestor_or_self, mark_layout_dirty, with_dom, with_dom_mut,
    with_dom_state,
};
use super::super::html_element::set_reflected_attr;
use super::super::mathml_xml::PRIV_DOC_CONTENT_TYPE;
use super::super::spa_loader;
use super::super::wrapper::{try_node_id, wrap_node, DomWrapperCache};
use super::iframe_doc::PRIV_DOC_DEFAULT_VIEW;
use super::{find_first_tag_id, queries, require_doc_id};
use crate::dom::node::{NodeData, QualName};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, throw_dom_exception, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::cssom::get_or_create_document_stylesheets_for_doc;
use deno_core::v8;

fn iframe_default_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    doc_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let val = get_private(scope, doc_obj, PRIV_DOC_DEFAULT_VIEW)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

pub(super) fn doc_get_document_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let el = with_dom(scope, |dom| child_element_ids(dom, doc_id).first().copied()).flatten();
    match el.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(super) fn doc_get_head<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let head = with_dom(scope, |dom| find_first_tag_id(dom, doc_id, "head")).flatten();
    match head.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(super) fn doc_get_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let body = with_dom(scope, |dom| {
        find_first_tag_id(dom, doc_id, "body")
            .or_else(|| find_first_tag_id(dom, doc_id, "frameset"))
    })
    .flatten();
    match body.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(super) fn doc_set_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let Some(new_id) = try_node_id(scope, args.get(0)) else {
        throw_dom_exception(
            scope,
            "Failed to set the 'body' property on 'Document': The new body element is not of type 'HTMLElement'.",
            "HierarchyRequestError",
        );
        return;
    };
    let outcome = with_dom_mut(scope, |dom| {
        let valid_tag = dom
            .get(NodeId::from_raw(new_id))
            .and_then(|n| n.as_element())
            .is_some_and(|e| {
                e.name.local.eq_ignore_ascii_case("body")
                    || e.name.local.eq_ignore_ascii_case("frameset")
            });
        if !valid_tag {
            return Err(
                "Failed to set the 'body' property on 'Document': The new body element must be a 'BODY' or 'FRAMESET' element.",
            );
        }
        let Some(html_id) = child_element_ids(dom, doc_id).first().copied() else {
            return Err(
                "Failed to set the 'body' property on 'Document': The document has no document element.",
            );
        };
        if is_ancestor_or_self(dom, new_id, html_id) {
            return Err(
                "Failed to set the 'body' property on 'Document': The new body element contains the document element.",
            );
        }
        let old_body = find_first_tag_id(dom, doc_id, "body")
            .or_else(|| find_first_tag_id(dom, doc_id, "frameset"));
        if old_body == Some(new_id) {
            return Ok(false);
        }
        dom.detach(NodeId::from_raw(new_id));
        if let Some(ob) = old_body {
            dom.insert_before(
                NodeId::from_raw(html_id),
                NodeId::from_raw(new_id),
                NodeId::from_raw(ob),
            );
            dom.detach(NodeId::from_raw(ob));
        } else {
            dom.append_child(NodeId::from_raw(html_id), NodeId::from_raw(new_id));
        }
        Ok(true)
    });
    match outcome {
        Some(Ok(true)) => mark_layout_dirty(scope),
        Some(Ok(false)) | None => {}
        Some(Err(msg)) => throw_dom_exception(scope, msg, "HierarchyRequestError"),
    }
}

pub(super) fn doc_get_title<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let title = with_dom(scope, |dom| {
        find_first_tag_id(dom, doc_id, "title")
            .map(|tid| dom.text_content(NodeId::from_raw(tid)))
            .unwrap_or_default()
    })
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &title) {
        rv.set(s.into());
    }
}

pub(super) fn doc_set_title<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let Some(new_title) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let _ = with_dom_mut(scope, |dom| {
        let title_id = if let Some(tid) = find_first_tag_id(dom, doc_id, "title") {
            NodeId::from_raw(tid)
        } else if let Some(head_id) = find_first_tag_id(dom, doc_id, "head") {
            let t = dom.create_element(QualName::new("title"), Vec::new());
            dom.append_child(NodeId::from_raw(head_id), t);
            t
        } else {
            return;
        };
        for cid in dom.children(title_id) {
            dom.detach(cid);
        }
        if !new_title.is_empty() {
            let txt = dom.create_text(new_title);
            dom.append_child(title_id, txt);
        }
    });
}

pub(super) fn doc_get_doctype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let dt = with_dom(scope, |dom| {
        dom.children(NodeId::from_raw(doc_id))
            .into_iter()
            .find(|&cid| {
                matches!(
                    dom.get(cid).map(|n| &n.data),
                    Some(NodeData::DocumentType { .. })
                )
            })
            .map(NodeId::to_raw)
    })
    .flatten();
    match dt.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(super) fn current_location_href(scope: &mut v8::PinScope) -> String {
    let global = scope.get_current_context().global(scope);
    if let Some(loc_val) = get_prop(scope, global, "location") {
        if let Ok(loc) = v8::Local::<v8::Object>::try_from(loc_val) {
            if let Some(href_val) = get_prop(scope, loc, "href") {
                if let Some(s) = to_rust_string(scope, href_val) {
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
        }
    }
    with_dom_state(scope, |ds| ds.base_url.as_ref().map(ToString::to_string))
        .flatten()
        .unwrap_or_else(|| "about:blank".to_string())
}

pub(super) fn doc_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let href = if doc_id == NodeId::DOCUMENT.to_raw() {
        current_location_href(scope)
    } else if let Some(cw) = iframe_default_view(scope, args.this()) {
        get_prop(scope, cw, "location")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|loc| get_prop(scope, loc, "href"))
            .and_then(|v| to_rust_string(scope, v))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "about:blank".to_string())
    } else {
        "about:blank".to_string()
    };
    if let Some(s) = v8_str(scope, &href) {
        rv.set(s.into());
    }
}

pub(super) fn doc_get_domain<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if doc_id != NodeId::DOCUMENT.to_raw() {
        let host = iframe_default_view(scope, args.this())
            .and_then(|cw| {
                let loc = get_prop(scope, cw, "location")
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
                let h = get_prop(scope, loc, "hostname")
                    .and_then(|v| to_rust_string(scope, v))
                    .unwrap_or_default();
                if !h.is_empty() {
                    return Some(h);
                }
                // `about:blank` inherits its creator document's domain.
                get_prop(scope, cw, "parent")
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                    .and_then(|p| get_prop(scope, p, "location"))
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                    .and_then(|l| get_prop(scope, l, "hostname"))
                    .and_then(|v| to_rust_string(scope, v))
            })
            .unwrap_or_default();
        if let Some(s) = v8_str(scope, &host) {
            rv.set(s.into());
        }
        return;
    }
    if let Some(ovr) = scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.domain_override.clone())
    {
        if let Some(s) = v8_str(scope, &ovr) {
            rv.set(s.into());
        }
        return;
    }
    let global = scope.get_current_context().global(scope);
    let host = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_prop(scope, loc, "hostname"))
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &host) {
        rv.set(s.into());
    }
}

pub(super) fn doc_set_domain<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if doc_id != NodeId::DOCUMENT.to_raw() {
        return;
    }
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    DomWrapperCache::ensure(scope);
    if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
        cache.domain_override = Some(val);
    }
}

pub(super) fn doc_get_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if doc_id != NodeId::DOCUMENT.to_raw() {
        if let Some(cw) = iframe_default_view(scope, args.this()) {
            if let Some(loc) = get_prop(scope, cw, "location") {
                if !loc.is_undefined() {
                    rv.set(loc);
                    return;
                }
            }
        }
        rv.set_null();
        return;
    }
    let global = scope.get_current_context().global(scope);
    match get_prop(scope, global, "location") {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

pub(super) fn doc_set_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let win_obj = if doc_id == NodeId::DOCUMENT.to_raw() {
        scope.get_current_context().global(scope)
    } else if let Some(cw) = iframe_default_view(scope, args.this()) {
        cw
    } else {
        return;
    };
    if let Some(loc_val) = get_prop(scope, win_obj, "location") {
        if let Ok(loc) = v8::Local::<v8::Object>::try_from(loc_val) {
            if let Some(k) = v8_str(scope, "href") {
                let _ = loc.set(scope, k.into(), args.get(0));
            }
        }
    }
}

pub(super) fn doc_get_referrer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let r = if doc_id == NodeId::DOCUMENT.to_raw() {
        scope
            .get_slot::<DomWrapperCache>()
            .and_then(|c| c.referrer.clone())
            .unwrap_or_default()
    } else {
        String::new()
    };
    if let Some(s) = v8_str(scope, &r) {
        rv.set(s.into());
    }
}

pub(super) fn doc_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if doc_id != NodeId::DOCUMENT.to_raw() {
        if let Some(s) = v8_str(scope, "complete") {
            rv.set(s.into());
        }
        return;
    }
    let global = scope.get_current_context().global(scope);
    let from_bo = get_prop(scope, global, "_chromia")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|bo| get_prop(scope, bo, "__documentReadyState"))
        .filter(|v| v.is_string())
        .and_then(|v| to_rust_string(scope, v));
    let state = from_bo
        .or_else(|| {
            scope
                .get_slot::<DomWrapperCache>()
                .and_then(|c| c.ready_state.clone())
        })
        .unwrap_or_else(|| "complete".to_string());
    if let Some(s) = v8_str(scope, &state) {
        rv.set(s.into());
    }
}

fn doc_get_const_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    val: &str,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if let Some(s) = v8_str(scope, val) {
        rv.set(s.into());
    }
}

fn doc_get_const_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    val: bool,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    rv.set_bool(val);
}

pub(super) fn doc_get_false<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_get_const_bool(s, a, rv, false);
}

pub(super) fn doc_get_true<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_get_const_bool(s, a, rv, true);
}

pub(super) fn doc_get_null<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    rv.set_null();
}

pub(super) fn doc_get_visible<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_get_const_str(s, a, rv, "visible");
}

pub(super) fn doc_get_content_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if let Some(ct) = get_private(scope, args.this(), PRIV_DOC_CONTENT_TYPE) {
        if ct.is_string() {
            rv.set(ct);
            return;
        }
    }
    if let Some(s) = v8_str(scope, "text/html") {
        rv.set(s.into());
    }
}

pub(super) fn doc_get_compat_mode<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_get_const_str(s, a, rv, "CSS1Compat");
}

pub(super) fn doc_get_charset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let cs = with_dom(scope, |dom| queries::detect_document_charset(dom, doc_id))
        .unwrap_or_else(|| "windows-1252".to_string());
    if let Some(s) = v8_str(scope, &cs) {
        rv.set(s.into());
    }
}

pub(super) fn doc_get_dir<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let val = with_dom(scope, |dom| {
        let html_id = child_element_ids(dom, doc_id).first().copied()?;
        get_attr(dom, html_id, "dir")
    })
    .flatten()
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

pub(super) fn doc_set_dir<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let html_id = with_dom(scope, |dom| child_element_ids(dom, doc_id).first().copied()).flatten();
    if let Some(hid) = html_id {
        if let Some(el) = wrap_node(scope, hid) {
            set_reflected_attr(scope, el, hid, "dir", val);
        }
    }
}

pub(super) fn doc_get_design_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let dm = scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.design_mode.clone())
        .unwrap_or_else(|| "off".to_string());
    if let Some(s) = v8_str(scope, &dm) {
        rv.set(s.into());
    }
}

pub(super) fn doc_set_design_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let lower = val.to_ascii_lowercase();
    if lower == "on" || lower == "off" {
        DomWrapperCache::ensure(scope);
        if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
            cache.design_mode = Some(lower);
        }
    }
}

pub(super) fn doc_get_default_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if doc_id == NodeId::DOCUMENT.to_raw() {
        let win = args
            .this()
            .get_creation_context(scope)
            .map(|c| c.global(scope))
            .unwrap_or_else(|| scope.get_current_context().global(scope));
        rv.set(win.into());
    } else if let Some(cw) = iframe_default_view(scope, args.this()) {
        rv.set(cw.into());
    } else {
        rv.set_null();
    }
}

pub(super) fn doc_get_active_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let explicit = scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.active_element)
        .filter(|&act_id| {
            with_dom(scope, |dom| is_ancestor_or_self(dom, doc_id, act_id)).unwrap_or(false)
        });
    let target = explicit.or_else(|| {
        with_dom(scope, |dom| {
            find_first_tag_id(dom, doc_id, "body")
                .or_else(|| child_element_ids(dom, doc_id).first().copied())
        })
        .flatten()
    });
    match target.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(super) fn doc_get_current_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if doc_id != NodeId::DOCUMENT.to_raw() {
        rv.set_null();
        return;
    }
    match spa_loader::get_current_script(scope) {
        Some(v) if !v.is_undefined() => rv.set(v),
        _ => rv.set_null(),
    }
}

pub(super) fn doc_get_style_sheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(doc_id) = require_doc_id(scope, this) else {
        return;
    };
    if let Some(list) = get_or_create_document_stylesheets_for_doc(scope, this, doc_id) {
        rv.set(list.into());
    }
}
