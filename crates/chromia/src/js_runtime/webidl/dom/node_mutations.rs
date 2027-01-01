//! Changes of a tree: how nodes come into it, leave it and are copied, and who
//! hears of it. Every method and property that lets a script change a tree has
//! to use these functions, and not those of `Dom`.

use super::arena_ops::{
    HTML_NS, child_node_ids, collect_custom_elements, is_in_active_document,
    mark_children_and_maybe_style_dirty, with_dom, with_dom_mut,
};
use super::custom_elements;
use super::document::iframe_doc::{
    node_document_id, notify_inserted_elsewhere, on_detached_from_doc, owner_doc_id,
    root_document_id, set_subtree_owner_doc,
};
use super::forms;
use super::iframe_realm;
use super::markup::Language;
use super::placement::{Call, Spot};
use super::spa_loader;
use super::wrapper::{emit_child_list_mo, register_xml_doc, wrap_node, xml_content_type};
use crate::dom::node::{NodeData, QualName};
use crate::dom::{Dom, NodeId};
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
// Insert, remove, replace
// ---------------------------------------------------------------------------

/// Put `new` into the tree instead of `old`, the nodes that are at `place`.
/// Returns whether this place is in the page. The caller tells custom elements,
/// frames and scripts of it.
pub(super) fn exchange(scope: &mut v8::PinScope, place: Place, old: &[u32], new: &[u32]) -> bool {
    let parent = NodeId::from_raw(place.parent);
    let (in_page, document) = with_dom_mut(scope, |dom| {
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
        (
            is_in_active_document(dom, place.parent),
            root_document_id(dom, place.parent),
        )
    })
    .unwrap_or_default();
    for &id in old {
        on_detached_from_doc(scope, id, document);
    }
    mark_children_and_maybe_style_dirty(scope, &[place.parent], old, new);
    emit_child_list_mo(scope, place.parent, new, old, place.previous, place.next);
    in_page
}

/// Nodes that have left the place where they were, for another one.
pub(super) struct Moving {
    /// The node, or what was in it if it is a fragment.
    pub nodes: Vec<u32>,
    from_page: bool,
}

impl Moving {
    /// Nodes that were made right now.
    fn new(nodes: Vec<u32>) -> Self {
        Self {
            nodes,
            from_page: false,
        }
    }

    pub(super) fn start(scope: &mut v8::PinScope, node: u32) -> Self {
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
        let from_page = match place {
            Some(place) if !nodes.is_empty() => exchange(scope, place, &nodes, &[]),
            _ => false,
        };
        Self { nodes, from_page }
    }

    /// Put the nodes into the tree instead of `old`, the nodes that are at
    /// `place`. Returns whether this place is in the page.
    pub(super) fn arrive(&self, scope: &mut v8::PinScope, place: Place, old: &[u32]) -> bool {
        let in_page = exchange(scope, place, old, &self.nodes);
        if let Some(document) = node_document_id(scope, place.parent) {
            for &id in &self.nodes {
                set_subtree_owner_doc(scope, id, document);
            }
        }
        in_page
    }

    /// Like `arrive`, and tell custom elements, frames and scripts of it.
    fn settle(self, scope: &mut v8::PinScope, place: Place, old: &[u32]) {
        let in_page = self.arrive(scope, place, old);
        for &id in old {
            notify_subtree_disconnected(scope, id, in_page);
        }
        self.finish(scope);
    }

    /// Tell custom elements, frames and scripts of the way.
    fn finish(self, scope: &mut v8::PinScope) {
        for &id in &self.nodes {
            notify_subtree_disconnected(scope, id, self.from_page);
        }
        notify_subtree_inserted(scope, &self.nodes, false);
    }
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
    let moving = Moving::start(scope, node);
    if moving.nodes.is_empty() {
        return true;
    }
    if let Some(place) = with_dom(scope, |dom| Place::before(dom, parent, next)) {
        moving.settle(scope, place, &[]);
    }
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
    Moving::new(vec![new]).settle(scope, place, &[]);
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
        let from_page = exchange(scope, place, &[node], &[]);
        notify_subtree_disconnected(scope, node, from_page);
    }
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
    let moving = Moving::start(scope, node);
    if let Some(place) = with_dom(scope, |dom| Place::of(dom, old)).flatten() {
        moving.settle(scope, place, &[old]);
    }
    true
}

/// Put `node`, or what is in it if it is a fragment, in the place of all
/// children of `parent`. Throws and returns false if it may not go there.
pub(super) fn replace_all(scope: &mut v8::PinScope, parent: u32, node: u32, call: Call) -> bool {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    if !call.allows(scope, parent, node, Spot::Before(None)) {
        return false;
    }
    let mut old = with_dom(scope, |dom| child_node_ids(dom, parent)).unwrap_or_default();
    let moving = if old.contains(&node) {
        // It goes with the others and comes back alone.
        Moving::new(vec![node])
    } else {
        let moving = Moving::start(scope, node);
        old.retain(|id| !moving.nodes.contains(id));
        moving
    };
    moving.settle(scope, Place::inside(parent), &old);
    true
}

/// Put `new`, nodes that were made right now, in the place of all children of
/// `parent`.
pub(super) fn fill(scope: &mut v8::PinScope, parent: u32, new: Vec<u32>) {
    let _hp = perf_profile::scope(OpKind::DomTreeMut);
    let old = with_dom(scope, |dom| child_node_ids(dom, parent)).unwrap_or_default();
    if !old.is_empty() || !new.is_empty() {
        Moving::new(new).settle(scope, Place::inside(parent), &old);
    }
}

/// Make `text` the only child of `parent`, or nothing if it is empty.
pub(super) fn set_text(scope: &mut v8::PinScope, parent: u32, text: String) {
    let new = (!text.is_empty()).then(|| with_dom_mut(scope, |dom| dom.create_text(text)));
    let new = new.flatten().map(NodeId::to_raw);
    fill(scope, parent, new.into_iter().collect());
}

// ---------------------------------------------------------------------------
// Who hears of it
// ---------------------------------------------------------------------------

/// What has to happen when a tree comes into the page.
#[derive(Default)]
struct Newcomers {
    custom_elements: Vec<u32>,
    has_iframe: bool,
    /// Scripts that have not run yet, and links to stylesheets.
    loadable: Vec<u32>,
}

impl Newcomers {
    fn of(dom: &Dom, root: u32) -> Self {
        let mut found = Self::default();
        for node in dom.shadow_including(NodeId::from_raw(root)) {
            let Some(el) = node.as_element() else {
                continue;
            };
            let is_html = el.name.is_html();
            if is_html && el.name.local.contains('-') {
                found.custom_elements.push(node.id.to_raw());
            } else if is_html && el.name.local == "iframe" {
                found.has_iframe = true;
            } else if (is_html && el.name.local == "link") || (el.is_script() && !el.script_started)
            {
                found.loadable.push(node.id.to_raw());
            }
        }
        found
    }
}

/// Fire post-insertion ecosystem hooks (custom element `connectedCallback`,
/// iframe `window[N]` registration, and dynamic `<script>` / `<link>` loading)
/// for each node ID in `inserted_ids` when connected to the active document,
/// plus nested-iframe registration for native iframe documents.
pub(super) fn notify_subtree_inserted(
    scope: &mut v8::PinScope,
    inserted_ids: &[u32],
    sync_scripts: bool,
) {
    let _hp = perf_profile::scope(OpKind::DomNotifyInserted);
    for &id in inserted_ids {
        let found = with_dom(scope, |dom| {
            is_in_active_document(dom, id).then(|| Newcomers::of(dom, id))
        });
        let Some(found) = found.flatten() else {
            continue;
        };
        for id in found.custom_elements {
            if let Some(el) = wrap_node(scope, id) {
                custom_elements::lifecycle::notify_connected(scope, el);
            }
        }
        if found.has_iframe
            && let Some(obj) = wrap_node(scope, id)
        {
            iframe_realm::register_appended_iframes(scope, obj);
        }
        for id in found.loadable {
            spa_loader::load(scope, id, sync_scripts);
        }
    }
    // A script that was empty runs as soon as there is something in it.
    if let Some(parent) = inserted_ids.first().and_then(|&id| parent_of(scope, id)) {
        spa_loader::script_changed(scope, parent);
    }
    notify_inserted_elsewhere(scope, inserted_ids);
}

pub(super) fn parent_of(scope: &v8::PinScope, id: u32) -> Option<u32> {
    let parent = with_dom(scope, |dom| dom.get(NodeId::from_raw(id))?.parent)?;
    parent.map(NodeId::to_raw)
}

/// Fire `disconnectedCallback` for any custom elements inside `removed_id`
/// when `removed_id` was previously connected to the document.
pub(super) fn notify_subtree_disconnected(
    scope: &mut v8::PinScope,
    removed_id: u32,
    was_connected: bool,
) {
    if !was_connected {
        return;
    }
    iframe_realm::close_frames_in(scope, removed_id);
    let ces = with_dom(scope, |dom| collect_custom_elements(dom, removed_id)).unwrap_or_default();
    for ce_id in ces {
        if let Some(el) = wrap_node(scope, ce_id) {
            custom_elements::lifecycle::notify_disconnected(scope, el);
        }
    }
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
        custom_elements::lifecycle::upgrade_all(scope, &[copy]);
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
