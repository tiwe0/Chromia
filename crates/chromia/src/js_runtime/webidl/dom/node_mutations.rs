//! Changes of a tree: how nodes come into it, leave it and are copied, and who
//! hears of it. Every method and property that lets a script change a tree has
//! to use these functions, and not those of `Dom`.

use super::arena_ops::{HTML_NS, child_node_ids, with_dom, with_dom_mut, with_dom_state_mut};
use super::custom_elements::lifecycle;
use super::custom_elements::reactions::{self, outside_of_method, with_reactions};
use super::document::iframe_doc::{
    node_document_id, owner_doc_id, root_document_id, set_subtree_owner_doc,
};
use super::forms;
use super::iframe_realm;
use super::markup::Language;
use super::placement::{Call, Spot};
use super::spa_loader::{self, Turn};
use super::style_epoch::children_changed;
use super::wrapper::{
    emit_child_list_mo, get_owner_doc, has_owner_docs, is_iframe_doc, register_xml_doc, wrap_node,
    xml_content_type,
};
use crate::dom::node::{NodeData, QualName};
use crate::dom::{Dom, NodeId, ScriptKind};
use crate::layout::Gap;
use crate::perf_profile::{self, OpKind};
use deno_core::v8;

/// A place between two children of a node.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub parent: u32,
    pub previous: Option<u32>,
    pub next: Option<u32>,
}

impl Place {
    /// The place of all children of `parent`.
    pub(super) fn inside(parent: u32) -> Self {
        Self {
            parent,
            previous: None,
            next: None,
        }
    }

    /// The place before the child `next` of `parent`, or after the last child.
    pub(super) fn before(dom: &Dom, parent: u32, next: Option<u32>) -> Self {
        let previous = match next {
            Some(next) => dom.get(NodeId::from_raw(next)).and_then(|n| n.prev_sibling),
            None => dom.get(NodeId::from_raw(parent)).and_then(|n| n.last_child),
        };
        Self {
            parent,
            previous: previous.map(NodeId::to_raw),
            next,
        }
    }

    fn gap(self) -> Gap {
        Gap {
            parent: NodeId::from_raw(self.parent),
            previous: self.previous.map(NodeId::from_raw),
            next: self.next.map(NodeId::from_raw),
        }
    }

    /// The place of the node `id`, if it is in a tree.
    pub(super) fn of(dom: &Dom, id: u32) -> Option<Self> {
        let node = dom.get(NodeId::from_raw(id))?;
        Some(Self {
            parent: node.parent?.to_raw(),
            previous: node.prev_sibling.map(NodeId::to_raw),
            next: node.next_sibling.map(NodeId::to_raw),
        })
    }
}

// ---------------------------------------------------------------------------
// One change, and who hears of it
// ---------------------------------------------------------------------------

/// How nodes get to another place.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// By a method or property.
    Method,
    /// `document.write()`: each script runs before the parser goes on.
    Parser,
    /// A document that is not complete yet: nothing in it starts.
    Draft,
    /// `moveBefore()`: frames and scripts do not notice it.
    Move,
}

/// What hears of it when a tree comes into the page or leaves it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    CustomElement,
    Frame,
    /// A script that has not run yet, or a link to a stylesheet.
    Loadable,
}

/// The parts of some trees, in their order.
#[derive(Default)]
struct Parts {
    list: Vec<(Part, u32)>,
    has_style: bool,
}

impl Parts {
    fn of(dom: &Dom, roots: &[u32], has_custom_elements: bool) -> Self {
        let mut parts = Self::default();
        for &root in roots {
            for node in dom.shadow_including(NodeId::from_raw(root)) {
                let Some(el) = node.as_element() else {
                    continue;
                };
                let (is_html, tag) = (el.name.is_html(), &el.name.local);
                let part = if is_html && *tag == "iframe" {
                    Part::Frame
                } else if (is_html && *tag == "link") || (el.is_script() && !el.script_started) {
                    Part::Loadable
                } else if has_custom_elements && is_html && tag.contains('-') {
                    Part::CustomElement
                } else {
                    parts.has_style |= *tag == "style";
                    continue;
                };
                parts.list.push((part, node.id.to_raw()));
            }
        }
        parts
    }
}

/// Put `new` into the tree instead of `old`, the nodes that are at `place`, and
/// tell everybody of it.
pub(super) fn exchange(scope: &mut v8::PinScope, place: Place, old: &[u32], new: &[u32], way: Way) {
    let has_custom_elements = reactions::are_possible(scope);
    let changed = with_dom_state_mut(scope, |state| {
        let dom = &mut state.dom;
        let parent = NodeId::from_raw(place.parent);
        for &id in old {
            dom.move_cursors_out_of(NodeId::from_raw(id));
        }
        for &id in old {
            dom.detach(NodeId::from_raw(id));
        }
        for &id in new {
            let id = NodeId::from_raw(id);
            match place.next {
                Some(next) => dom.insert_before(parent, id, NodeId::from_raw(next)),
                None => dom.append_child(parent, id),
            }
        }
        let gone = Parts::of(dom, old, has_custom_elements);
        let came = Parts::of(dom, new, has_custom_elements);
        let document = root_document_id(dom, place.parent);
        // A script that was empty runs as soon as there is something in it.
        let parent = dom.get(parent).and_then(|node| node.as_element());
        let in_script = parent.is_some_and(|el| el.is_script() && !el.script_started);
        let has_style = gone.has_style || came.has_style;
        children_changed(state, place.gap(), old, new, has_style);
        (document, gone, came, in_script && !new.is_empty())
    });
    let Some((document, gone, came, in_script)) = changed else {
        return;
    };
    let page = NodeId::DOCUMENT.to_raw();
    // The document that they belong to, in which their tree need not be.
    let owner = match document {
        None if has_owner_docs(scope) => node_document_id(scope, place.parent),
        document => document,
    };
    if let Some(owner) = owner.filter(|&owner| owner != page) {
        for &id in old {
            set_subtree_owner_doc(scope, id, owner);
        }
    }
    emit_child_list_mo(scope, place.parent, new, old, place.previous, place.next);

    with_reactions(scope, |scope| {
        if let Some(owner) = owner {
            give_to(scope, owner, new, &came);
        }
        if let Some(document) = document {
            leave(scope, &gone, way);
            if document == page {
                enter_page(scope, &came, way);
            } else {
                enter_other_document(scope, document, &came, way);
            }
        }
        if in_script {
            outside_of_method(scope, |scope| {
                spa_loader::load(scope, place.parent, Turn::Loaded);
            });
        }
    });
}

/// The trees `nodes`, which have these parts, belong to `document` now.
fn give_to(scope: &mut v8::PinScope, document: u32, nodes: &[u32], parts: &Parts) {
    for &(part, id) in &parts.list {
        let from = get_owner_doc(scope, id).unwrap_or(NodeId::DOCUMENT.to_raw());
        if part == Part::CustomElement && from != document {
            lifecycle::adopted(scope, id, from, document);
        }
    }
    for &id in nodes {
        set_subtree_owner_doc(scope, id, document);
    }
}

fn leave(scope: &mut v8::PinScope, parts: &Parts, way: Way) {
    if way == Way::Move {
        return;
    }
    for &(part, id) in &parts.list {
        match part {
            Part::CustomElement => lifecycle::disconnected(scope, id),
            Part::Frame => iframe_realm::frame_left(scope, id),
            Part::Loadable => {}
        }
    }
}

fn enter_page(scope: &mut v8::PinScope, parts: &Parts, way: Way) {
    let _hp = perf_profile::scope(OpKind::DomNotifyInserted);
    for &(part, id) in &parts.list {
        match (way, part) {
            (Way::Method, Part::CustomElement) => lifecycle::connected(scope, id, true),
            (Way::Move, Part::CustomElement) => lifecycle::moved(scope, id, true),
            (Way::Parser, _) => start(scope, part, id, Turn::Now),
            _ => {}
        }
    }
    if way == Way::Method {
        for &(part, id) in &parts.list {
            if part != Part::CustomElement {
                start(scope, part, id, Turn::Loaded);
            }
        }
    }
}

/// Start everything in the page, whose document is complete now. Its scripts run
/// one after the other, modules and those with `defer` after the rest.
pub(super) fn start_page(scope: &mut v8::PinScope) {
    let has_custom_elements = reactions::are_possible(scope);
    let parts = with_dom(scope, |dom| {
        let page = NodeId::DOCUMENT.to_raw();
        let mut parts = Parts::of(dom, &[page], has_custom_elements).list;
        parts.sort_by_key(|&(_, id)| is_deferred(dom, id));
        parts
    });
    with_reactions(scope, |scope| {
        for (part, id) in parts.unwrap_or_default() {
            start(scope, part, id, Turn::InOrder);
        }
    });
}

fn is_deferred(dom: &Dom, id: u32) -> bool {
    let element = dom.get(NodeId::from_raw(id)).and_then(|n| n.as_element());
    element.is_some_and(|el| {
        let has = |name| el.attribute(name).is_some();
        let is_module = el.script_kind() == Some(ScriptKind::Module);
        let is_deferred = is_module || (has("src") && has("defer"));
        el.is_script() && is_deferred && !has("async")
    })
}

/// Let a part of the page do what it does when it comes there.
fn start(scope: &mut v8::PinScope, part: Part, id: u32, turn: Turn) {
    outside_of_method(scope, |scope| match part {
        Part::CustomElement if turn == Turn::InOrder => lifecycle::completed(scope, id),
        Part::CustomElement => lifecycle::connected(scope, id, true),
        Part::Frame => iframe_realm::frame_came(scope, NodeId::DOCUMENT.to_raw(), id),
        Part::Loadable => spa_loader::load(scope, id, turn),
    });
}

/// The document of a frame, or one without a window, where no script ever runs.
fn enter_other_document(scope: &mut v8::PinScope, document: u32, parts: &Parts, way: Way) {
    let has_window = is_iframe_doc(scope, document);
    for &(part, id) in &parts.list {
        match part {
            Part::CustomElement if way == Way::Move => lifecycle::moved(scope, id, has_window),
            Part::CustomElement => lifecycle::connected(scope, id, has_window),
            Part::Frame if has_window => iframe_realm::frame_came(scope, document, id),
            Part::Loadable if !has_window => {
                let _ = with_dom_mut(scope, |dom| dom.retire_script(NodeId::from_raw(id)));
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Insert, remove, replace
// ---------------------------------------------------------------------------

/// Take `node`, or what is in it if it is a fragment, away from where it is.
/// Returns the nodes that can go to another place now.
pub(super) fn take(scope: &mut v8::PinScope, node: u32, way: Way) -> Vec<u32> {
    let inside = with_dom(scope, |dom| {
        let is_fragment = matches!(
            dom.get(NodeId::from_raw(node))?.data,
            NodeData::DocumentFragment | NodeData::ShadowRoot { .. }
        );
        is_fragment.then(|| child_node_ids(dom, node))
    });
    let (place, nodes) = match inside.flatten() {
        Some(nodes) => (Some(Place::inside(node)), nodes),
        None => {
            let place = with_dom(scope, |dom| Place::of(dom, node));
            (place.flatten(), vec![node])
        }
    };
    if let Some(place) = place.filter(|_| !nodes.is_empty()) {
        exchange(scope, place, &nodes, &[], way);
    }
    nodes
}

/// Insert `node`, or what is in it if it is a fragment, into `parent` before
/// `next` or after the last child. Throws and returns false if it may not go
/// there.
pub(super) fn insert(
    scope: &mut v8::PinScope,
    parent: u32,
    node: u32,
    next: Option<u32>,
    call: Call,
) -> bool {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    if !call.allows(scope, parent, node, Spot::Before(next)) {
        return false;
    }
    let next = if next == Some(node) {
        next_of(scope, node)
    } else {
        next
    };
    with_reactions(scope, |scope| {
        let nodes = take(scope, node, Way::Method);
        let place = with_dom(scope, |dom| Place::before(dom, parent, next));
        if let Some(place) = place.filter(|_| !nodes.is_empty()) {
            exchange(scope, place, &[], &nodes, Way::Method);
        }
    });
    true
}

/// Put a new element of HTML into `parent` before `next` or after the last
/// child.
pub(super) fn insert_new(
    scope: &mut v8::PinScope,
    parent: u32,
    tag: &str,
    next: Option<u32>,
) -> Option<u32> {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    let new = new_element(scope, tag)?;
    let place = with_dom(scope, |dom| Place::before(dom, parent, next))?;
    exchange(scope, place, &[], &[new], Way::Method);
    Some(new)
}

/// An element of HTML that is in no tree yet.
pub(super) fn new_element(scope: &v8::PinScope, tag: &str) -> Option<u32> {
    let name = QualName::with_ns(HTML_NS, tag);
    with_dom_mut(scope, |dom| dom.create_element(name, Vec::new()).to_raw())
}

pub(super) fn next_of(scope: &v8::PinScope, id: u32) -> Option<u32> {
    with_dom(scope, |dom| Place::of(dom, id))??.next
}

pub(super) fn previous_of(scope: &v8::PinScope, id: u32) -> Option<u32> {
    with_dom(scope, |dom| Place::of(dom, id))??.previous
}

/// Take `node` out of its tree.
pub(super) fn remove(scope: &mut v8::PinScope, node: u32) {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    if let Some(place) = with_dom(scope, |dom| Place::of(dom, node)).flatten() {
        exchange(scope, place, &[node], &[], Way::Method);
    }
}

/// Take `node` out of its tree, and make it a node of `document`.
pub(super) fn adopt(scope: &mut v8::PinScope, node: u32, document: u32) {
    with_reactions(scope, |scope| {
        remove(scope, node);
        let has_custom_elements = reactions::are_possible(scope);
        let parts = with_dom(scope, |dom| Parts::of(dom, &[node], has_custom_elements));
        give_to(scope, document, &[node], &parts.unwrap_or_default());
    });
}

/// Put `node`, or what is in it if it is a fragment, in the place of `old`, a
/// child of `parent`. Throws and returns false if it may not go there.
pub(super) fn replace(
    scope: &mut v8::PinScope,
    parent: u32,
    old: u32,
    node: u32,
    call: Call,
) -> bool {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    if !call.allows(scope, parent, node, Spot::InsteadOf(old)) {
        return false;
    }
    if old == node {
        return insert(scope, parent, node, Some(node), call);
    }
    with_reactions(scope, |scope| {
        let nodes = take(scope, node, Way::Method);
        if let Some(place) = with_dom(scope, |dom| Place::of(dom, old)).flatten() {
            exchange(scope, place, &[old], &nodes, Way::Method);
        }
    });
    true
}

/// Put `node`, or what is in it if it is a fragment, in the place of all
/// children of `parent`. Throws and returns false if it may not go there.
pub(super) fn replace_all(scope: &mut v8::PinScope, parent: u32, node: u32, call: Call) -> bool {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    if !call.allows(scope, parent, node, Spot::Before(None)) {
        return false;
    }
    with_reactions(scope, |scope| {
        let old = with_dom(scope, |dom| child_node_ids(dom, parent)).unwrap_or_default();
        let new = if old.contains(&node) {
            // It goes with the others and comes back alone.
            vec![node]
        } else {
            take(scope, node, Way::Method)
        };
        exchange(scope, Place::inside(parent), &old, &new, Way::Method);
    });
    true
}

/// Put `new`, nodes that were made right now, in the place of all children of
/// `parent`.
pub(super) fn fill(scope: &mut v8::PinScope, parent: u32, new: &[u32]) {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    let old = with_dom(scope, |dom| child_node_ids(dom, parent)).unwrap_or_default();
    if !old.is_empty() || !new.is_empty() {
        exchange(scope, Place::inside(parent), &old, new, Way::Method);
    }
}

/// Make `text` the only child of `parent`, or nothing if it is empty.
pub(super) fn set_text(scope: &mut v8::PinScope, parent: u32, text: String) {
    let new = (!text.is_empty()).then(|| with_dom_mut(scope, |dom| dom.create_text(text)));
    let new = new.flatten().map(NodeId::to_raw);
    fill(scope, parent, new.as_slice());
}

pub(super) fn parent_of(scope: &v8::PinScope, id: u32) -> Option<u32> {
    let parent = with_dom(scope, |dom| dom.get(NodeId::from_raw(id))?.parent)?;
    parent.map(NodeId::to_raw)
}

// ---------------------------------------------------------------------------
// Copies
// ---------------------------------------------------------------------------

/// Copy a node for the document that it belongs to, like `cloneNode()`.
pub(super) fn clone_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: u32,
    deep: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let owner = owner_doc_id(scope, source);
    let in_page = Language::of(scope, source).scripting;
    let copy = copy_node(scope, source, deep, owner)?;
    if in_page {
        lifecycle::upgrade_all(scope, &[copy]);
    }
    if let Some(content_type) = xml_content_type(scope, source) {
        register_xml_doc(scope, copy, content_type);
    }
    wrap_node(scope, copy)
}

/// Copy a node for the document `owner`.
pub(super) fn copy_node(
    scope: &mut v8::PinScope,
    source: u32,
    deep: bool,
    owner: Option<u32>,
) -> Option<u32> {
    let mut fields = Vec::new();
    let copy = with_dom_mut(scope, |dom| {
        dom.copy(NodeId::from_raw(source), deep, |field, copy| {
            fields.push((field.to_raw(), copy.to_raw()));
        })
    })??;
    let copy = copy.to_raw();
    forms::copy_what_was_typed(scope, &fields);
    if let Some(owner) = owner {
        set_subtree_owner_doc(scope, copy, owner);
    }
    super::html_elements::mark_cloned_scripts_force_async(scope, copy);
    Some(copy)
}
