//! `document.cookie`, `document.{open,close,write,writeln}`, selection,
//! fullscreen, and viewport point queries for native V8 `Document` (Wave 3B).

use super::super::arena_ops::{
    child_element_ids, mark_layout_and_maybe_style_dirty, parse_html_fragment_nodes,
    subtree_contains_tag, with_dom, with_dom_mut, with_dom_state,
};
use super::super::iframe_realm;
use super::super::spa_loader;
use super::super::wrapper::{try_node_id, wrap_node};
use super::iframe_doc::root_document_id;
use super::props::current_location_href;
use super::{find_first_tag_id, require_doc_id};
use crate::dom::node::QualName;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_resolved_promise, set_private, throw_type_error, to_rust_string,
    v8_str,
};
use crate::js_runtime::webidl::observers::{
    DirectMutation, has_active_mutation_observers, notify_mutation_direct,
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

/// Parse an HTML fragment inside the context of `parent_tag` so table cells
/// (`<td>`/`<tr>`) and `<option>` elements written via `document.write()` are
/// not stripped by the HTML5 body-context tree builder.
fn parse_write_fragment_for_parent(
    dom: &mut Dom,
    parent_tag: Option<&str>,
    html: &str,
) -> Vec<u32> {
    let wrapped = match parent_tag {
        Some("tr") => Some((
            format!("<table><tbody><tr>{html}</tr></tbody></table>"),
            "tr",
        )),
        Some("tbody" | "thead" | "tfoot") => {
            Some((format!("<table><tbody>{html}</tbody></table>"), "tbody"))
        }
        Some("table") => Some((format!("<table>{html}</table>"), "table")),
        Some("colgroup") => Some((
            format!("<table><colgroup>{html}</colgroup></table>"),
            "colgroup",
        )),
        Some("select") => Some((format!("<select>{html}</select>"), "select")),
        _ => None,
    };
    if let Some((markup, ctx_tag)) = wrapped {
        let frag_dom = crate::html_parser::parse_html(&markup);
        if let Some(ctx_id) = frag_dom
            .get_elements_by_tag_name(NodeId::DOCUMENT, ctx_tag)
            .into_iter()
            .next()
        {
            let mut out = Vec::new();
            for cid in frag_dom.children(ctx_id) {
                out.push(dom.merge_subtree(&frag_dom, cid).to_raw());
            }
            return out;
        }
    }
    parse_html_fragment_nodes(dom, html)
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
    let active_script = if doc_id == NodeId::DOCUMENT.to_raw() {
        spa_loader::get_current_script(scope)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|obj| {
                let sid = try_node_id(scope, obj.into())?;
                let prev_last = get_private(scope, obj, PRIV_DOC_WRITE_LAST_ID)
                    .and_then(|v| v.uint32_value(scope));
                Some((obj, sid, prev_last))
            })
    } else {
        None
    };

    let (target_parent_id, new_ids) = with_dom_mut(scope, |dom| {
        if let Some((_, script_id, prev_last)) = &active_script
            && root_document_id(dom, *script_id) == Some(doc_id)
            && let Some(parent_id) = dom.get(NodeId::from_raw(*script_id)).and_then(|n| n.parent)
        {
            let parent_tag = dom
                .get(parent_id)
                .and_then(|n| n.as_element())
                .map(|e| e.name.local.to_ascii_lowercase());
            let parsed = parse_write_fragment_for_parent(dom, parent_tag.as_deref(), &html);
            let after_id = prev_last
                .filter(|&lid| {
                    dom.get(NodeId::from_raw(lid))
                        .is_some_and(|n| n.parent == Some(parent_id))
                })
                .unwrap_or(*script_id);
            let next_sib = dom
                .get(NodeId::from_raw(after_id))
                .and_then(|n| n.next_sibling);
            for &cid in &parsed {
                match next_sib {
                    Some(ref_id) => dom.insert_before(parent_id, NodeId::from_raw(cid), ref_id),
                    None => dom.append_child(parent_id, NodeId::from_raw(cid)),
                }
            }
            return (parent_id.to_raw(), parsed);
        }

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
    mark_layout_and_maybe_style_dirty(scope, &[target_parent_id], &[], &new_ids);

    if let (Some((script_obj, _, _)), Some(&last_id)) = (&active_script, new_ids.last()) {
        let lid_v = v8::Integer::new_from_unsigned(scope, last_id);
        set_private(scope, *script_obj, PRIV_DOC_WRITE_LAST_ID, lid_v.into());
    }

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
                iframe_realm::register_appended_iframes(scope, obj);
            }
            if has_script {
                spa_loader::on_node_inserted(scope, obj.into(), true);
            }
            added_vals.push(obj.into());
        }
    }
    if has_active_mutation_observers(scope)
        && let Some(parent_obj) = wrap_node(scope, target_parent_id)
    {
        notify_mutation_direct(
            scope,
            DirectMutation {
                record_type: "childList",
                target_node_id: target_parent_id as i32,
                target: parent_obj.into(),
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
