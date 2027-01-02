//! `document.cookie`, `document.{open,close,write,writeln}`, selection,
//! fullscreen, and viewport point queries for native V8 `Document` (Wave 3B).

use super::super::arena_ops::{child_element_ids, with_dom, with_dom_mut};
use super::super::markup::{Language, parse};
use super::super::node_mutations::{Place, Way, exchange};
use super::super::spa_loader::{self, Writes};
use super::super::wrapper::{try_node_id, wrap_node};
use super::iframe_doc::root_document_id;
use super::{find_first_tag_id, require_doc_id};
use crate::dom::node::{ElementData, NodeData, QualName};
use crate::dom::{Dom, NodeId};
use crate::html_parser::{Allowed, NewScripts};
use crate::js_runtime::extensions::fetch_ext::client_of;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_resolved_promise, set_private, throw_type_error, to_rust_string,
    v8_str,
};
use crate::js_runtime::webidl::navigation::current_href;
use crate::js_runtime::webidl::range::get_window_selection;
use deno_core::{JsRuntime, v8};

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
    let url = current_href(scope);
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
        && let Some(client) = client_of(&JsRuntime::op_state_from(scope).borrow())
        && let Ok(parsed) = url::Url::parse(&url)
    {
        client.set_cookie_str_sync(&parsed, &raw);
        if !client.is_isolated() {
            crate::net::set_shared_cookie_sync(&parsed, &raw);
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
    let Some(doc_id) = require_doc_id(scope, this) else {
        return;
    };
    if doc_id == NodeId::DOCUMENT.to_raw() {
        spa_loader::set_open(scope, true);
    }
    rv.set(this.into());
}

pub(super) fn doc_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()) == Some(NodeId::DOCUMENT.to_raw()) {
        spa_loader::set_open(scope, false);
    }
}

pub(super) fn doc_noop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _ = require_doc_id(scope, args.this());
}

/// The last node that a script has written behind itself, and on a `<head>` the
/// last one in the body that came from a script in the head.
const PRIV_DOC_WRITE_LAST_ID: &str = "__chromia_doc_write_last_id__";

/// The elements that the parser leaves in the head.
const OF_HEAD: [&str; 11] = [
    "base", "basefont", "bgsound", "link", "meta", "noframes", "noscript", "script", "style",
    "template", "title",
];

/// The `<body>` of the document `doc_id`, which gets one if it has none.
pub(in crate::js_runtime::webidl::dom) fn body_of(dom: &mut Dom, doc_id: u32) -> u32 {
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
    let is_page = doc_id == NodeId::DOCUMENT.to_raw();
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
    // Per HTML §8.4.5, when the script for which the parser waits is connected to
    // this document, insert parsed nodes immediately after it (or the tail of any
    // prior `document.write()` from the same script) so inline table/cell scripts
    // (e.g. `<td><script>document.write(...)</script></td>`) render in place
    // instead of being dumped at the end of `<body>`.
    let script = match spa_loader::writes(scope) {
        _ if !is_page => None,
        Writes::Nowhere => return,
        Writes::AtTheEnd => None,
        Writes::Behind(script) => wrap_node(scope, script),
    };
    let place = script.and_then(|script| {
        let id = try_node_id(scope, script.into())?;
        let parent = with_dom(scope, |dom| {
            let is_here = root_document_id(dom, id) == Some(doc_id);
            dom.get(NodeId::from_raw(id))?.parent.filter(|_| is_here)
        })??;
        let previous = last_written(scope, script, parent.to_raw()).unwrap_or(id);
        with_dom(scope, |dom| {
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
        new_scripts: if is_page {
            NewScripts::All
        } else {
            NewScripts::None
        },
        // Only the parser of the page makes them, not that of a later write.
        shadow_roots: script.is_some(),
        ..Allowed::default()
    };
    let language = Language::of(scope, doc_id);
    let Some(mut nodes) = parse(scope, Some(place.parent), language, &html, allowed) else {
        return;
    };
    let head = is_page.then(|| head_at(scope, place.parent)).flatten();
    let of_body = match head {
        Some(head) => nodes.split_off(count_of_head(scope, head, &nodes)),
        None => Vec::new(),
    };
    if let (Some(script), Some(&last)) = (script, nodes.last()) {
        set_last_written(scope, script, last);
    }
    if !nodes.is_empty() {
        exchange(scope, place, &[], &nodes, Way::Parser);
    }
    if let Some(head) = head
        && !of_body.is_empty()
    {
        write_into_body(scope, doc_id, head, &of_body);
    }
}

fn set_last_written(scope: &mut v8::PinScope, by: v8::Local<v8::Object>, last: u32) {
    let last = v8::Integer::new_from_unsigned(scope, last);
    set_private(scope, by, PRIV_DOC_WRITE_LAST_ID, last.into());
}

/// The last node in `parent` that `by` has written, or that a script has written
/// which came from there.
fn last_written(scope: &mut v8::PinScope, by: v8::Local<v8::Object>, parent: u32) -> Option<u32> {
    let mut last = written_by(scope, by, parent)?;
    while let Some(script) = script_at(scope, last) {
        match written_by(scope, script, parent) {
            Some(later) if later > last => last = later,
            _ => break,
        }
    }
    Some(last)
}

/// The last node that `by` itself has written, if it still is a child of `parent`.
fn written_by(scope: &mut v8::PinScope, by: v8::Local<v8::Object>, parent: u32) -> Option<u32> {
    let last = get_private(scope, by, PRIV_DOC_WRITE_LAST_ID)?.uint32_value(scope)?;
    let is_child = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(last));
        node.is_some_and(|node| node.parent == Some(NodeId::from_raw(parent)))
    });
    is_child?.then_some(last)
}

/// The node `id` if it is a `<head>`.
fn head_at<'s>(scope: &mut v8::PinScope<'s, '_>, id: u32) -> Option<v8::Local<'s, v8::Object>> {
    element_at(scope, id, |element| element.name.is_written("head"))
}

/// The node `id` if it is a script.
fn script_at<'s>(scope: &mut v8::PinScope<'s, '_>, id: u32) -> Option<v8::Local<'s, v8::Object>> {
    element_at(scope, id, ElementData::is_script)
}

/// The node `id` if it is such an element.
fn element_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: u32,
    is_such: impl Fn(&ElementData) -> bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let is_found = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(id));
        node.and_then(|node| node.as_element()).is_some_and(is_such)
    });
    is_found?.then(|| wrap_node(scope, id)).flatten()
}

/// How many of the nodes that a script in `head` has written belong there. The
/// first one that may not be in it closes it for everything that comes later.
fn count_of_head(scope: &mut v8::PinScope, head: v8::Local<v8::Object>, nodes: &[u32]) -> usize {
    let is_closed = get_private(scope, head, PRIV_DOC_WRITE_LAST_ID);
    if is_closed.is_some_and(|last| last.is_uint32()) {
        return 0;
    }
    let may_be_in_head = |dom: &Dom, id: u32| match dom.get(NodeId::from_raw(id)).map(|n| &n.data) {
        Some(NodeData::Element(el)) => {
            let of_head = |name| el.name.is_written(name);
            OF_HEAD.into_iter().any(of_head)
        }
        Some(NodeData::Text(text)) => text.trim_ascii().is_empty(),
        _ => true,
    };
    with_dom(scope, |dom| {
        nodes
            .iter()
            .take_while(|&&id| may_be_in_head(dom, id))
            .count()
    })
    .unwrap_or(nodes.len())
}

/// Put what scripts in `head` have written for the body at its start, one after
/// the other.
fn write_into_body(
    scope: &mut v8::PinScope,
    doc_id: u32,
    head: v8::Local<v8::Object>,
    nodes: &[u32],
) {
    let Some(body) = with_dom_mut(scope, |dom| body_of(dom, doc_id)) else {
        return;
    };
    let last = last_written(scope, head, body);
    let place = with_dom(scope, |dom| {
        let next = match last {
            Some(last) => dom.get(NodeId::from_raw(last))?.next_sibling,
            None => dom.get(NodeId::from_raw(body))?.first_child,
        };
        Some(Place::before(dom, body, next.map(NodeId::to_raw)))
    });
    if let (Some(place), Some(&last)) = (place.flatten(), nodes.last()) {
        set_last_written(scope, head, last);
        exchange(scope, place, &[], nodes, Way::Parser);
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

fn parse_viewport_point(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Option<Option<(f64, f64)>> {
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
        return Some(None);
    }
    let global = scope.get_current_context().global(scope);
    let w = get_prop(scope, global, "innerWidth")
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let h = get_prop(scope, global, "innerHeight")
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    if x >= 0.0 && y >= 0.0 && x < w && y < h {
        Some(Some((x, y)))
    } else {
        Some(None)
    }
}

pub(super) fn doc_element_from_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let Some(pt_opt) = parse_viewport_point(scope, &args) else {
        return;
    };
    let Some((x, y)) = pt_opt else {
        rv.set_null();
        return;
    };
    let hits = crate::cdp::dom_geom::hit_test_elements_at_point_in_doc(scope, doc_id, x, y);
    match hits.into_iter().next() {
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
    let Some(pt_opt) = parse_viewport_point(scope, &args) else {
        return;
    };
    let Some((x, y)) = pt_opt else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    let hits = crate::cdp::dom_geom::hit_test_elements_at_point_in_doc(scope, doc_id, x, y);
    let vals: Vec<v8::Local<v8::Value>> = hits.into_iter().map(Into::into).collect();
    rv.set(v8::Array::new_with_elements(scope, &vals).into());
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
