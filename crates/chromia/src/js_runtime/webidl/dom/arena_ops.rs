//! Pure-Rust DOM arena helpers shared across all Wave 3B native DOM interfaces.
//!
//! Every helper accesses `DomState` inside a tight `RefCell` borrow that is
//! dropped BEFORE returning to V8/JS execution — never hold a `DomState` borrow
//! across JS callbacks, MutationObserver delivery, or custom-element hooks.

use super::document::iframe_doc::in_xml_document;
use crate::css_selectors::{SelectorList, matches_any, parse_selector_list};
use crate::dom::element::{DomElement, ScopeMode};
use crate::dom::node::{Attribute, ElementData, NodeData, QualName};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::state::DomState;
use deno_core::{JsRuntime, v8};

/// SVG namespace URI (W3C SVG 2 / WHATWG Infra).
pub const SVG_NS: &str = "http://www.w3.org/2000/svg";
/// HTML namespace URI (WHATWG Infra).
pub const HTML_NS: &str = "http://www.w3.org/1999/xhtml";

/// Maximum tree depth walked by ancestor/descendant helpers (prevents runaway
/// loops on pathological trees without panicking across FFI).
const MAX_WALK: usize = 200_000;

/// Borrow `DomState.dom` immutably inside a short-lived scope.
pub(crate) fn with_dom<R>(scope: &v8::PinScope, f: impl FnOnce(&Dom) -> R) -> Option<R> {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    let dom_state = borrowed.try_borrow::<DomState>()?;
    Some(f(&dom_state.dom))
}

/// Borrow `DomState.dom` mutably inside a short-lived scope.
pub(crate) fn with_dom_mut<R>(scope: &v8::PinScope, f: impl FnOnce(&mut Dom) -> R) -> Option<R> {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    let dom_state = borrowed.try_borrow_mut::<DomState>()?;
    Some(f(&mut dom_state.dom))
}

/// Borrow `DomState` immutably inside a short-lived scope.
pub(crate) fn with_dom_state<R>(scope: &v8::PinScope, f: impl FnOnce(&DomState) -> R) -> Option<R> {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    let dom_state = borrowed.try_borrow::<DomState>()?;
    Some(f(dom_state))
}

/// Borrow `DomState` mutably inside a short-lived scope.
pub(crate) fn with_dom_state_mut<R>(
    scope: &v8::PinScope,
    f: impl FnOnce(&mut DomState) -> R,
) -> Option<R> {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    let dom_state = borrowed.try_borrow_mut::<DomState>()?;
    Some(f(dom_state))
}

/// Mark the Taffy layout engine dirty so subsequent geometry reads recompute.
pub(crate) fn mark_layout_dirty(scope: &v8::PinScope) {
    let _ = with_dom_state_mut(scope, |ds| ds.layout_engine.mark_dirty());
}

pub(crate) use super::style_epoch::{
    mark_children_and_maybe_style_dirty, mark_layout_and_maybe_style_dirty,
    mark_move_children_dirty, mark_node_style_and_maybe_style_epoch_dirty,
    replace_children_with_text,
};

/// Return DOM `nodeType` (`1`, `3`, `7`, `8`, `9`, `10`, `11`), or `0` if missing.
pub(crate) fn node_type(dom: &Dom, id: u32) -> u32 {
    dom.node_type(NodeId::from_raw(id))
}

/// Shadow-including connectivity test (`node.isConnected`, WHATWG DOM §4.2.2).
pub(crate) fn is_connected(dom: &Dom, id: u32) -> bool {
    let mut cur = Some(NodeId::from_raw(id));
    let mut steps = 0usize;
    while let Some(nid) = cur {
        if nid == NodeId::DOCUMENT {
            return true;
        }
        let Some(node) = dom.get(nid) else {
            return false;
        };
        if matches!(node.data, NodeData::Document) {
            return true;
        }
        cur = match &node.data {
            NodeData::ShadowRoot { host, .. } => Some(*host),
            _ => node.parent,
        };
        steps += 1;
        if steps > 10_000 {
            return false;
        }
    }
    false
}

/// Returns `true` iff `id` is shadow-including connected specifically to the
/// active browsing-context document (`NodeId::DOCUMENT`), NOT a detached
/// `new Document()`. Gates main-window side effects (`<script>` execution,
/// `window[N]` iframe registration, and active custom-element callbacks).
pub(crate) fn is_in_active_document(dom: &Dom, id: u32) -> bool {
    let mut cur = Some(NodeId::from_raw(id));
    let mut steps = 0usize;
    while let Some(nid) = cur {
        if nid == NodeId::DOCUMENT {
            return true;
        }
        let Some(node) = dom.get(nid) else {
            return false;
        };
        if matches!(node.data, NodeData::Document) {
            return false;
        }
        cur = match &node.data {
            NodeData::ShadowRoot { host, .. } => Some(*host),
            _ => node.parent,
        };
        steps += 1;
        if steps > 10_000 {
            return false;
        }
    }
    false
}

/// Returns `true` iff `candidate` is `target` or a tree ancestor of `target`.
pub(crate) fn is_ancestor_or_self(dom: &Dom, candidate: u32, target: u32) -> bool {
    if candidate == target {
        return true;
    }
    let cand = NodeId::from_raw(candidate);
    let mut cur = dom.get(NodeId::from_raw(target)).and_then(|n| n.parent);
    let mut steps = 0usize;
    while let Some(nid) = cur {
        if nid == cand {
            return true;
        }
        cur = dom.get(nid).and_then(|n| n.parent);
        steps += 1;
        if steps > 10_000 {
            break;
        }
    }
    false
}

/// Return direct child node IDs of `parent` as `Vec<u32>`.
pub(crate) fn child_node_ids(dom: &Dom, parent: u32) -> Vec<u32> {
    dom.children(NodeId::from_raw(parent))
        .into_iter()
        .map(NodeId::to_raw)
        .collect()
}

/// Return direct child element IDs of `parent` as `Vec<u32>`.
pub(crate) fn child_element_ids(dom: &Dom, parent: u32) -> Vec<u32> {
    dom.child_elements(NodeId::from_raw(parent))
        .into_iter()
        .map(NodeId::to_raw)
        .collect()
}

/// Whether `root`, a node below it or one in their shadow trees is a `tag`.
pub(crate) fn subtree_contains_tag(dom: &Dom, root: u32, tag: &str) -> bool {
    let mut nodes = dom.shadow_including(NodeId::from_raw(root));
    nodes.any(|node| node.as_element().is_some_and(|el| el.name.local == tag))
}

/// The elements at and below `root` and in their shadow trees that may be
/// custom elements.
pub(crate) fn collect_custom_elements(dom: &Dom, root: u32) -> Vec<u32> {
    let is_custom = |el: &ElementData| el.name.is_html() && el.name.local.contains('-');
    dom.shadow_including(NodeId::from_raw(root))
        .filter(|node| node.as_element().is_some_and(is_custom))
        .map(|node| node.id.to_raw())
        .collect()
}

// ---------------------------------------------------------------------------
// Attribute helpers (preserving empty-string `""` vs absent `None`)
// ---------------------------------------------------------------------------

/// All attributes of `node_id` in order.
pub(crate) fn attrs_of(dom: &Dom, node_id: u32) -> &[Attribute] {
    let node = dom.get(NodeId::from_raw(node_id));
    node.and_then(|n| n.as_element())
        .map_or(&[], |el| &el.attrs)
}

/// Read an attribute by its name with the prefix, such as `xlink:href`.
/// Returns `Some("")` for empty-string attributes and `None` when absent.
pub(crate) fn get_attr(dom: &Dom, node_id: u32, name: &str) -> Option<String> {
    let elem = dom.get(NodeId::from_raw(node_id))?.as_element()?;
    Some(elem.attribute_written(name)?.value.clone())
}

/// Read an attribute by `(namespace, local_name)`.
pub(crate) fn get_attr_ns(
    dom: &Dom,
    node_id: u32,
    ns: Option<&str>,
    local: &str,
) -> Option<String> {
    let mut attrs = attrs_of(dom, node_id).iter();
    Some(attrs.find(|a| a.name.is(ns, local))?.value.clone())
}

/// Returns `true` iff `node_id` has an attribute matching `name`.
pub(crate) fn has_attr(dom: &Dom, node_id: u32, name: &str) -> bool {
    let node = dom.get(NodeId::from_raw(node_id));
    node.and_then(|n| n.as_element()?.attribute_written(name))
        .is_some()
}

/// The name of the attribute that is called `name`: of the one that exists,
/// else of the one that `setAttribute()` adds.
pub(crate) fn attr_name(dom: &Dom, node_id: u32, name: &str) -> Option<QualName> {
    let elem = dom.get(NodeId::from_raw(node_id))?.as_element()?;
    let existing = elem.attribute_written(name);
    Some(existing.map_or_else(|| QualName::new(name), |attr| attr.name.clone()))
}

/// Set an attribute on `node_id`. Returns `Some(old_value)` when `node_id` is
/// an element (`old_value` is `None` if newly added, `Some(prev)` if updated),
/// or `None` if `node_id` is not an element.
pub(crate) fn set_attr(
    dom: &mut Dom,
    node_id: u32,
    name: QualName,
    value: String,
) -> Option<Option<String>> {
    let elem = dom.get_mut(NodeId::from_raw(node_id))?.as_element_mut()?;
    let mut attrs = elem.attrs.iter_mut();
    Some(
        match attrs.find(|a| a.name.is(name.ns.as_deref(), &name.local)) {
            Some(attr) => Some(std::mem::replace(&mut attr.value, value)),
            None => {
                elem.attrs.push(Attribute { name, value });
                None
            }
        },
    )
}

/// Remove an attribute. Returns `Some(old_value)` if removed.
pub(crate) fn remove_attr(dom: &mut Dom, node_id: u32, name: &QualName) -> Option<String> {
    let elem = dom.get_mut(NodeId::from_raw(node_id))?.as_element_mut()?;
    let mut attrs = elem.attrs.iter();
    let pos = attrs.position(|a| a.name.is(name.ns.as_deref(), &name.local))?;
    Some(elem.attrs.remove(pos).value)
}

/// Names of all attributes of `node_id` in order, with their prefixes.
pub(crate) fn list_attr_names(dom: &Dom, node_id: u32) -> Vec<String> {
    let attrs = attrs_of(dom, node_id).iter();
    attrs.map(|a| a.name.qualified().into_owned()).collect()
}

// ---------------------------------------------------------------------------
// Selector & Tree Queries (works uniformly on Document, Element, Fragment, ShadowRoot)
// ---------------------------------------------------------------------------

fn walk_selector_matches(
    dom: &Dom,
    root: NodeId,
    (scope_mode, in_xml): (ScopeMode, bool),
    selectors: &SelectorList,
    first_only: bool,
    out: &mut Vec<u32>,
    visited: &mut usize,
) {
    let mut cur = dom.get(root).and_then(|n| n.first_child);
    while let Some(cid) = cur {
        *visited += 1;
        if *visited > MAX_WALK {
            return;
        }
        if let Some(el) = DomElement::with_scope_mode(dom, cid, scope_mode) {
            if matches_any(&el.in_xml(in_xml), selectors) {
                out.push(cid.to_raw());
                if first_only {
                    return;
                }
            }
            let mode = (scope_mode, in_xml);
            walk_selector_matches(dom, cid, mode, selectors, first_only, out, visited);
            if first_only && !out.is_empty() {
                return;
            }
        }
        cur = dom.get(cid).and_then(|n| n.next_sibling);
    }
}

/// Run CSS `querySelector` (`first_only = true`) or `querySelectorAll`
/// (`first_only = false`) under ANY root (`Document`, `Element`,
/// `DocumentFragment`, or `ShadowRoot`). Returns `Err(msg)` on invalid CSS
/// selector syntax.
pub(crate) fn query_selector_in_root(
    scope: &v8::PinScope,
    root_id: u32,
    selector_str: &str,
    first_only: bool,
) -> Option<Result<Vec<u32>, String>> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::QuerySelector);
    let selectors = match parse_selector_list(selector_str) {
        Ok(selectors) => selectors,
        Err(e) => return Some(Err(format!("{e:?}"))),
    };
    let root_nid = NodeId::from_raw(root_id);
    let in_xml = in_xml_document(scope, root_id);
    with_dom(scope, |dom| {
        let scope_mode = match dom.get(root_nid).map(|n| &n.data) {
            Some(NodeData::Element(_)) => ScopeMode::Element(root_nid),
            Some(NodeData::Document) => ScopeMode::DocumentRoot,
            _ => ScopeMode::None,
        };
        let mut out = Vec::new();
        let mut visited = 0usize;
        walk_selector_matches(
            dom,
            root_nid,
            (scope_mode, in_xml),
            &selectors,
            first_only,
            &mut out,
            &mut visited,
        );
        Ok(out)
    })
}

/// Check whether element `el_id` matches `selector_str`. Returns `Err(msg)` on
/// invalid CSS selector syntax.
pub(crate) fn element_matches_selector(
    scope: &v8::PinScope,
    el_id: u32,
    selector_str: &str,
) -> Option<Result<bool, String>> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::ElementMatches);
    let selectors = match parse_selector_list(selector_str) {
        Ok(selectors) => selectors,
        Err(e) => return Some(Err(format!("{e:?}"))),
    };
    let nid = NodeId::from_raw(el_id);
    let in_xml = in_xml_document(scope, el_id);
    with_dom(scope, |dom| {
        let el = DomElement::with_scope_mode(dom, nid, ScopeMode::Element(nid));
        Ok(el.is_some_and(|el| matches_any(&el.in_xml(in_xml), &selectors)))
    })
}

/// The elements below `root` that `is_wanted` accepts, in tree order.
pub(crate) fn elements_below(
    dom: &Dom,
    root: u32,
    mut is_wanted: impl FnMut(&ElementData) -> bool,
) -> Vec<u32> {
    dom.preorder(NodeId::from_raw(root))
        .skip(1)
        .filter(|node| node.as_element().is_some_and(&mut is_wanted))
        .map(|node| node.id.to_raw())
        .collect()
}

/// Find the first descendant element of `root_id` with `id == target` in tree order.
pub(crate) fn find_element_by_id_in_root(dom: &Dom, root_id: u32, target: &str) -> Option<u32> {
    if target.is_empty() {
        return None;
    }
    let has_id = |el: &ElementData| el.attribute("id") == Some(target);
    dom.preorder(NodeId::from_raw(root_id))
        .skip(1)
        .find(|node| node.as_element().is_some_and(has_id))
        .map(|node| node.id.to_raw())
}
