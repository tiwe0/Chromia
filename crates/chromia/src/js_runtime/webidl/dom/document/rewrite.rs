//! A new document in place of the one that the page shows: what
//! `document.open()`, `write()` and `close()` do for clients of the DevTools
//! protocol.

use deno_core::v8;

use crate::dom::NodeId;
use crate::html_parser::{Allowed, NewScripts, parse_html_into};
use crate::js_runtime::webidl::dom::arena_ops::{child_node_ids, with_dom_mut, with_dom_state_mut};
use crate::js_runtime::webidl::dom::document::iframe_doc::alloc_detached_document_node;
use crate::js_runtime::webidl::dom::node_mutations::{Place, Way, exchange};
use crate::js_runtime::webidl::dom::spa_loader::written_document;

/// Take everything out of the page.
pub(crate) fn empty_page(scope: &mut v8::PinScope) {
    written_document::forget(scope);
    put_into_page(scope, &[]);
}

/// Show `html`, what has been written of a document so far. No script, frame,
/// style sheet or custom element in it starts before [`written_document::start`].
pub(crate) fn show_draft(scope: &mut v8::PinScope, html: &str) {
    let allowed = Allowed {
        scripting: true,
        new_scripts: NewScripts::All,
        shadow_roots: true,
    };
    let nodes = with_dom_mut(scope, |dom| {
        let document = alloc_detached_document_node(dom);
        parse_html_into(dom, document, html, allowed);
        let nodes = dom.children(document);
        for &node in &nodes {
            dom.detach(node);
        }
        dom.remove(document);
        nodes.into_iter().map(NodeId::to_raw).collect::<Vec<_>>()
    });
    put_into_page(scope, &nodes.unwrap_or_default());
}

fn put_into_page(scope: &mut v8::PinScope, nodes: &[u32]) {
    let page = NodeId::DOCUMENT.to_raw();
    let old = with_dom_state_mut(scope, |state| {
        state.forget_first_sheets();
        child_node_ids(&state.dom, page)
    });
    let old = old.unwrap_or_default();
    exchange(scope, Place::inside(page), &old, nodes, Way::Draft);
}
