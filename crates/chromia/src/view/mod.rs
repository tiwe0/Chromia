//! What a reader of the page sees.
//!
//! Every text that leaves the engine is written here: `innerText`, the text of
//! the page, of an extracted field and of a located element. All of them
//! follow the styles of the page, so hidden parts stay out, and boxes next to
//! each other do not run together.

mod lines;
mod text;
mod walk;

use std::cell::RefCell;
use std::sync::Arc;

use deno_core::{JsRuntime, OpState, v8};

use crate::css_values::types::display::{Display, Position};
use crate::dom::Dom;
use crate::dom::node::NodeId;
use crate::js_runtime::state::{DomState, root_document_id};
use crate::js_runtime::webidl::cssom::media_query::MediaEnv;
use crate::js_runtime::webidl::dom::wrapper::is_iframe_doc;
use crate::layout::CompiledLayoutRuleIndex;
use crate::page::Page;
use text::{compact, text_of};
use walk::{Rendered, Tree, is_html};

#[cfg(test)]
mod tests;

/// One document and the styles it is read with.
struct Reader<'a> {
    dom: &'a Dom,
    document: NodeId,
    rules: Arc<CompiledLayoutRuleIndex>,
    media: MediaEnv,
}

impl Reader<'_> {
    /// Run `f` with a reader of the document that `node` belongs to. `None`
    /// if it belongs to none.
    fn with<T>(
        op_state: &RefCell<OpState>,
        node: NodeId,
        f: impl FnOnce(&Reader<'_>) -> T,
    ) -> Option<T> {
        let media = MediaEnv::from_op_state(&op_state.borrow());
        let mut op_state = op_state.borrow_mut();
        let state = op_state.try_borrow_mut::<DomState>()?;
        let document = root_document_id(&state.dom, node)?;
        state.ensure_doc_rules(document, &media);
        let rules = state.readers_index_for(document)?;
        Some(f(&Reader {
            dom: &state.dom,
            document,
            rules,
            media,
        }))
    }

    /// Walk what is below `node`, if the page shows it.
    fn below(&self, node: NodeId, tree: Tree) -> Option<Rendered<'_>> {
        let mut walk = self.walk(tree)?;
        walk.go_to(node).map(|()| walk)
    }

    fn walk(&self, tree: Tree) -> Option<Rendered<'_>> {
        let document = self.dom.get(self.document)?;
        let walk = Rendered::of(self.dom, document, tree, &self.rules, &self.media);
        Some(walk)
    }

    /// Text below each of `nodes` as a person sees it. For an element that the page
    /// does not show, its text all the same: the caller asked for it. Elements with
    /// the same ancestors cost the least.
    fn texts(&self, nodes: impl IntoIterator<Item = NodeId>) -> impl Iterator<Item = String> {
        let mut walk = self.walk(Tree::Flat);
        nodes.into_iter().map(move |node| {
            if let Some(steps) = &mut walk
                && steps.go_to(node).is_some()
                && !steps.is_folded()
            {
                return compact(&text_of(steps));
            }
            compact(&self.dom.text_content(node))
        })
    }

    fn body(&self) -> NodeId {
        self.dom
            .preorder(NodeId::DOCUMENT)
            .find(|node| node.as_element().is_some_and(|el| is_html(el, "body")))
            .map_or(NodeId::DOCUMENT, |node| node.id)
    }
}

/// `innerText` of the element `node`: of an element that is not on a page, its
/// text content.
pub(crate) fn inner_text(scope: &v8::PinScope, node: u32) -> String {
    let node = NodeId::from_raw(node);
    let op_state = JsRuntime::op_state_from(scope);
    let has_window = |id: NodeId| id == NodeId::DOCUMENT || is_iframe_doc(scope, id.to_raw());
    Reader::with(&op_state, node, |reader| {
        let mut steps = reader.below(node, Tree::Light)?;
        has_window(reader.document).then(|| text_of(&mut steps))
    })
    .flatten()
    .unwrap_or_else(|| {
        let op_state = op_state.borrow();
        op_state
            .try_borrow::<DomState>()
            .map(|state| state.dom.text_content(node))
            .unwrap_or_default()
    })
}

/// Text of each of the elements `nodes` as a person reads it, `None` for a node that
/// is not part of a document. There are fewer if the scripts of the page must stop.
pub(crate) fn element_texts(scope: &v8::PinScope, nodes: &[u32]) -> Vec<Option<String>> {
    let op_state = JsRuntime::op_state_from(scope);
    let mut texts = Vec::with_capacity(nodes.len());
    while let Some(&first) = nodes.get(texts.len())
        && !scope.is_execution_terminating()
    {
        let rest = nodes[texts.len()..]
            .iter()
            .map(|node| NodeId::from_raw(*node));
        let read = Reader::with(&op_state, NodeId::from_raw(first), |reader| {
            let is_here = |node: &NodeId| {
                root_document_id(reader.dom, *node) == Some(reader.document)
                    && !scope.is_execution_terminating()
            };
            texts.extend(reader.texts(rest.take_while(is_here)).map(Some));
        });
        if read.is_none() {
            texts.push(None);
        }
    }
    texts
}

/// Text of the page as a person reads it.
pub(crate) fn page_text(page: &mut Page) -> String {
    let op_state = page.event_loop().runtime_mut().op_state();
    Reader::with(&op_state, NodeId::DOCUMENT, |reader| {
        reader.texts([reader.body()]).next()
    })
    .flatten()
    .unwrap_or_default()
}

/// `offsetParent` of the element `node`
/// (<https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetparent>).
pub(crate) fn offset_parent(scope: &v8::PinScope, node: u32) -> Option<u32> {
    let node = NodeId::from_raw(node);
    let op_state = JsRuntime::op_state_from(scope);
    Reader::with(&op_state, node, |reader| {
        let steps = reader.below(node, Tree::Light)?;
        let is_named = |el, tags: &[&str]| tags.iter().any(|tag| is_html(el, tag));
        let mut path = steps.path();
        let (_, el, style) = path.next()?;
        let is_in_flow = style.position == Position::Static;
        if style.display == Display::Contents
            || style.position == Position::Fixed
            || is_named(el, &["html", "body"])
        {
            return None;
        }
        let parent = path.find(|(_, el, style)| {
            style.display != Display::Contents
                && (style.position != Position::Static
                    || is_named(el, &["body"])
                    || is_in_flow && is_named(el, &["td", "th", "table"]))
        });
        parent.map(|(node, ..)| node.id.to_raw())
    })
    .flatten()
}
