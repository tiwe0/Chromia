//! Pure-Rust DOM arena helpers shared across all Wave 3B native DOM interfaces.
//!
//! Every helper accesses `DomState` inside a tight `RefCell` borrow that is
//! dropped BEFORE returning to V8/JS execution — never hold a `DomState` borrow
//! across JS callbacks, MutationObserver delivery, or custom-element hooks.

use crate::css_selectors::{SelectorList, matches_any, parse_selector_list};
use crate::dom::element::{DomElement, ScopeMode};
use crate::dom::node::{Attribute, NodeData, QualName};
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

/// Returns `true` iff `tag_lower` is a standard SVG element local name.
pub(crate) fn is_svg_tag(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
        "svg"
            | "path"
            | "circle"
            | "rect"
            | "line"
            | "polygon"
            | "polyline"
            | "ellipse"
            | "g"
            | "text"
            | "tspan"
            | "textpath"
            | "defs"
            | "use"
            | "symbol"
            | "lineargradient"
            | "radialgradient"
            | "stop"
            | "clippath"
            | "mask"
            | "pattern"
            | "filter"
            | "image"
            | "foreignobject"
            | "marker"
            | "desc"
            | "metadata"
            | "switch"
            | "view"
            | "animate"
            | "animatemotion"
            | "animatetransform"
            | "set"
            | "fegaussianblur"
            | "feoffset"
            | "feblend"
            | "fecolormatrix"
            | "fecomposite"
            | "feflood"
            | "femerge"
            | "femergenode"
            | "fedropshadow"
    )
}

/// Return DOM `nodeType` (`1`, `3`, `7`, `8`, `9`, `10`, `11`), or `0` if missing.
pub(crate) fn node_type(dom: &Dom, id: u32) -> u32 {
    dom.node_type(NodeId::from_raw(id))
}

/// Return DOM `nodeName` per WHATWG DOM §4.4.
pub(crate) fn node_name(dom: &Dom, id: u32) -> String {
    let Some(node) = dom.get(NodeId::from_raw(id)) else {
        return String::new();
    };
    match &node.data {
        NodeData::Element(el) => {
            if el.name.ns.as_deref() == Some(SVG_NS)
                || (el.name.ns.is_none() && is_svg_tag(&el.name.local.to_ascii_lowercase()))
            {
                el.name.local.clone()
            } else {
                el.name.local.to_ascii_uppercase()
            }
        }
        NodeData::Text(_) => "#text".to_string(),
        NodeData::Comment(_) => "#comment".to_string(),
        NodeData::Document => "#document".to_string(),
        NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => {
            "#document-fragment".to_string()
        }
        NodeData::DocumentType { name, .. } => name.clone(),
        NodeData::ProcessingInstruction { target, .. } => target.clone(),
    }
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

/// Fast DFS check for whether `root` or any descendant is an element matching
/// `tag_lower` (case-insensitive). Used to skip JS script/iframe hooks on the
/// common path.
pub(crate) fn subtree_contains_tag(dom: &Dom, root: u32, tag_lower: &str) -> bool {
    let mut stack = vec![NodeId::from_raw(root)];
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > MAX_WALK {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element()
            && el.name.local.eq_ignore_ascii_case(tag_lower)
        {
            return true;
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    false
}

/// Collect all element `NodeId`s in `root`'s subtree (tree order, including
/// `root`) whose tag name contains `'-'` (valid custom element names).
pub(crate) fn collect_custom_elements(dom: &Dom, root: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![NodeId::from_raw(root)];
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > MAX_WALK {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element()
            && el.name.local.contains('-')
        {
            out.push(nid.to_raw());
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Attribute helpers (preserving empty-string `""` vs absent `None`)
// ---------------------------------------------------------------------------

/// Read an attribute by its written name, such as `xlink:href` (ASCII
/// case-insensitive for HTML elements).
/// Returns `Some("")` for empty-string attributes and `None` when absent.
pub(crate) fn get_attr(dom: &Dom, node_id: u32, name: &str) -> Option<String> {
    let elem = dom.get(NodeId::from_raw(node_id))?.as_element()?;
    elem.attrs
        .iter()
        .find(|a| a.is_called(name))
        .map(|a| a.value.clone())
}

/// Read an attribute by `(namespace, local_name)`.
pub(crate) fn get_attr_ns(
    dom: &Dom,
    node_id: u32,
    ns: Option<&str>,
    local: &str,
) -> Option<String> {
    let elem = dom.get(NodeId::from_raw(node_id))?.as_element()?;
    elem.attrs
        .iter()
        .find(|a| a.name.ns.as_deref() == ns && a.name.local == local)
        .map(|a| a.value.clone())
}

/// Returns `true` iff `node_id` has an attribute matching `name`.
pub(crate) fn has_attr(dom: &Dom, node_id: u32, name: &str) -> bool {
    get_attr(dom, node_id, name).is_some()
}

/// Returns `true` iff `node_id` has an attribute matching `(ns, local)`.
pub(crate) fn has_attr_ns(dom: &Dom, node_id: u32, ns: Option<&str>, local: &str) -> bool {
    get_attr_ns(dom, node_id, ns, local).is_some()
}

/// Namespace and local name of the attribute written as `name`, if it is in a
/// namespace.
pub(crate) fn namespaced_attr(dom: &Dom, node_id: u32, name: &str) -> Option<(String, String)> {
    let elem = dom.get(NodeId::from_raw(node_id))?.as_element()?;
    let attr = elem.attrs.iter().find(|a| a.is_called(name))?;
    Some((attr.name.ns.clone()?, attr.name.local.clone()))
}

/// Set an attribute on `node_id`. Returns `Some(old_value)` when `node_id` is
/// an element (`old_value` is `None` if newly added, `Some(prev)` if updated),
/// or `None` if `node_id` is not an element.
pub(crate) fn set_attr(
    dom: &mut Dom,
    node_id: u32,
    name: &str,
    ns: Option<&str>,
    value: String,
) -> Option<Option<String>> {
    let elem = dom.get_mut(NodeId::from_raw(node_id))?.as_element_mut()?;
    let existing = if ns.is_some() {
        elem.attrs
            .iter_mut()
            .find(|a| a.name.ns.as_deref() == ns && a.name.local == name)
    } else {
        elem.attrs.iter_mut().find(|a| a.is_called(name))
    };
    if let Some(attr) = existing {
        let old = std::mem::replace(&mut attr.value, value);
        Some(Some(old))
    } else {
        let qname = match ns {
            Some(uri) => QualName::with_ns(uri, name),
            None if elem.name.is_html() => QualName::new(name.to_ascii_lowercase()),
            None => QualName::new(name), // such as `viewBox`
        };
        elem.attrs.push(Attribute { name: qname, value });
        Some(None)
    }
}

/// Remove an attribute by name. Returns `Some(old_value)` if removed.
pub(crate) fn remove_attr(dom: &mut Dom, node_id: u32, name: &str) -> Option<String> {
    let elem = dom.get_mut(NodeId::from_raw(node_id))?.as_element_mut()?;
    let pos = elem.attrs.iter().position(|a| a.is_called(name))?;
    Some(elem.attrs.remove(pos).value)
}

/// Remove an attribute by `(ns, local)`. Returns `Some(old_value)` if removed.
pub(crate) fn remove_attr_ns(
    dom: &mut Dom,
    node_id: u32,
    ns: Option<&str>,
    local: &str,
) -> Option<String> {
    let elem = dom.get_mut(NodeId::from_raw(node_id))?.as_element_mut()?;
    let pos = elem
        .attrs
        .iter()
        .position(|a| a.name.ns.as_deref() == ns && a.name.local == local)?;
    Some(elem.attrs.remove(pos).value)
}

/// Written names of all attributes of `node_id` in order.
pub(crate) fn list_attr_names(dom: &Dom, node_id: u32) -> Vec<String> {
    dom.get(NodeId::from_raw(node_id))
        .and_then(|n| n.as_element())
        .map(|el| {
            let names = el.attrs.iter().map(|a| a.written_name().into_owned());
            names.collect()
        })
        .unwrap_or_default()
}

/// Snapshot all attributes of `node_id` in order as `(local_name, ns, value)`.
pub(crate) fn list_attrs(dom: &Dom, node_id: u32) -> Vec<(String, Option<String>, String)> {
    let Some(elem) = dom
        .get(NodeId::from_raw(node_id))
        .and_then(|n| n.as_element())
    else {
        return Vec::new();
    };
    elem.attrs
        .iter()
        .map(|a| (a.name.local.clone(), a.name.ns.clone(), a.value.clone()))
        .collect()
}

// ---------------------------------------------------------------------------
// Selector & Tree Queries (works uniformly on Document, Element, Fragment, ShadowRoot)
// ---------------------------------------------------------------------------

fn walk_selector_matches(
    dom: &Dom,
    root: NodeId,
    scope_mode: ScopeMode,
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
            if matches_any(&el, selectors) {
                out.push(cid.to_raw());
                if first_only {
                    return;
                }
            }
            walk_selector_matches(dom, cid, scope_mode, selectors, first_only, out, visited);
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
    dom: &Dom,
    root_id: u32,
    selector_str: &str,
    first_only: bool,
) -> Result<Vec<u32>, String> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::QuerySelector);
    let selectors = parse_selector_list(selector_str).map_err(|e| format!("{e:?}"))?;
    let root_nid = NodeId::from_raw(root_id);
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
        scope_mode,
        &selectors,
        first_only,
        &mut out,
        &mut visited,
    );
    Ok(out)
}

/// Check whether element `el_id` matches `selector_str`. Returns `Err(msg)` on
/// invalid CSS selector syntax.
pub(crate) fn element_matches_selector(
    dom: &Dom,
    el_id: u32,
    selector_str: &str,
) -> Result<bool, String> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::ElementMatches);
    let selectors = parse_selector_list(selector_str).map_err(|e| format!("{e:?}"))?;
    let nid = NodeId::from_raw(el_id);
    let Some(el) = DomElement::with_scope_mode(dom, nid, ScopeMode::Element(nid)) else {
        return Ok(false);
    };
    Ok(matches_any(&el, &selectors))
}

/// Find the first descendant element of `root_id` with `id == target` in tree order.
pub(crate) fn find_element_by_id_in_root(dom: &Dom, root_id: u32, target: &str) -> Option<u32> {
    if target.is_empty() {
        return None;
    }
    let mut stack = Vec::new();
    if let Some(root) = dom.get(NodeId::from_raw(root_id)) {
        let mut child = root.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > MAX_WALK {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element()
            && el
                .attrs
                .iter()
                .any(|a| a.name.local.eq_ignore_ascii_case("id") && a.value == target)
        {
            return Some(nid.to_raw());
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// HTML Fragment Parsing & Recursive Deep Clone (incl. `<template>.content`)
// ---------------------------------------------------------------------------

/// Parse `html` as an HTML fragment and return the newly allocated top-level
/// child `NodeId`s merged into `dom` (detached — caller inserts them where needed).
pub(crate) fn parse_html_fragment_nodes(dom: &mut Dom, html: &str) -> Vec<u32> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DomInnerHtml);
    crate::perf_profile::record_op_bytes(
        crate::perf_profile::OpKind::DomInnerHtml,
        html.len() as u64,
    );
    let fragment_dom = crate::html_parser::parse_html(&format!("<body>{html}</body>"));
    let body = fragment_dom
        .get_elements_by_tag_name(NodeId::DOCUMENT, "body")
        .into_iter()
        .next();
    let mut out = Vec::new();
    if let Some(body_id) = body {
        for child_id in fragment_dom.children(body_id) {
            let new_child = dom.merge_subtree(&fragment_dom, child_id);
            out.push(new_child.to_raw());
        }
    }
    out
}

/// Replace all children of `target_id` with the parsed HTML fragment `html`.
/// Returns `(old_children, new_children)`.
pub(crate) fn replace_children_with_html(
    dom: &mut Dom,
    target_id: u32,
    html: &str,
) -> (Vec<u32>, Vec<u32>) {
    let tid = NodeId::from_raw(target_id);
    let old_children: Vec<u32> = dom.children(tid).into_iter().map(NodeId::to_raw).collect();
    for &cid in &old_children {
        dom.detach(NodeId::from_raw(cid));
    }
    let new_children = parse_html_fragment_nodes(dom, html);
    for &cid in &new_children {
        dom.append_child(tid, NodeId::from_raw(cid));
    }
    (old_children, new_children)
}

enum CloneTree {
    Element {
        name: QualName,
        attrs: Vec<Attribute>,
        children: Vec<CloneTree>,
        template_content: Option<Vec<CloneTree>>,
    },
    Text(String),
    Comment(String),
    DocumentType {
        name: String,
        public_id: String,
        system_id: String,
    },
    ProcessingInstruction {
        target: String,
        data: String,
    },
    DocumentFragment(Vec<CloneTree>),
    Document(Vec<CloneTree>),
}

fn snapshot_subtree(dom: &Dom, id: u32, deep: bool, depth: usize) -> Option<CloneTree> {
    if depth > 256 {
        return None;
    }
    let node = dom.get(NodeId::from_raw(id))?;
    let collect_kids = |parent_id: u32| -> Vec<CloneTree> {
        if !deep {
            return Vec::new();
        }
        dom.children(NodeId::from_raw(parent_id))
            .into_iter()
            .filter_map(|cid| snapshot_subtree(dom, cid.to_raw(), true, depth + 1))
            .collect()
    };
    Some(match &node.data {
        NodeData::Element(el) => {
            let is_tpl = el.name.local.eq_ignore_ascii_case("template")
                && el.name.ns.as_deref() != Some(SVG_NS);
            let template_content = if deep && is_tpl {
                // The parser leaves the content of a `<template>` below it.
                let content = dom.template_content(NodeId::from_raw(id));
                Some(collect_kids(content.map_or(id, NodeId::to_raw)))
            } else {
                None
            };
            let children = if is_tpl { Vec::new() } else { collect_kids(id) };
            CloneTree::Element {
                name: el.name.clone(),
                attrs: el.attrs.clone(),
                children,
                template_content,
            }
        }
        NodeData::Text(s) => CloneTree::Text(s.clone()),
        NodeData::Comment(s) => CloneTree::Comment(s.clone()),
        NodeData::DocumentType {
            name,
            public_id,
            system_id,
        } => CloneTree::DocumentType {
            name: name.clone(),
            public_id: public_id.clone(),
            system_id: system_id.clone(),
        },
        NodeData::ProcessingInstruction { target, data } => CloneTree::ProcessingInstruction {
            target: target.clone(),
            data: data.clone(),
        },
        NodeData::DocumentFragment => CloneTree::DocumentFragment(collect_kids(id)),
        NodeData::Document => CloneTree::Document(collect_kids(id)),
        // `ShadowRoot` cannot be cloned directly (`NotSupportedError` handled by caller).
        NodeData::ShadowRoot { .. } => return None,
    })
}

fn rebuild_subtree(dom: &mut Dom, tree: &CloneTree) -> NodeId {
    match tree {
        CloneTree::Element {
            name,
            attrs,
            children,
            template_content,
        } => {
            let el_id = dom.create_element(name.clone(), attrs.clone());
            for child in children {
                let cid = rebuild_subtree(dom, child);
                dom.append_child(el_id, cid);
            }
            if let Some(content_kids) = template_content {
                let frag_id = dom.create_document_fragment();
                for child in content_kids {
                    let cid = rebuild_subtree(dom, child);
                    dom.append_child(frag_id, cid);
                }
                dom.set_template_content(el_id, frag_id);
            }
            el_id
        }
        CloneTree::Text(s) => dom.create_text(s.clone()),
        CloneTree::Comment(s) => dom.create_comment(s.clone()),
        CloneTree::DocumentType {
            name,
            public_id,
            system_id,
        } => dom.create_doctype(name.clone(), public_id.clone(), system_id.clone()),
        CloneTree::ProcessingInstruction { target, data } => {
            dom.allocate_pi(target.clone(), data.clone())
        }
        CloneTree::DocumentFragment(kids) => {
            let frag_id = dom.create_document_fragment();
            for child in kids {
                let cid = rebuild_subtree(dom, child);
                dom.append_child(frag_id, cid);
            }
            frag_id
        }
        CloneTree::Document(kids) => {
            let doc_id = dom.create_document_fragment();
            if let Some(n) = dom.get_mut(doc_id) {
                n.data = NodeData::Document;
            }
            for child in kids {
                let cid = rebuild_subtree(dom, child);
                dom.append_child(doc_id, cid);
            }
            doc_id
        }
    }
}

/// Clone `src_id` in `DomState.dom` (shallow or deep), recursively cloning any
/// `<template>` descendant `.content` `DocumentFragment`s. Returns `None` if
/// `src_id` is missing or is a `ShadowRoot`.
pub(crate) fn clone_node_in_dom(scope: &mut v8::PinScope, src_id: u32, deep: bool) -> Option<u32> {
    let tree = with_dom(scope, |dom| snapshot_subtree(dom, src_id, deep, 0))??;
    with_dom_mut(scope, |dom| rebuild_subtree(dom, &tree).to_raw())
}
