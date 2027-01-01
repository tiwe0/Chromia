//! Another document in the place of that of the page, for `document.open()`,
//! `write()` and `close()` of a page under CDP.

use deno_core::v8;

use super::iframe_doc::alloc_detached_document_node;
use crate::dom::NodeId;
use crate::html_parser::{Allowed, NewScripts, parse_html_into};
use crate::js_runtime::webidl::dom::arena_ops::{child_node_ids, with_dom_mut, with_dom_state_mut};
use crate::js_runtime::webidl::dom::node_mutations::{Place, Way, exchange};

/// Take everything out of the page.
pub(crate) fn empty_page(scope: &mut v8::PinScope) {
    put_into_page(scope, &[]);
}

/// Show the document `html` instead of what the page shows. Its scripts run
/// now, in their order, or never.
pub(crate) fn show_document(scope: &mut v8::PinScope, html: &str, runs_scripts: bool) {
    let allowed = Allowed {
        scripting: true,
        new_scripts: if runs_scripts {
            NewScripts::All
        } else {
            NewScripts::None
        },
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
    exchange(scope, Place::inside(page), &old, nodes, Way::Parser);
}
