//! `document.cookie`, `document.{open,close,write,writeln}`, selection,
//! fullscreen, and viewport point queries for native V8 `Document` (Wave 3B).

use super::super::arena_ops::{child_element_ids, with_dom, with_dom_mut, with_dom_state};
use super::super::markup::{Language, parse};
use super::super::node_mutations::{Place, exchange, notify_subtree_inserted};
use super::super::spa_loader;
use super::super::wrapper::{try_node_id, wrap_node};
use super::iframe_doc::root_document_id;
use super::props::current_location_href;
use super::{find_first_tag_id, require_doc_id};
use crate::dom::node::QualName;
use crate::dom::{Dom, NodeId};
use crate::html_parser::Allowed;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_resolved_promise, set_private, throw_type_error, to_rust_string,
    v8_str,
};
use crate::js_runtime::webidl::range::get_window_selection;
use deno_core::v8;

// ---------------------------------------------------------------------------
// `document.cookie` (backed by pure-Rust `InternalPageState` + `net::cookies`)
// ---------------------------------------------------------------------------

pub(super) fn doc_get_cookie<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let formatted = crate::js_runtime::internal_state::format_js_cookies(scope);
    if let Some(s) = v8_str(scope, &formatted) {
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
    let mut url = current_location_href(scope);
    if (url == "about:blank" || url == "javascript:;" || url.is_empty())
        && let Some(base) =
            with_dom_state(scope, |ds| ds.base_url.as_ref().map(ToString::to_string)).flatten()
    {
        url = base;
    }
    let truncated: String = raw.chars().take(300).collect();
    crate::js_runtime::internal_state::push_cookie_write(scope, truncated, url.clone());

    let first_part = raw.split(';').next().unwrap_or("");
    let (name_raw, val_raw) = first_part.split_once('=').unwrap_or((first_part, ""));
    let key = name_raw.trim();
    if key.is_empty() {
        return;
    }
    let value = val_raw.trim();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("max-age=0") || lower.contains("max-age=-") {
        crate::js_runtime::internal_state::delete_js_cookie(scope, key);
    } else {
        crate::js_runtime::internal_state::set_js_cookie(scope, key, value);
    }
    // Synchronously persist into Rust `net::cookies` (directly in Rust so it
    // continues working after `Deno` is purged).
    if !url.is_empty()
        && url != "about:blank"
        && let (Some(client), Ok(parsed)) = (
            crate::js_runtime::extensions::fetch_ext::fetch_client(),
            url::Url::parse(&url),
        )
    {
        let _ = client.set_cookie_str_sync(&parsed, &raw);
        if !client.is_isolated() {
            let _ = crate::net::set_shared_cookie_sync(&parsed, &raw);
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

const PRIV_DOC_WRITE_LAST_ID: &str = "__chromia_doc_write_last_id__";

/// The `<body>` of the document `doc_id`, which gets one if it has none.
fn body_of(dom: &mut Dom, doc_id: u32) -> u32 {
    if let Some(body) = find_first_tag_id(dom, doc_id, "body") {
        return body;
    }
    let root = child_element_ids(dom, doc_id).first().copied();
    let mut child_of = |parent: NodeId, tag: &str| {
        let child = dom.create_element(QualName::new(tag), Vec::new());
        dom.append_child(parent, child);
        child
    };
    let root = match root {
        Some(root) => NodeId::from_raw(root),
        None => child_of(NodeId::from_raw(doc_id), "html"),
    };
    child_of(root, "body").to_raw()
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

    // Per HTML §8.4.5, when `document.currentScript` is connected to this
    // document, insert parsed nodes immediately after `currentScript` (or the
    // tail of any prior `document.write()` from the same script) so inline
    // table/cell scripts (e.g. `<td><script>document.write(...)</script></td>`)
    // render in place instead of being dumped at the end of `<body>`.
    let is_page = doc_id == NodeId::DOCUMENT.to_raw();
    let script = spa_loader::get_current_script(scope)
        .filter(|_| is_page)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let place = script.and_then(|script| {
        let id = try_node_id(scope, script.into())?;
        let last = get_private(scope, script, PRIV_DOC_WRITE_LAST_ID);
        let last = last.and_then(|v| v.uint32_value(scope));
        with_dom(scope, |dom| {
            let parent = dom.get(NodeId::from_raw(id))?.parent?;
            if root_document_id(dom, id) != Some(doc_id) {
                return None;
            }
            let is_sibling = |id: &u32| {
                let node = dom.get(NodeId::from_raw(*id));
                node.is_some_and(|node| node.parent == Some(parent))
            };
            let previous = last.filter(is_sibling).unwrap_or(id);
            Some(Place {
                previous: Some(previous),
                ..Place::of(dom, previous)?
            })
        })?
    });
    let at_the_end = || {
        with_dom_mut(scope, |dom| {
            let parent = body_of(dom, doc_id);
            Place::before(dom, parent, None)
        })
    };
    let Some(place) = place.or_else(at_the_end) else {
        return;
    };
    let allowed = Allowed {
        new_scripts: is_page,
        // Only the parser of the page makes them, not that of a later write.
        shadow_roots: script.is_some(),
        ..Allowed::default()
    };
    let language = Language::of(scope, doc_id);
    let Some(nodes) = parse(scope, Some(place.parent), language, &html, allowed) else {
        return;
    };
    if let (Some(script), Some(&last)) = (script, nodes.last()) {
        let last = v8::Integer::new_from_unsigned(scope, last);
        set_private(scope, script, PRIV_DOC_WRITE_LAST_ID, last.into());
    }
    exchange(scope, place, &[], &nodes);
    notify_subtree_inserted(scope, &nodes, true);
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
