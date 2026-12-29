//! Unified per-isolate [`DomWrapperCache`], `DomNodeState`, canonical
//! `window.document`, `wrap_node`, O(1) `try_node_id`, warm-reuse reset, and
//! zero-leak JS ecosystem hook binding (`__bo_bind_dom_hooks`).
//!
//! **GC Safety Invariant**: `DomWrapperCache` stores ONLY `v8::Weak<v8::Object>`
//! handles — NEVER `v8::Global`. All strong JS object edges (`document`,
//! `ShadowRoot.host`, `HTMLTemplateElement.content`, `dom_hooks`, etc.) live
//! in `v8::Private` slots on V8 objects so V8's GC traces and reclaims cycles
//! naturally.

use super::arena_ops::{is_svg_tag, with_dom, with_dom_mut, SVG_NS};
use super::document::iframe_doc::{
    native_add_dynamic_stylesheet_cb, native_create_iframe_document_cb,
    native_set_iframe_default_view_cb, native_set_iframe_document_html_cb,
};
use crate::dom::node::NodeData;
use crate::dom::NodeId;
use crate::js_runtime::native_fns::IframeRealmStore;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, install_transient_hook, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::observers::{
    has_active_mutation_observers, notify_mutation_direct, DirectMutation,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};
use std::collections::{HashMap, HashSet};

/// `v8::Private` key pinning the canonical `HTMLDocument` instance on `globalThis`.
pub const PRIV_WIN_DOCUMENT: &str = "__bo_win_document__";
/// `v8::Private` key holding the JS ecosystem callback bag on `globalThis`.
pub const PRIV_DOM_HOOKS: &str = "__bo_dom_hooks_bag__";
/// `v8::Private` key holding a `ShadowRoot`'s host `Element` wrapper.
pub const PRIV_SHADOW_HOST: &str = "__bo_shadow_host__";
/// `v8::Private` key caching `[SameObject]` `HTMLTemplateElement.content`.
pub const PRIV_TEMPLATE_CONTENT: &str = "__bo_template_content__";

const HOOK_BIND_DOM_HOOKS: &str = "__bo_bind_dom_hooks";
const HOOK_BIND_DOM_HOOKS_DEFERRED: &str = "__bo_bind_dom_hooks_deferred";

/// Pure-POD Rust state attached to every arena-backed native DOM `Node` wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomNodeState {
    pub node_id: u32,
}

/// Per-isolate weak wrapper cache and transient DOM metadata (ZERO `v8::Global`).
#[derive(Default)]
pub struct DomWrapperCache {
    /// Weak map from arena `NodeId` (`u32`) to its live V8 wrapper object.
    wrappers: HashMap<u32, v8::Weak<v8::Object>>,
    /// Per-element scroll offsets `(scroll_top, scroll_left)`.
    pub scroll_state: HashMap<u32, (f64, f64)>,
    /// `<template>` element `NodeId` -> inert content `DocumentFragment` `NodeId`.
    pub template_contents: HashMap<u32, u32>,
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
    /// Detached node `NodeId` -> owning non-main `Document` `NodeId` (for `ownerDocument`).
    pub owner_docs: HashMap<u32, u32>,
}

impl DomWrapperCache {
    /// Ensure a [`DomWrapperCache`] exists in the current isolate slot.
    pub fn ensure(scope: &mut v8::PinScope) {
        if scope.get_slot::<Self>().is_none() {
            scope.set_slot(Self::default());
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

/// Insert or update a weak wrapper mapping in [`DomWrapperCache`].
pub fn cache_wrapper(scope: &mut v8::PinScope, node_id: u32, obj: v8::Local<v8::Object>) {
    DomWrapperCache::ensure(scope);
    let weak = v8::Weak::new(scope, obj);
    if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
        cache.wrappers.insert(node_id, weak);
    }
}

/// Look up an existing live wrapper in [`DomWrapperCache`], pruning if collected.
pub fn get_cached_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let found = scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.wrappers.get(&node_id))
        .map(|w| w.to_local(scope));
    match found {
        Some(Some(local)) => Some(local),
        Some(None) => {
            if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
                c.wrappers.remove(&node_id);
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

/// Read mapped `<template>` `.content` `DocumentFragment` `NodeId`, if any.
pub fn get_template_content_id(scope: &v8::PinScope, tpl_id: u32) -> Option<u32> {
    scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.template_contents.get(&tpl_id).copied())
}

/// Record `<template>` `.content` `DocumentFragment` `NodeId`.
pub fn set_template_content_id(scope: &mut v8::PinScope, tpl_id: u32, frag_id: u32) {
    DomWrapperCache::ensure(scope);
    if let Some(c) = scope.get_slot_mut::<DomWrapperCache>() {
        c.template_contents.insert(tpl_id, frag_id);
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

/// Return (or lazily create + adopt parser children into) the inert
/// `DocumentFragment` `NodeId` backing `<template>.content`.
pub fn get_or_create_template_content_id(scope: &mut v8::PinScope, tpl_id: u32) -> Option<u32> {
    if let Some(existing) = get_template_content_id(scope, tpl_id) {
        let valid = with_dom(scope, |dom| {
            matches!(
                dom.get(NodeId::from_raw(existing)).map(|n| &n.data),
                Some(NodeData::DocumentFragment)
            )
        })
        .unwrap_or(false);
        if valid {
            return Some(existing);
        }
    }
    let frag_id = with_dom_mut(scope, |dom| {
        let frag = dom.create_document_fragment();
        let raw_kids = dom.children(NodeId::from_raw(tpl_id));
        for kid in raw_kids {
            dom.append_child(frag, kid);
        }
        frag.to_raw()
    })?;
    set_template_content_id(scope, tpl_id, frag_id);
    Some(frag_id)
}

/// Return (or lazily create and pin in `PRIV_WIN_DOCUMENT`) the canonical
/// `HTMLDocument` instance for the current Window context.
pub fn get_or_create_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_DOCUMENT) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let iface = if WebIdlStore::get_template(scope, InterfaceId::HtmlDocument).is_some() {
        InterfaceId::HtmlDocument
    } else if WebIdlStore::get_template(scope, InterfaceId::Document).is_some() {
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

/// Apply JS tag-specific subclass prototype (`HTMLDivElement.prototype`,
/// `HTMLCanvasElement.prototype`, `SVGSVGElement.prototype`, etc.) from the
/// private `dom_hooks` bag if present.
pub fn apply_tag_prototype(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    tag_lower: &str,
    is_svg: bool,
) {
    let global = scope.get_current_context().global(scope);
    let Some(bag_val) = get_private(scope, global, PRIV_DOM_HOOKS) else {
        return;
    };
    let Ok(bag) = v8::Local::<v8::Object>::try_from(bag_val) else {
        return;
    };
    let map_key = if is_svg { "svgTagProtos" } else { "tagProtos" };
    let Some(map_val) = get_prop(scope, bag, map_key) else {
        return;
    };
    let Ok(map_obj) = v8::Local::<v8::Object>::try_from(map_val) else {
        return;
    };
    if let Some(proto_val) = get_prop(scope, map_obj, tag_lower) {
        if proto_val.is_object() {
            let _ = obj.set_prototype(scope, proto_val);
        }
    }
}

enum ResolvedNodeKind {
    Document,
    Text,
    Comment,
    DocumentType,
    DocumentFragment,
    ShadowRoot { host_id: u32 },
    ProcessingInstruction,
    HtmlTemplate,
    HtmlIFrame,
    SvgElement { tag_lower: String },
    HtmlElement { tag_lower: String },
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
            NodeData::Element(el) => {
                let tag_lower = el.name.local.to_ascii_lowercase();
                let is_svg = el.name.ns.as_deref() == Some(SVG_NS)
                    || (el.name.ns.is_none() && is_svg_tag(&tag_lower));
                if is_svg {
                    ResolvedNodeKind::SvgElement { tag_lower }
                } else if tag_lower == "template" {
                    ResolvedNodeKind::HtmlTemplate
                } else if tag_lower == "iframe" {
                    ResolvedNodeKind::HtmlIFrame
                } else {
                    ResolvedNodeKind::HtmlElement { tag_lower }
                }
            }
        })
    })
    .flatten()
}

/// Resolve an available `InterfaceId` walking up `parent()` if a subclass
/// template has not been registered yet.
fn pick_registered_iface(scope: &v8::PinScope, mut desired: InterfaceId) -> InterfaceId {
    loop {
        if WebIdlStore::get_template(scope, desired).is_some() {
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
/// or allocating and weak-caching a fresh wrapper of the exact WebIDL subtype.
pub fn wrap_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    if node_id == NodeId::DOCUMENT.to_raw() {
        return get_or_create_document(scope);
    }
    if let Some(existing) = get_cached_wrapper(scope, node_id) {
        return Some(existing);
    }
    let kind = resolve_node_kind(scope, node_id)?;
    let (desired_iface, tag_retarget, shadow_host) = match kind {
        // `node_id == NodeId::DOCUMENT` is already handled above; iframe
        // documents wrap as `HTMLDocument`, while detached `new Document()`
        // wraps as `Document`, and neither aliases main `window.document`.
        ResolvedNodeKind::Document => {
            let iface = if is_iframe_doc(scope, node_id) {
                InterfaceId::HtmlDocument
            } else {
                InterfaceId::Document
            };
            (iface, None, None)
        }
        ResolvedNodeKind::Text => (InterfaceId::Text, None, None),
        ResolvedNodeKind::Comment => (InterfaceId::Comment, None, None),
        ResolvedNodeKind::DocumentType => (InterfaceId::DocumentType, None, None),
        ResolvedNodeKind::DocumentFragment => (InterfaceId::DocumentFragment, None, None),
        ResolvedNodeKind::ShadowRoot { host_id } => (InterfaceId::ShadowRoot, None, Some(host_id)),
        ResolvedNodeKind::ProcessingInstruction => (InterfaceId::CharacterData, None, None),
        ResolvedNodeKind::HtmlTemplate => (InterfaceId::HtmlTemplateElement, None, None),
        ResolvedNodeKind::HtmlIFrame => (InterfaceId::HtmlIFrameElement, None, None),
        ResolvedNodeKind::SvgElement { tag_lower } => {
            (InterfaceId::SvgElement, Some((tag_lower, true)), None)
        }
        ResolvedNodeKind::HtmlElement { tag_lower } => {
            (InterfaceId::HtmlElement, Some((tag_lower, false)), None)
        }
    };

    let iface = pick_registered_iface(scope, desired_iface);
    let obj = WebIdlStore::new_instance(scope, iface, DomNodeState { node_id })?;

    if let Some((tag_lower, is_svg)) = tag_retarget {
        apply_tag_prototype(scope, obj, &tag_lower, is_svg);
    }
    cache_wrapper(scope, node_id, obj);

    if let Some(host_id) = shadow_host {
        if let Some(host_obj) = wrap_node(scope, host_id) {
            set_private(scope, obj, PRIV_SHADOW_HOST, host_obj.into());
        }
    }

    Some(obj)
}

/// Clear all per-document caches in [`DomWrapperCache`] on warm page reuse or
/// `replace_dom`, re-seeding `NodeId::DOCUMENT` with the canonical
/// `PRIV_WIN_DOCUMENT` instance if present.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(cache) = scope.get_slot_mut::<DomWrapperCache>() {
        cache.wrappers.clear();
        cache.scroll_state.clear();
        cache.template_contents.clear();
        cache.active_element = None;
        cache.domain_override = None;
        cache.design_mode = None;
        cache.ready_state = None;
        cache.referrer = None;
        cache.iframe_docs.clear();
        cache.owner_docs.clear();
    }
    {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let mut op_state = op_state_rc.borrow_mut();
        if let Some(store) = op_state.try_borrow_mut::<IframeRealmStore>() {
            store.contexts.clear();
            store.globals.clear();
        }
    }
    let global = scope.get_current_context().global(scope);
    if let Some(doc_val) = get_private(scope, global, PRIV_WIN_DOCUMENT) {
        if let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(doc_val) {
            cache_wrapper(scope, NodeId::DOCUMENT.to_raw(), doc_obj);
        }
    }
}

// ---------------------------------------------------------------------------
// Zero-leak JS Ecosystem Hook Bridge (`__bo_bind_dom_hooks`)
// ---------------------------------------------------------------------------

fn get_hook_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    hook_name: &str,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Function>)> {
    let global = scope.get_current_context().global(scope);
    let bag_val = get_private(scope, global, PRIV_DOM_HOOKS)?;
    let bag = v8::Local::<v8::Object>::try_from(bag_val).ok()?;
    let fn_val = get_prop(scope, bag, hook_name)?;
    let func = v8::Local::<v8::Function>::try_from(fn_val).ok()?;
    Some((bag, func))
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

/// Invoke `dom_hooks.onNodeInserted(child, sync)` (for dynamic `<script>` eval).
pub fn call_hook_on_node_inserted(
    scope: &mut v8::PinScope,
    child: v8::Local<v8::Value>,
    sync: bool,
) {
    let Some((bag, func)) = get_hook_fn(scope, "onNodeInserted") else {
        return;
    };
    let sync_v = v8::Boolean::new(scope, sync);
    v8::tc_scope!(let tc, scope);
    let _ = func.call(tc, bag.into(), &[child, sync_v.into()]);
}

/// Invoke `dom_hooks.ceUpgrade(el)` for custom element upgrade.
pub fn call_hook_ce_upgrade(scope: &mut v8::PinScope, el: v8::Local<v8::Value>) {
    let Some((bag, func)) = get_hook_fn(scope, "ceUpgrade") else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = func.call(tc, bag.into(), &[el]);
}

/// Invoke `dom_hooks.ceConnected(el)` (`connectedCallback`).
pub fn call_hook_ce_connected(scope: &mut v8::PinScope, el: v8::Local<v8::Value>) {
    let Some((bag, func)) = get_hook_fn(scope, "ceConnected") else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = func.call(tc, bag.into(), &[el]);
}

/// Invoke `dom_hooks.ceDisconnected(el)` (`disconnectedCallback`).
pub fn call_hook_ce_disconnected(scope: &mut v8::PinScope, el: v8::Local<v8::Value>) {
    let Some((bag, func)) = get_hook_fn(scope, "ceDisconnected") else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = func.call(tc, bag.into(), &[el]);
}

/// Invoke `dom_hooks.ceAttrChanged(el, name, oldVal, newVal)`.
pub fn call_hook_ce_attr_changed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Value>,
    name: &str,
    old_val: Option<&str>,
    new_val: Option<&str>,
) {
    let Some((bag, func)) = get_hook_fn(scope, "ceAttrChanged") else {
        return;
    };
    let Some(name_v) = v8_str(scope, name) else {
        return;
    };
    let old_v: v8::Local<v8::Value> = old_val
        .and_then(|s| v8_str(scope, s))
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());
    let new_v: v8::Local<v8::Value> = new_val
        .and_then(|s| v8_str(scope, s))
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());
    v8::tc_scope!(let tc, scope);
    let _ = func.call(tc, bag.into(), &[el, name_v.into(), old_v, new_v]);
}

/// Invoke `dom_hooks.registerAppendedIframes(node)` so `window[N]` / `frames`
/// stay populated when an `<iframe>` subtree is attached.
pub fn call_hook_register_appended_iframes(scope: &mut v8::PinScope, node: v8::Local<v8::Value>) {
    let Some((bag, func)) = get_hook_fn(scope, "registerAppendedIframes") else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = func.call(tc, bag.into(), &[node]);
}

/// Invoke `dom_hooks.registerNestedIframe(iframeDoc, node)` when an `<iframe>`
/// subtree is attached inside an iframe's native `HTMLDocument`.
pub fn call_hook_register_nested_iframe(
    scope: &mut v8::PinScope,
    doc_obj: v8::Local<v8::Value>,
    node: v8::Local<v8::Value>,
) {
    let Some((bag, func)) = get_hook_fn(scope, "registerNestedIframe") else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = func.call(tc, bag.into(), &[doc_obj, node]);
}

/// Invoke `dom_hooks.iframeContentWindow(iframeEl)`.
pub fn call_hook_iframe_content_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let (bag, func) = get_hook_fn(scope, "iframeContentWindow")?;
    func.call(scope, bag.into(), &[iframe])
}

/// Invoke `dom_hooks.iframeContentDocument(iframeEl)`.
pub fn call_hook_iframe_content_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let (bag, func) = get_hook_fn(scope, "iframeContentDocument")?;
    func.call(scope, bag.into(), &[iframe])
}

/// Invoke `dom_hooks.iframeGetSrcdoc(iframeEl)`.
pub fn call_hook_iframe_get_srcdoc(
    scope: &mut v8::PinScope,
    iframe: v8::Local<v8::Value>,
) -> Option<String> {
    let (bag, func) = get_hook_fn(scope, "iframeGetSrcdoc")?;
    let res = func.call(scope, bag.into(), &[iframe])?;
    to_rust_string(scope, res)
}

/// Invoke `dom_hooks.iframeSetSrcdoc(iframeEl, val)`.
pub fn call_hook_iframe_set_srcdoc(
    scope: &mut v8::PinScope,
    iframe: v8::Local<v8::Value>,
    val: v8::Local<v8::Value>,
) {
    let Some((bag, func)) = get_hook_fn(scope, "iframeSetSrcdoc") else {
        return;
    };
    let _ = func.call(scope, bag.into(), &[iframe, val]);
}

/// Invoke `dom_hooks.getCurrentScript()` (for `document.currentScript`).
pub fn call_hook_get_current_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Value>> {
    let (bag, func) = get_hook_fn(scope, "getCurrentScript")?;
    func.call(scope, bag.into(), &[])
}

fn native_get_node_id_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        rv.set_int32(-1);
        return;
    }
    let val = args.get(0);
    if val.is_null_or_undefined() {
        rv.set_int32(-1);
        return;
    }
    let global = scope.get_current_context().global(scope);
    if val.strict_equals(global.into()) {
        rv.set_int32(-999);
        return;
    }
    if let Some(id) = try_node_id(scope, val) {
        rv.set_int32(id as i32);
    } else {
        rv.set_int32(-1);
    }
}

fn native_wrap_node_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        rv.set_null();
        return;
    }
    let val = args.get(0);
    if val.is_null_or_undefined() {
        rv.set_null();
        return;
    }
    let Some(raw) = val.int32_value(scope) else {
        return;
    };
    if raw < 0 {
        rv.set_null();
        return;
    }
    match wrap_node(scope, raw as u32) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn register_api_fn(
    scope: &mut v8::PinScope,
    api: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let (Some(k), Some(f)) = (
        v8_str(scope, name),
        v8::Function::builder(cb)
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = api.set(scope, k.into(), f.into());
    }
}

fn bind_dom_hooks_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if args.length() >= 1 && args.get(0).is_object() {
        set_private(scope, global, PRIV_DOM_HOOKS, args.get(0));
    }
    // Return `{ getNodeId, wrapNode, createIframeDocument, setIframeDefaultView,
    // setIframeDocumentHtml, addDynamicStylesheet }` directly to `dom_bootstrap.js`'s
    // private closure so JS ecosystem hooks interoperate with native wrappers
    // without any global surface or extra Deno ops.
    let api = v8::Object::new(scope);
    register_api_fn(scope, api, "getNodeId", 1, native_get_node_id_cb);
    register_api_fn(scope, api, "wrapNode", 1, native_wrap_node_cb);
    register_api_fn(
        scope,
        api,
        "createIframeDocument",
        2,
        native_create_iframe_document_cb,
    );
    register_api_fn(
        scope,
        api,
        "setIframeDefaultView",
        2,
        native_set_iframe_default_view_cb,
    );
    register_api_fn(
        scope,
        api,
        "setIframeDocumentHtml",
        2,
        native_set_iframe_document_html_cb,
    );
    register_api_fn(
        scope,
        api,
        "addDynamicStylesheet",
        1,
        native_add_dynamic_stylesheet_cb,
    );
    rv.set(api.into());
}

/// Install the one-shot dual-mode transient `__bo_bind_dom_hooks` binder on
/// the main window context (never installed in child iframe realms or Workers).
pub(super) fn install_dom_hooks_binder(scope: &mut v8::PinScope) {
    if let Some(f) = v8::Function::builder(bind_dom_hooks_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        install_transient_hook(scope, HOOK_BIND_DOM_HOOKS, HOOK_BIND_DOM_HOOKS_DEFERRED, f);
    }
}
