//! Native V8 `HTMLDocument` factory, `srcdoc`/HTML population, document-root
//! `ownerDocument` resolution, nested iframe hooks, and dynamic stylesheet
//! ingestion for `iframe.contentDocument` and `<link rel="stylesheet">`.
//!
//! **GC Safety**: `contentWindow` (`defaultView`) is stored directly in a
//! `v8::Private` slot (`PRIV_DOC_DEFAULT_VIEW`) on the iframe `HTMLDocument`
//! wrapper — ZERO `v8::Global` strong roots!

use super::super::arena_ops::{
    child_element_ids, mark_layout_dirty, subtree_contains_tag, with_dom, with_dom_mut,
    with_dom_state_mut,
};
use super::super::wrapper::{
    cache_wrapper, call_hook_register_nested_iframe, get_or_create_document, get_owner_doc,
    is_iframe_doc, register_iframe_doc, set_owner_doc, try_node_id, wrap_node, DomNodeState,
    DomWrapperCache,
};
use super::find_first_tag_id;
use crate::dom::node::{NodeData, QualName};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{set_private, to_rust_string, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// `v8::Private` key storing an iframe `HTMLDocument`'s `defaultView`
/// (`contentWindow`) directly on the document wrapper (zero `v8::Global`).
pub(crate) const PRIV_DOC_DEFAULT_VIEW: &str = "__bo_doc_default_view__";

const MAX_ROOT_WALK: usize = 10_000;

/// Allocate a detached `NodeData::Document` arena node (without mutating `arena.rs`).
pub(super) fn alloc_detached_document_node(dom: &mut Dom) -> NodeId {
    let id = dom.create_document_fragment();
    if let Some(node) = dom.get_mut(id) {
        node.data = NodeData::Document;
    }
    id
}

/// Wrap a detached document `NodeId` as a native `Document` instance.
pub(super) fn new_detached_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    doc_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::Document,
        DomNodeState { node_id: doc_id },
    )?;
    cache_wrapper(scope, doc_id, obj);
    Some(obj)
}

fn win_get_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(doc) = get_or_create_document(scope) {
        rv.set(doc.into());
    }
}

/// Install canonical `[LegacyUnforgeable]` `window.document` getter on the
/// main Window context (not in `context_hook`, so child iframe realms can mount
/// their own iframe document cleanly).
pub(super) fn install_window_document_accessor(scope: &mut v8::PinScope) {
    let Some(getter) = v8::Function::builder(win_get_document)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, "get document") {
        getter.set_name(gname);
    }
    let Some(key) = v8_str(scope, "document") else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(false);
    let _ = global.define_property(scope, key.into(), &desc);
}

/// Walk up parent / `ShadowRoot.host` links to return the root node of `id`'s
/// tree, along with whether that root is a `NodeData::Document`.
pub(crate) fn tree_root_info(dom: &Dom, id: u32) -> (u32, bool) {
    let mut cur = NodeId::from_raw(id);
    for _ in 0..MAX_ROOT_WALK {
        let Some(node) = dom.get(cur) else {
            return (cur.to_raw(), false);
        };
        if matches!(node.data, NodeData::Document) {
            return (cur.to_raw(), true);
        }
        let next = match &node.data {
            NodeData::ShadowRoot { host, .. } => Some(*host),
            _ => node.parent,
        };
        match next {
            Some(p) => cur = p,
            None => return (cur.to_raw(), false),
        }
    }
    (cur.to_raw(), false)
}

/// Return the arena `NodeId` (`u32`) of the root `NodeData::Document` containing
/// `id`, or `None` if `id` is in a detached subtree.
pub(crate) fn root_document_id(dom: &Dom, id: u32) -> Option<u32> {
    let (root_id, is_doc) = tree_root_info(dom, id);
    if is_doc {
        Some(root_id)
    } else {
        None
    }
}

/// Resolve the arena `NodeId` (`u32`) of `id`'s `ownerDocument` per WHATWG DOM §4.4:
/// - `Document` nodes return `None` (`ownerDocument === null`).
/// - Connected nodes return their root `Document`.
/// - Detached nodes resolve via `DomWrapperCache.owner_docs` (checking both
///   `id` and its detached subtree root), defaulting to `NodeId::DOCUMENT`.
pub(crate) fn owner_doc_id(scope: &v8::PinScope, id: u32) -> Option<u32> {
    let (is_self_doc, root_id, root_is_doc) = with_dom(scope, |dom| {
        let self_doc = matches!(
            dom.get(NodeId::from_raw(id)).map(|n| &n.data),
            Some(NodeData::Document)
        );
        if self_doc {
            (true, id, true)
        } else {
            let (rid, is_doc) = tree_root_info(dom, id);
            (false, rid, is_doc)
        }
    })?;
    if is_self_doc {
        return None;
    }
    if root_is_doc {
        return Some(root_id);
    }
    if let Some(owner_id) = get_owner_doc(scope, id).or_else(|| get_owner_doc(scope, root_id)) {
        let valid = with_dom(scope, |dom| {
            matches!(
                dom.get(NodeId::from_raw(owner_id)).map(|n| &n.data),
                Some(NodeData::Document)
            )
        })
        .unwrap_or(false);
        if valid {
            return Some(owner_id);
        }
    }
    Some(NodeId::DOCUMENT.to_raw())
}

/// Return `id`'s WHATWG node document (`id` itself if `Document`, else
/// [`owner_doc_id`]).
pub(crate) fn node_document_id(scope: &v8::PinScope, id: u32) -> Option<u32> {
    let is_doc = with_dom(scope, |dom| {
        matches!(
            dom.get(NodeId::from_raw(id)).map(|n| &n.data),
            Some(NodeData::Document)
        )
    })
    .unwrap_or(false);
    if is_doc {
        Some(id)
    } else {
        owner_doc_id(scope, id)
    }
}

/// Resolve `node.ownerDocument` as a wrapped native V8 `Document` object.
pub(crate) fn resolve_owner_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let doc_id = owner_doc_id(scope, id)?;
    wrap_node(scope, doc_id)
}

/// Propagate `doc_id` across `root_id` and all of its shadow-including
/// descendants in `DomWrapperCache.owner_docs`.
///
/// Fast-paths to a no-op when `doc_id == NodeId::DOCUMENT` and `owner_docs` is
/// empty so normal main-document DOM mutations pay zero traversal cost.
pub(crate) fn set_subtree_owner_doc(scope: &mut v8::PinScope, root_id: u32, doc_id: u32) {
    if doc_id == NodeId::DOCUMENT.to_raw()
        && scope
            .get_slot::<DomWrapperCache>()
            .is_none_or(|c| c.owner_docs.is_empty())
    {
        return;
    }
    let ids = with_dom(scope, |dom| {
        let mut out = Vec::new();
        let mut stack = vec![NodeId::from_raw(root_id)];
        while let Some(nid) = stack.pop() {
            if out.len() >= 200_000 {
                break;
            }
            out.push(nid.to_raw());
            let Some(node) = dom.get(nid) else {
                continue;
            };
            if let Some(el) = node.as_element() {
                if let Some(sr) = el.shadow_root {
                    stack.push(sr);
                }
            }
            let mut child = node.last_child;
            while let Some(cid) = child {
                stack.push(cid);
                child = dom.get(cid).and_then(|c| c.prev_sibling);
            }
        }
        out
    })
    .unwrap_or_default();
    for nid in ids {
        set_owner_doc(scope, nid, doc_id);
    }
}

/// Returns `true` when an active-document subtree contains a `<script>` or
/// `<link>` element that needs JS post-insertion loading (`onNodeInserted`).
pub(crate) fn has_active_loadable_tag(dom: &Dom, id: u32) -> bool {
    subtree_contains_tag(dom, id, "script") || subtree_contains_tag(dom, id, "link")
}

/// Fire `dom_hooks.registerNestedIframe(iframeDoc, node)` whenever an
/// `<iframe>` subtree is attached inside an iframe's native `HTMLDocument`,
/// keeping nested `outer.contentWindow[0]` / `.length` in sync without
/// leaking nested frames into the main window's `window[N]`.
pub(crate) fn notify_iframe_tree_inserted(scope: &mut v8::PinScope, inserted_ids: &[u32]) {
    for &id in inserted_ids {
        let info = with_dom(scope, |dom| {
            let doc_id = root_document_id(dom, id)?;
            if doc_id == NodeId::DOCUMENT.to_raw() {
                return None;
            }
            let has_iframe = subtree_contains_tag(dom, id, "iframe");
            Some((doc_id, has_iframe))
        })
        .flatten();
        let Some((doc_id, true)) = info else {
            continue;
        };
        if !is_iframe_doc(scope, doc_id) {
            continue;
        }
        if let (Some(doc_obj), Some(node_obj)) = (wrap_node(scope, doc_id), wrap_node(scope, id)) {
            call_hook_register_nested_iframe(scope, doc_obj.into(), node_obj.into());
        }
    }
}

/// Replace all children of arena document `doc_id` with the parsed HTML
/// document tree for `html`, guaranteeing `<html><head></head><body>...</body></html>`.
fn populate_document_from_html(dom: &mut Dom, doc_id: u32, html: &str) {
    let target = NodeId::from_raw(doc_id);
    for old_child in dom.children(target) {
        dom.detach(old_child);
    }
    let parsed = crate::html_parser::parse_html(html);
    for child in parsed.children(NodeId::DOCUMENT) {
        let merged = dom.merge_subtree(&parsed, child);
        dom.append_child(target, merged);
    }
    // Defensive guarantee that documentElement/head/body exist.
    let html_id = if let Some(h) = child_element_ids(dom, doc_id).first().copied() {
        NodeId::from_raw(h)
    } else {
        let h = dom.create_element(QualName::new("html"), Vec::new());
        dom.append_child(target, h);
        h
    };
    if find_first_tag_id(dom, doc_id, "head").is_none() {
        let head = dom.create_element(QualName::new("head"), Vec::new());
        if let Some(first) = dom.get(html_id).and_then(|n| n.first_child) {
            dom.insert_before(html_id, head, first);
        } else {
            dom.append_child(html_id, head);
        }
    }
    if find_first_tag_id(dom, doc_id, "body").is_none() {
        let body = dom.create_element(QualName::new("body"), Vec::new());
        dom.append_child(html_id, body);
    }
}

/// `_nativeDom.createIframeDocument(contentWindow?, html?) -> HTMLDocument`
pub(crate) fn native_create_iframe_document_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let cw_val = if args.length() >= 1 && args.get(0).is_object() {
        Some(args.get(0))
    } else {
        None
    };
    let html = if args.length() >= 2 && !args.get(1).is_null_or_undefined() {
        to_rust_string(scope, args.get(1)).unwrap_or_default()
    } else {
        String::new()
    };

    let Some(doc_id) = with_dom_mut(scope, |dom| {
        let id = alloc_detached_document_node(dom).to_raw();
        populate_document_from_html(dom, id, &html);
        id
    }) else {
        rv.set_null();
        return;
    };

    register_iframe_doc(scope, doc_id);
    let iface = if WebIdlStore::get_template(scope, InterfaceId::HtmlDocument).is_some() {
        InterfaceId::HtmlDocument
    } else {
        InterfaceId::Document
    };
    let Some(doc_obj) = WebIdlStore::new_instance(scope, iface, DomNodeState { node_id: doc_id })
    else {
        rv.set_null();
        return;
    };
    cache_wrapper(scope, doc_id, doc_obj);
    if let Some(cw) = cw_val {
        set_private(scope, doc_obj, PRIV_DOC_DEFAULT_VIEW, cw);
    }
    mark_layout_dirty(scope);
    rv.set(doc_obj.into());
}

/// `_nativeDom.setIframeDefaultView(doc, contentWindow)`
pub(crate) fn native_set_iframe_default_view_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        return;
    }
    let Some(doc_id) = try_node_id(scope, args.get(0)) else {
        return;
    };
    if doc_id == NodeId::DOCUMENT.to_raw() || !is_iframe_doc(scope, doc_id) {
        return;
    }
    if let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) {
        if args.get(1).is_object() {
            set_private(scope, doc_obj, PRIV_DOC_DEFAULT_VIEW, args.get(1));
        }
    }
}

/// `_nativeDom.setIframeDocumentHtml(doc, html)`
pub(crate) fn native_set_iframe_document_html_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        return;
    }
    let Some(doc_id) = try_node_id(scope, args.get(0)) else {
        return;
    };
    if doc_id == NodeId::DOCUMENT.to_raw() || !is_iframe_doc(scope, doc_id) {
        return;
    }
    let Some(html) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let has_nested_iframe = with_dom_mut(scope, |dom| {
        populate_document_from_html(dom, doc_id, &html);
        subtree_contains_tag(dom, doc_id, "iframe")
    })
    .unwrap_or(false);
    mark_layout_dirty(scope);
    if has_nested_iframe {
        if let Some(doc_obj) = wrap_node(scope, doc_id) {
            call_hook_register_nested_iframe(scope, doc_obj.into(), doc_obj.into());
        }
    }
}

/// `_nativeDom.addDynamicStylesheet(css)` — appends a dynamically loaded
/// `<link rel="stylesheet">` CSS text to `DomState` and refreshes CSS/layout.
pub(crate) fn native_add_dynamic_stylesheet_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 || args.get(0).is_null_or_undefined() {
        return;
    }
    let Some(css) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if css.is_empty() {
        return;
    }
    let _ = with_dom_state_mut(scope, |ds| ds.add_stylesheet(css));
}
