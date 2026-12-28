//! `document.cookie`, `document.{open,close,write,writeln}`, selection,
//! fullscreen, and viewport point queries for native V8 `Document` (Wave 3B).

use super::super::arena_ops::{
    child_element_ids, mark_layout_dirty, parse_html_fragment_nodes, subtree_contains_tag,
    with_dom, with_dom_mut, with_dom_state,
};
use super::super::wrapper::{
    call_hook_on_node_inserted, call_hook_register_appended_iframes, wrap_node,
};
use super::props::current_location_href;
use super::{find_first_tag_id, require_doc_id};
use crate::dom::node::QualName;
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    get_prop, make_resolved_promise, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::observers::{
    has_active_mutation_observers, notify_mutation_direct, DirectMutation,
};
use crate::js_runtime::webidl::range::get_window_selection;
use deno_core::v8;

// ---------------------------------------------------------------------------
// `document.cookie` (synced with `globalThis.__jsCookies` + `op_cookie_set_sync`)
// ---------------------------------------------------------------------------

fn get_or_create_js_cookies<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_prop(scope, global, "__jsCookies") {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let null_proto = v8::null(scope);
    let fresh = v8::Object::with_prototype_and_properties(scope, null_proto.into(), &[], &[]);
    if let Some(k) = v8_str(scope, "__jsCookies") {
        let _ = global.define_own_property(
            scope,
            k.into(),
            fresh.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    Some(fresh)
}

pub(super) fn doc_get_cookie<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let Some(map) = get_or_create_js_cookies(scope) else {
        if let Some(s) = v8_str(scope, "") {
            rv.set(s.into());
        }
        return;
    };
    let mut pairs = Vec::new();
    if let Some(names) = map.get_own_property_names(scope, v8::GetPropertyNamesArgs::default()) {
        for i in 0..names.length() {
            if let Some(k) = names.get_index(scope, i) {
                let Some(ks) = to_rust_string(scope, k) else {
                    continue;
                };
                let vs = map
                    .get(scope, k)
                    .and_then(|v| to_rust_string(scope, v))
                    .unwrap_or_default();
                pairs.push(format!("{ks}={vs}"));
            }
        }
    }
    if let Some(s) = v8_str(scope, &pairs.join("; ")) {
        rv.set(s.into());
    }
}

pub(super) fn doc_set_cookie<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let first_part = raw.split(';').next().unwrap_or("");
    let (name_raw, val_raw) = first_part.split_once('=').unwrap_or((first_part, ""));
    let key = name_raw.trim();
    if key.is_empty() {
        return;
    }
    let value = val_raw.trim();
    if let Some(map) = get_or_create_js_cookies(scope) {
        let lower = raw.to_ascii_lowercase();
        if let Some(k) = v8_str(scope, key) {
            if lower.contains("max-age=0") || lower.contains("max-age=-") {
                let _ = map.delete(scope, k.into());
            } else if let Some(v) = v8_str(scope, value) {
                let _ = map.set(scope, k.into(), v.into());
            }
        }
    }
    // Synchronously persist into Rust `net::cookies` (directly in Rust so it
    // continues working after `cleanup_bootstrap.js` removes `globalThis.Deno`).
    let mut url = current_location_href(scope);
    if url == "about:blank" || url == "javascript:;" || url.is_empty() {
        if let Some(base) =
            with_dom_state(scope, |ds| ds.base_url.as_ref().map(ToString::to_string)).flatten()
        {
            url = base;
        }
    }
    if !url.is_empty() && url != "about:blank" {
        if let (Some(client), Ok(parsed)) = (
            crate::js_runtime::extensions::fetch_ext::fetch_client(),
            url::Url::parse(&url),
        ) {
            let _ = client.set_cookie_str_sync(&parsed, &raw);
            if !client.is_isolated() {
                let _ = crate::net::set_shared_cookie_sync(&parsed, &raw);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// `document.open/close/write/writeln`, viewport & misc methods
// ---------------------------------------------------------------------------

pub(super) fn doc_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_doc_id(scope, this).is_none() {
        return;
    }
    rv.set(this.into());
}

pub(super) fn doc_noop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _ = require_doc_id(scope, args.this());
}

fn doc_write_impl(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    append_newline: bool,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let mut html = String::new();
    for i in 0..args.length() {
        let Some(part) = to_rust_string(scope, args.get(i)) else {
            return;
        };
        html.push_str(&part);
    }
    if append_newline {
        html.push('\n');
    }
    let (target_body_id, new_ids) = with_dom_mut(scope, |dom| {
        let body_id = if let Some(b) = find_first_tag_id(dom, doc_id, "body") {
            NodeId::from_raw(b)
        } else {
            let html_el = if let Some(h) = child_element_ids(dom, doc_id).first().copied() {
                NodeId::from_raw(h)
            } else {
                let h = dom.create_element(QualName::new("html"), Vec::new());
                dom.append_child(NodeId::from_raw(doc_id), h);
                h
            };
            let b = dom.create_element(QualName::new("body"), Vec::new());
            dom.append_child(html_el, b);
            b
        };
        let parsed = parse_html_fragment_nodes(dom, &html);
        for &cid in &parsed {
            dom.append_child(body_id, NodeId::from_raw(cid));
        }
        (body_id.to_raw(), parsed)
    })
    .unwrap_or((0, Vec::new()));
    mark_layout_dirty(scope);

    if new_ids.is_empty() {
        return;
    }
    let is_active_doc = doc_id == NodeId::DOCUMENT.to_raw();
    let mut added_vals = Vec::with_capacity(new_ids.len());
    for &cid in &new_ids {
        let has_script = is_active_doc
            && with_dom(scope, |dom| subtree_contains_tag(dom, cid, "script")).unwrap_or(false);
        let has_iframe = is_active_doc
            && with_dom(scope, |dom| subtree_contains_tag(dom, cid, "iframe")).unwrap_or(false);
        if let Some(obj) = wrap_node(scope, cid) {
            if has_iframe {
                call_hook_register_appended_iframes(scope, obj.into());
            }
            if has_script {
                call_hook_on_node_inserted(scope, obj.into(), true);
            }
            added_vals.push(obj.into());
        }
    }
    if has_active_mutation_observers(scope) {
        if let Some(body_obj) = wrap_node(scope, target_body_id) {
            notify_mutation_direct(
                scope,
                DirectMutation {
                    record_type: "childList",
                    target_node_id: target_body_id as i32,
                    target: body_obj.into(),
                    added_nodes: added_vals,
                    removed_nodes: Vec::new(),
                    previous_sibling: None,
                    next_sibling: None,
                    attribute_name: None,
                    attribute_namespace: None,
                    old_value: None,
                },
            );
        }
    }
}

pub(super) fn doc_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    doc_write_impl(scope, &args, false);
}

pub(super) fn doc_writeln<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    doc_write_impl(scope, &args, true);
}

pub(super) fn doc_get_selection<'s>(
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
    match get_window_selection(scope) {
        Some(sel) => rv.set(sel.into()),
        None => rv.set_null(),
    }
}

fn point_in_viewport(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Option<bool> {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute point query on 'Document': 2 arguments required.",
        );
        return None;
    }
    let x = args.get(0).number_value(scope)?;
    let y = args.get(1).number_value(scope)?;
    if !x.is_finite() || !y.is_finite() {
        return Some(false);
    }
    let global = scope.get_current_context().global(scope);
    let w = get_prop(scope, global, "innerWidth")
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let h = get_prop(scope, global, "innerHeight")
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    Some(x >= 0.0 && y >= 0.0 && x < w && y < h)
}

pub(super) fn doc_element_from_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let Some(in_vp) = point_in_viewport(scope, &args) else {
        return;
    };
    if !in_vp {
        rv.set_null();
        return;
    }
    let target = with_dom(scope, |dom| {
        find_first_tag_id(dom, doc_id, "body")
            .or_else(|| child_element_ids(dom, doc_id).first().copied())
    })
    .flatten();
    match target.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(super) fn doc_elements_from_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let Some(in_vp) = point_in_viewport(scope, &args) else {
        return;
    };
    if !in_vp {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    }
    let target = with_dom(scope, |dom| find_first_tag_id(dom, doc_id, "body")).flatten();
    let arr = match target.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => v8::Array::new_with_elements(scope, &[obj.into()]),
        None => v8::Array::new(scope, 0),
    };
    rv.set(arr.into());
}

pub(super) fn doc_exit_fullscreen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}
