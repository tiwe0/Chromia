//! Unified per-isolate [`DomWrapperCache`], `DomNodeState`, canonical
//! `window.document`, `wrap_node`, O(1) `try_node_id`, and warm-reuse reset.
//!
//! **GC Safety Invariant**: `DomWrapperCache` holds the objects of the nodes in
//! the page, and refers weakly to all others (see [`super::wrapper_life`]). All
//! strong JS object edges (`document`, `ShadowRoot.host`,
//! `HTMLTemplateElement.content`, etc.) live in `v8::Private` slots on V8
//! objects so V8's GC traces and reclaims cycles naturally.

use super::arena_ops::{with_dom, with_dom_mut};
use super::tag_dispatch::element_interface_id;
use super::wrapper_life::{self, NodeObject, Trees};
use crate::dom::NodeId;
use crate::dom::node::NodeData;
use crate::js_runtime::webidl::builder::{get_private, set_private};
use crate::js_runtime::webidl::observers::{
    DirectMutation, has_active_mutation_observers, notify_mutation_direct,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::collections::{HashMap, HashSet};

/// `v8::Private` key pinning the canonical `HTMLDocument` instance on `globalThis`.
pub const PRIV_WIN_DOCUMENT: &str = "__bo_win_document__";
/// `v8::Private` key holding a `ShadowRoot`'s host `Element` wrapper.
pub const PRIV_SHADOW_HOST: &str = "__bo_shadow_host__";
/// `v8::Private` key caching `[SameObject]` `HTMLTemplateElement.content`.
pub const PRIV_TEMPLATE_CONTENT: &str = "__bo_template_content__";

/// Pure-POD Rust state attached to every arena-backed native DOM `Node` wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomNodeState {
    pub node_id: u32,
}

/// Per-isolate wrapper cache and transient DOM metadata.
#[derive(Default)]
pub struct DomWrapperCache {
    /// The live V8 wrapper object of each arena `NodeId` (`u32`).
    pub(super) objects: HashMap<u32, NodeObject>,
    pub(super) trees: Trees,
    /// The context of the page.
    pub(super) realm: Option<v8::Global<v8::Context>>,
    /// Per-element scroll offsets `(scroll_top, scroll_left)`.
    pub scroll_state: HashMap<u32, (f64, f64)>,
    /// Currently focused `document.activeElement` `NodeId`, if explicitly focused.
    pub active_element: Option<u32>,
    /// Script-assigned `document.domain` override.
    pub domain_override: Option<String>,
    /// Script-assigned `document.designMode` (`"on"` / `"off"`).
    pub design_mode: Option<String>,
    /// Override for `document.readyState`.
    pub ready_state: Option<String>,
    /// Override for `document.referrer`.
    pub referrer: Option<String>,
    /// Arena `NodeId`s of native iframe `HTMLDocument`s (distinct from `NodeId::DOCUMENT`).
    pub iframe_docs: HashSet<u32>,
    /// Content types of the `XMLDocument`s, by arena `NodeId`.
    pub xml_docs: HashMap<u32, &'static str>,
    /// Detached node `NodeId` -> owning non-main `Document` `NodeId` (for `ownerDocument`).
    pub owner_docs: HashMap<u32, u32>,
}

impl DomWrapperCache {
    /// Ensure a [`DomWrapperCache`] exists in the current isolate slot.
    pub fn ensure(scope: &mut v8::PinScope) {
        if scope.get_slot::<Self>().is_none() {
            let page = scope.get_current_context();
            scope.set_slot(Self {
                realm: Some(v8::Global::new(scope, page)),
                ..Self::default()
            });
            wrapper_life::watch(scope);
        }
    }
}

/// O(1) Rust extraction of a native DOM `Node`'s arena `NodeId`.
///
/// Returns `None` for non-nodes or detached non-arena `Attr` objects.
pub fn try_node_id(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<u32> {
    WebIdlStore::with_state::<DomNodeState, _>(scope, val, InterfaceId::Node, |s| s.node_id)
}

/// Convenience `i32` variant of [`try_node_id`].
pub fn try_node_id_i32(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<i32> {
    try_node_id(scope, val).map(|id| id as i32)
}

/// Insert or update a wrapper mapping in [`DomWrapperCache`].
pub fn cache_wrapper(scope: &mut v8::PinScope, node_id: u32, obj: v8::Local<v8::Object>) {
    DomWrapperCache::ensure(scope);
    let object = NodeObject::Held(v8::Global::new(scope, obj));
    if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
        cache.objects.insert(node_id, object);
    }
}

/// Look up an existing live wrapper in [`DomWrapperCache`], pruning if collected.
pub fn get_cached_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let found = scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.objects.get(&node_id))
        .map(|object| object.local(scope));
    match found {
        Some(Some(local)) => Some(local),
        Some(None) => {
            if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
                c.objects.remove(&node_id);
            }
            None
        }
        None => None,
    }
}

/// Read `(scroll_top, scroll_left)` for `node_id` (default `(0.0, 0.0)`).
pub fn get_scroll(scope: &v8::PinScope, node_id: u32) -> (f64, f64) {
    scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.scroll_state.get(&node_id).copied())
        .unwrap_or((0.0, 0.0))
}

/// Store `(scroll_top, scroll_left)` for `node_id`.
pub fn set_scroll(scope: &mut v8::PinScope, node_id: u32, top: f64, left: f64) {
    DomWrapperCache::ensure(scope);
    if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
        c.scroll_state
            .insert(node_id, (top.max(0.0), left.max(0.0)));
    }
}

/// Register `doc_id` as an iframe `HTMLDocument` in [`DomWrapperCache`].
pub fn register_iframe_doc(scope: &mut v8::PinScope, doc_id: u32) {
    DomWrapperCache::ensure(scope);
    if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
        c.iframe_docs.insert(doc_id);
    }
}

/// Returns `true` iff `doc_id` is a registered native iframe `HTMLDocument`.
pub fn is_iframe_doc(scope: &v8::PinScope, doc_id: u32) -> bool {
    scope
        .get_slot::<DomWrapperCache>()
        .is_some_and(|c| c.iframe_docs.contains(&doc_id))
}

/// Register `doc_id` as an `XMLDocument` with this `contentType`.
pub fn register_xml_doc(scope: &mut v8::PinScope, doc_id: u32, content_type: &'static str) {
    DomWrapperCache::ensure(scope);
    if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
        c.xml_docs.insert(doc_id, content_type);
    }
}

/// Whether there is any `XMLDocument`.
pub fn has_xml_docs(scope: &v8::PinScope) -> bool {
    scope
        .get_slot::<DomWrapperCache>()
        .is_some_and(|c| !c.xml_docs.is_empty())
}

/// Whether there are nodes that belong to another document than the page.
pub fn has_owner_docs(scope: &v8::PinScope) -> bool {
    scope
        .get_slot::<DomWrapperCache>()
        .is_some_and(|c| !c.owner_docs.is_empty())
}

/// `contentType` of the `XMLDocument` `doc_id`, `None` for other documents.
pub fn xml_content_type(scope: &v8::PinScope, doc_id: u32) -> Option<&'static str> {
    let cache = scope.get_slot::<DomWrapperCache>()?;
    cache.xml_docs.get(&doc_id).copied()
}

/// Record the owning document `doc_id` for a detached node `node_id`.
/// Main-document (`NodeId::DOCUMENT`) nodes are the default and need no map entry.
pub fn set_owner_doc(scope: &mut v8::PinScope, node_id: u32, doc_id: u32) {
    if doc_id == NodeId::DOCUMENT.to_raw() {
        if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
            c.owner_docs.remove(&node_id);
        }
        return;
    }
    DomWrapperCache::ensure(scope);
    if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
        c.owner_docs.insert(node_id, doc_id);
    }
}

/// Read the explicitly recorded owning non-main document `NodeId` for `node_id`.
pub fn get_owner_doc(scope: &v8::PinScope, node_id: u32) -> Option<u32> {
    scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.owner_docs.get(&node_id).copied())
}

/// The `DocumentFragment` that is the content of a `<template>`. The parser
/// makes it with the element, and this does for one that a script created.
pub fn get_or_create_template_content_id(scope: &mut v8::PinScope, tpl_id: u32) -> Option<u32> {
    with_dom_mut(scope, |dom| {
        let template = NodeId::from_raw(tpl_id);
        let content = dom.template_content(template).unwrap_or_else(|| {
            let fragment = dom.create_document_fragment();
            dom.set_template_content(template, fragment);
            fragment
        });
        content.to_raw()
    })
}

/// Return (or lazily create and pin in `PRIV_WIN_DOCUMENT`) the canonical
/// `HTMLDocument` instance for the current Window context.
pub fn get_or_create_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_DOCUMENT)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let iface = if WebIdlStore::is_registered(scope, InterfaceId::HtmlDocument) {
        InterfaceId::HtmlDocument
    } else if WebIdlStore::is_registered(scope, InterfaceId::Document) {
        InterfaceId::Document
    } else {
        InterfaceId::Node
    };
    let doc = WebIdlStore::new_instance(
        scope,
        iface,
        DomNodeState {
            node_id: NodeId::DOCUMENT.to_raw(),
        },
    )?;
    set_private(scope, global, PRIV_WIN_DOCUMENT, doc.into());
    cache_wrapper(scope, NodeId::DOCUMENT.to_raw(), doc);
    Some(doc)
}

/// The document of the window that `scope` runs in.
pub(crate) fn document_of_window(scope: &mut v8::PinScope) -> u32 {
    let window = scope.get_current_context().global(scope);
    get_private(scope, window, PRIV_WIN_DOCUMENT)
        .and_then(|document| try_node_id(scope, document))
        .unwrap_or(NodeId::DOCUMENT.to_raw())
}

enum ResolvedNodeKind {
    Document,
    Text,
    Comment,
    DocumentType,
    DocumentFragment,
    ShadowRoot { host_id: u32 },
    ProcessingInstruction,
    Element(InterfaceId),
}

fn resolve_node_kind(scope: &v8::PinScope, node_id: u32) -> Option<ResolvedNodeKind> {
    with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(node_id))?;
        Some(match &node.data {
            NodeData::Document => ResolvedNodeKind::Document,
            NodeData::Text(_) => ResolvedNodeKind::Text,
            NodeData::Comment(_) => ResolvedNodeKind::Comment,
            NodeData::DocumentType { .. } => ResolvedNodeKind::DocumentType,
            NodeData::DocumentFragment => ResolvedNodeKind::DocumentFragment,
            NodeData::ShadowRoot { host, .. } => ResolvedNodeKind::ShadowRoot {
                host_id: host.to_raw(),
            },
            NodeData::ProcessingInstruction { .. } => ResolvedNodeKind::ProcessingInstruction,
            NodeData::Element(el) => ResolvedNodeKind::Element(element_interface_id(
                el.name.ns.as_deref(),
                &el.name.local,
            )),
        })
    })
    .flatten()
}

/// Resolve an available `InterfaceId` walking up `parent()` if a subclass
/// template has not been registered yet.
fn pick_registered_iface(scope: &v8::PinScope, mut desired: InterfaceId) -> InterfaceId {
    loop {
        if WebIdlStore::is_registered(scope, desired) {
            return desired;
        }
        match desired.parent() {
            Some(p) => desired = p,
            None => return desired,
        }
    }
}

/// Wrap an arena `NodeId` (`u32`) into its canonical native V8 DOM wrapper,
/// returning the cached live wrapper if still alive (`===` identity preserved)
/// or allocating and caching a fresh wrapper of the exact WebIDL subtype.
pub fn wrap_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    // Check weak wrapper cache BEFORE `NodeId::DOCUMENT` special-casing so
    // cross-realm calls (e.g. a moved iframe element reading `.ownerDocument`
    // inside `child_ctx`) return the canonical main `window.document` wrapper.
    if let Some(existing) = get_cached_wrapper(scope, node_id) {
        crate::perf_profile::record_op_hit(crate::perf_profile::OpKind::V8WrapNodeHit);
        return Some(existing);
    }
    let _hp_miss = crate::perf_profile::scope(crate::perf_profile::OpKind::V8WrapNodeMiss);
    if node_id == NodeId::DOCUMENT.to_raw() {
        return get_or_create_document(scope);
    }
    let kind = resolve_node_kind(scope, node_id)?;
    let (desired_iface, shadow_host) = match kind {
        // `node_id == NodeId::DOCUMENT` is already handled above; iframe
        // documents wrap as `HTMLDocument`, while detached `new Document()`
        // wraps as `Document`, and neither aliases main `window.document`.
        ResolvedNodeKind::Document => {
            let iface = if is_iframe_doc(scope, node_id) {
                InterfaceId::HtmlDocument
            } else if xml_content_type(scope, node_id).is_some() {
                InterfaceId::XmlDocument
            } else {
                InterfaceId::Document
            };
            (iface, None)
        }
        ResolvedNodeKind::Text => (InterfaceId::Text, None),
        ResolvedNodeKind::Comment => (InterfaceId::Comment, None),
        ResolvedNodeKind::DocumentType => (InterfaceId::DocumentType, None),
        ResolvedNodeKind::DocumentFragment => (InterfaceId::DocumentFragment, None),
        ResolvedNodeKind::ShadowRoot { host_id } => (InterfaceId::ShadowRoot, Some(host_id)),
        ResolvedNodeKind::ProcessingInstruction => (InterfaceId::ProcessingInstruction, None),
        ResolvedNodeKind::Element(iface) => (iface, None),
    };

    let iface = pick_registered_iface(scope, desired_iface);
    let obj = WebIdlStore::new_instance(scope, iface, DomNodeState { node_id })?;
    cache_wrapper(scope, node_id, obj);

    if let Some(host_id) = shadow_host
        && let Some(host_obj) = wrap_node(scope, host_id)
    {
        set_private(scope, obj, PRIV_SHADOW_HOST, host_obj.into());
    }

    Some(obj)
}

/// Clear all per-document caches in [`DomWrapperCache`] on warm page reuse or
/// `replace_dom`, re-seeding `NodeId::DOCUMENT` with the canonical
/// `PRIV_WIN_DOCUMENT` instance if present.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
        cache.objects.clear();
        cache.trees.clear();
        cache.scroll_state.clear();
        cache.active_element = None;
        cache.domain_override = None;
        cache.design_mode = None;
        cache.ready_state = None;
        cache.referrer = None;
        cache.iframe_docs.clear();
        cache.xml_docs.clear();
        cache.owner_docs.clear();
    }
    let global = scope.get_current_context().global(scope);
    if let Some(doc_val) = get_private(scope, global, PRIV_WIN_DOCUMENT)
        && let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(doc_val)
    {
        cache_wrapper(scope, NodeId::DOCUMENT.to_raw(), doc_obj);
    }
}

/// Emit a direct Rust `"childList"` MutationObserver record for `target_id`
/// when any MutationObserver is active (shared across `node_mutations` and
/// `element_manip`).
pub(super) fn emit_child_list_mo(
    scope: &mut v8::PinScope,
    target_id: u32,
    added_ids: &[u32],
    removed_ids: &[u32],
    prev_sib_id: Option<u32>,
    next_sib_id: Option<u32>,
) {
    if !has_active_mutation_observers(scope) || (added_ids.is_empty() && removed_ids.is_empty()) {
        return;
    }
    let Some(target) = wrap_node(scope, target_id) else {
        return;
    };
    let added_nodes: Vec<v8::Local<v8::Value>> = added_ids
        .iter()
        .filter_map(|&id| wrap_node(scope, id).map(Into::into))
        .collect();
    let removed_nodes: Vec<v8::Local<v8::Value>> = removed_ids
        .iter()
        .filter_map(|&id| wrap_node(scope, id).map(Into::into))
        .collect();
    let previous_sibling = prev_sib_id.and_then(|id| wrap_node(scope, id).map(Into::into));
    let next_sibling = next_sib_id.and_then(|id| wrap_node(scope, id).map(Into::into));
    notify_mutation_direct(
        scope,
        DirectMutation {
            record_type: "childList",
            target_node_id: target_id as i32,
            target: target.into(),
            added_nodes,
            removed_nodes,
            previous_sibling,
            next_sibling,
            attribute_name: None,
            attribute_namespace: None,
            old_value: None,
        },
    );
}
