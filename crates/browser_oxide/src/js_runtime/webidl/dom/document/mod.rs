//! Native V8 WHATWG `Document` (constructable) and `HTMLDocument` (illegal
//! constructor) interfaces + canonical `[LegacyUnforgeable]` `window.document`.
//!
//! Zero `v8::Global` GC-cycle roots: `document` lives in `PRIV_WIN_DOCUMENT`,
//! `implementation` in `PRIV_DOC_IMPL`, `all` in `PRIV_DOC_ALL`, and all arena
//! nodes carry POD `DomNodeState { node_id }`.

mod props;
mod queries;
mod stream;
mod traversal;

use super::arena_ops::{
    clone_node_in_dom, is_svg_tag, mark_layout_dirty, with_dom, with_dom_mut, HTML_NS, SVG_NS,
};
use super::node_mutations::{
    parent_node_append, parent_node_prepend, parent_node_replace_children,
};
use super::wrapper::{
    cache_wrapper, call_hook_ce_upgrade, get_or_create_document, try_node_id, wrap_node,
    DomNodeState,
};
use crate::dom::node::{NodeData, QualName};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    get_prop, require_construct_call, throw_dom_exception, throw_type_error, to_rust_string,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::new_event;
use crate::js_runtime::webidl::observers::{
    has_active_mutation_observers, notify_mutation_direct, DirectMutation,
};
use crate::js_runtime::webidl::range::new_range;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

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

pub(super) fn require_doc_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::Document) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

fn is_valid_xml_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == ':') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

pub(super) fn find_first_tag_id(dom: &Dom, doc_id: u32, tag: &str) -> Option<u32> {
    dom.get_elements_by_tag_name(NodeId::from_raw(doc_id), tag)
        .into_iter()
        .next()
        .map(NodeId::to_raw)
}

// ---------------------------------------------------------------------------
// Document constructor
// ---------------------------------------------------------------------------

fn doc_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Document") {
        return;
    }
    let Some(id) = with_dom_mut(scope, |dom| alloc_detached_document_node(dom).to_raw()) else {
        return;
    };
    let this = args.this();
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::Document,
        DomNodeState { node_id: id },
    );
    cache_wrapper(scope, id, this);
}

// ---------------------------------------------------------------------------
// Creation methods (`createElement*`, `createTextNode`, `createComment`, etc.)
// ---------------------------------------------------------------------------

fn doc_create_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createElement' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if !is_valid_xml_name(&raw) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'createElement' on 'Document': The tag name provided ('{raw}') is not a valid name."
            ),
            "InvalidCharacterError",
        );
        return;
    }
    let tag_lower = raw.to_ascii_lowercase();
    let Some(el_id) = with_dom_mut(scope, |dom| {
        dom.create_element(QualName::with_ns(HTML_NS, tag_lower.clone()), Vec::new())
            .to_raw()
    }) else {
        return;
    };
    if let Some(obj) = wrap_node(scope, el_id) {
        if tag_lower.contains('-') {
            call_hook_ce_upgrade(scope, obj.into());
        }
        rv.set(obj.into());
    }
}

fn doc_create_element_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'createElementNS' on 'Document': 2 arguments required.",
        );
        return;
    }
    let ns_arg = args.get(0);
    let ns: Option<String> = if ns_arg.is_null_or_undefined() {
        None
    } else {
        let Some(s) = to_rust_string(scope, ns_arg) else {
            return;
        };
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };
    let Some(qname) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if !is_valid_xml_name(&qname) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'createElementNS' on 'Document': The qualified name provided ('{qname}') is invalid."
            ),
            "InvalidCharacterError",
        );
        return;
    }
    let local = qname
        .split_once(':')
        .map(|(_, l)| l.to_string())
        .unwrap_or_else(|| qname.clone());
    let is_svg = ns.as_deref() == Some(SVG_NS);
    let stored_local = if ns.as_deref() == Some(HTML_NS) {
        local.to_ascii_lowercase()
    } else {
        local.clone()
    };
    let Some(el_id) = with_dom_mut(scope, |dom| {
        let q = match &ns {
            Some(uri) => QualName::with_ns(uri.clone(), stored_local.clone()),
            None => QualName::new(stored_local.clone()),
        };
        dom.create_element(q, Vec::new()).to_raw()
    }) else {
        return;
    };
    if let Some(obj) = wrap_node(scope, el_id) {
        if !is_svg && stored_local.contains('-') && !is_svg_tag(&stored_local.to_ascii_lowercase())
        {
            call_hook_ce_upgrade(scope, obj.into());
        }
        rv.set(obj.into());
    }
}

fn doc_create_text_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createTextNode' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(id) = with_dom_mut(scope, |dom| dom.create_text(text).to_raw()) else {
        return;
    };
    if let Some(obj) = wrap_node(scope, id) {
        rv.set(obj.into());
    }
}

fn doc_create_comment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createComment' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(id) = with_dom_mut(scope, |dom| dom.create_comment(text).to_raw()) else {
        return;
    };
    if let Some(obj) = wrap_node(scope, id) {
        rv.set(obj.into());
    }
}

fn doc_create_document_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let Some(id) = with_dom_mut(scope, |dom| dom.create_document_fragment().to_raw()) else {
        return;
    };
    if let Some(obj) = wrap_node(scope, id) {
        rv.set(obj.into());
    }
}

fn doc_create_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createAttribute' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if !is_valid_xml_name(&raw) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'createAttribute' on 'Document': The local name provided ('{raw}') is invalid."
            ),
            "InvalidCharacterError",
        );
        return;
    }
    if let Some(attr) = super::attr::new_detached_attr(scope, raw.to_ascii_lowercase(), None, None)
    {
        rv.set(attr.into());
    }
}

fn doc_create_attribute_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'createAttributeNS' on 'Document': 2 arguments required.",
        );
        return;
    }
    let ns_arg = args.get(0);
    let ns: Option<String> = if ns_arg.is_null_or_undefined() {
        None
    } else {
        let Some(s) = to_rust_string(scope, ns_arg) else {
            return;
        };
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };
    let Some(qname) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if !is_valid_xml_name(&qname) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'createAttributeNS' on 'Document': The qualified name provided ('{qname}') is invalid."
            ),
            "InvalidCharacterError",
        );
        return;
    }
    let (prefix, local) = match qname.split_once(':') {
        Some((p, l)) => (Some(p.to_string()), l.to_string()),
        None => (None, qname),
    };
    if let Some(attr) = super::attr::new_detached_attr(scope, local, ns, prefix) {
        rv.set(attr.into());
    }
}

fn doc_create_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if let Some(r) = new_range(scope) {
        rv.set(r.into());
    }
}

fn doc_create_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createEvent' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(iface) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let lower = iface.to_ascii_lowercase();
    let global = scope.get_current_context().global(scope);
    let ctor_name = match lower.as_str() {
        "customevent" => Some("CustomEvent"),
        "messageevent" => Some("MessageEvent"),
        "mouseevent" | "mouseevents" => Some("MouseEvent"),
        "keyboardevent" => Some("KeyboardEvent"),
        "uievent" | "uievents" => Some("UIEvent"),
        _ => None,
    };
    if let Some(name) = ctor_name {
        if let Some(ctor_val) = get_prop(scope, global, name) {
            if let Ok(ctor) = v8::Local::<v8::Function>::try_from(ctor_val) {
                if let Some(empty) = v8_str(scope, "") {
                    v8::tc_scope!(let tc, scope);
                    if let Some(ev) = ctor.new_instance(tc, &[empty.into()]) {
                        rv.set(ev.into());
                        return;
                    }
                }
            }
        }
    }
    if let Some(ev) = new_event(scope, "", false, false) {
        rv.set(ev.into());
    }
}

fn doc_import_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'importNode' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let node_val = args.get(0);
    let deep = args.length() >= 2 && args.get(1).boolean_value(scope);
    if let Some(rc) = super::attr::clone_attr_state(scope, node_val) {
        let (local, ns, prefix) = {
            let st = rc.borrow();
            (
                st.local_name.clone(),
                st.namespace.clone(),
                st.prefix.clone(),
            )
        };
        let val = super::attr::read_attr_value(scope, node_val).unwrap_or_default();
        if let Some(cloned) = super::attr::new_detached_attr(scope, local, ns, prefix) {
            super::attr::write_attr_value(scope, cloned, val);
            rv.set(cloned.into());
        }
        return;
    }
    let Some(src_id) = try_node_id(scope, node_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'importNode' on 'Document': parameter 1 is not of type 'Node'.",
        );
        return;
    };
    let is_doc_or_shadow = with_dom(scope, |dom| {
        matches!(
            dom.get(NodeId::from_raw(src_id)).map(|n| &n.data),
            Some(NodeData::Document | NodeData::ShadowRoot { .. })
        )
    })
    .unwrap_or(false);
    if is_doc_or_shadow {
        throw_dom_exception(
            scope,
            "Failed to execute 'importNode' on 'Document': The node provided is a Document or ShadowRoot, which may not be imported.",
            "NotSupportedError",
        );
        return;
    }
    if let Some(cloned) = clone_node_in_dom(scope, src_id, deep).and_then(|id| wrap_node(scope, id))
    {
        rv.set(cloned.into());
    }
}

fn doc_adopt_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'adoptNode' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let node_val = args.get(0);
    // WHATWG DOM §4.5: adopting an owned `Attr` removes it from its ownerElement.
    if let Some(rc) = super::attr::clone_attr_state(scope, node_val) {
        let (owner_id, local, ns) = {
            let st = rc.borrow();
            (
                st.owner_node_id,
                st.local_name.clone(),
                st.namespace.clone(),
            )
        };
        if let Some(oid) = owner_id {
            let snap = super::attr::read_attr_value(scope, node_val).unwrap_or_default();
            if let Some(owner_el) = wrap_node(scope, oid) {
                let _ = super::element_attrs::remove_attribute_ns_internal(
                    scope,
                    owner_el,
                    oid,
                    ns.as_deref(),
                    &local,
                );
            }
            if let Ok(attr_obj) = v8::Local::<v8::Object>::try_from(node_val) {
                super::attr::detach_attr(scope, attr_obj, snap);
            }
        }
        rv.set(node_val);
        return;
    }
    let Some(nid) = try_node_id(scope, node_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'adoptNode' on 'Document': parameter 1 is not of type 'Node'.",
        );
        return;
    };
    let is_doc_or_shadow = with_dom(scope, |dom| {
        matches!(
            dom.get(NodeId::from_raw(nid)).map(|n| &n.data),
            Some(NodeData::Document | NodeData::ShadowRoot { .. })
        )
    })
    .unwrap_or(false);
    if is_doc_or_shadow {
        throw_dom_exception(
            scope,
            "Failed to execute 'adoptNode' on 'Document': The node provided is a Document or ShadowRoot, which may not be adopted.",
            "NotSupportedError",
        );
        return;
    }
    let old_parent = with_dom_mut(scope, |dom| {
        let id = NodeId::from_raw(nid);
        let parent = dom.get(id).and_then(|n| n.parent).map(NodeId::to_raw);
        if parent.is_some() {
            dom.detach(id);
        }
        parent
    })
    .flatten();
    if let Some(pid) = old_parent {
        mark_layout_dirty(scope);
        if has_active_mutation_observers(scope) {
            if let Some(p_obj) = wrap_node(scope, pid) {
                notify_mutation_direct(
                    scope,
                    DirectMutation {
                        record_type: "childList",
                        target_node_id: pid as i32,
                        target: p_obj.into(),
                        added_nodes: Vec::new(),
                        removed_nodes: vec![node_val],
                        previous_sibling: None,
                        next_sibling: None,
                        attribute_name: None,
                        attribute_namespace: None,
                        old_value: None,
                    },
                );
            }
        }
    }
    rv.set(node_val);
}

// ---------------------------------------------------------------------------
// ParentNode mutation methods (`append`, `prepend`, `replaceChildren`)
// ---------------------------------------------------------------------------

fn doc_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    parent_node_append(scope, doc_id, &args);
}

fn doc_prepend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    parent_node_prepend(scope, doc_id, &args);
}

fn doc_replace_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    parent_node_replace_children(scope, doc_id, &args);
}

// ---------------------------------------------------------------------------
// Canonical `[LegacyUnforgeable]` `window.document` getter (main Window only)
// ---------------------------------------------------------------------------

fn win_get_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(doc) = get_or_create_document(scope) {
        rv.set(doc.into());
    }
}

fn install_window_document_accessor(scope: &mut v8::PinScope) {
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

/// Install native `Document`, `HTMLDocument`, and main-window `window.document`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Document, doc_ctor, 0)
        .inherit(InterfaceId::Node)
        // Creation
        .method("createElement", doc_create_element, 1)
        .method("createElementNS", doc_create_element_ns, 2)
        .method("createTextNode", doc_create_text_node, 1)
        .method("createComment", doc_create_comment, 1)
        .method("createDocumentFragment", doc_create_document_fragment, 0)
        .method("createAttribute", doc_create_attribute, 1)
        .method("createAttributeNS", doc_create_attribute_ns, 2)
        .method("createRange", doc_create_range, 0)
        .method("createEvent", doc_create_event, 1)
        .method("createTreeWalker", traversal::doc_create_tree_walker, 1)
        .method("createNodeIterator", traversal::doc_create_node_iterator, 1)
        .method("importNode", doc_import_node, 1)
        .method("adoptNode", doc_adopt_node, 1)
        // Queries
        .method("getElementById", queries::doc_get_element_by_id, 1)
        .method(
            "getElementsByTagName",
            queries::doc_get_elements_by_tag_name,
            1,
        )
        .method(
            "getElementsByTagNameNS",
            queries::doc_get_elements_by_tag_name_ns,
            2,
        )
        .method(
            "getElementsByClassName",
            queries::doc_get_elements_by_class_name,
            1,
        )
        .method("getElementsByName", queries::doc_get_elements_by_name, 1)
        .method("querySelector", queries::doc_query_selector, 1)
        .method("querySelectorAll", queries::doc_query_selector_all, 1)
        // ParentNode mutations & structure
        .method("append", doc_append, 0)
        .method("prepend", doc_prepend, 0)
        .method("replaceChildren", doc_replace_children, 0)
        .getter("documentElement", props::doc_get_document_element)
        .getter("head", props::doc_get_head)
        .getter_setter("body", props::doc_get_body, props::doc_set_body)
        .getter_setter("title", props::doc_get_title, props::doc_set_title)
        .getter("doctype", props::doc_get_doctype)
        .getter("children", queries::doc_get_children)
        .getter("firstElementChild", queries::doc_get_first_element_child)
        .getter("lastElementChild", queries::doc_get_last_element_child)
        .getter("childElementCount", queries::doc_get_child_element_count)
        // Collections
        .getter("scripts", queries::doc_get_scripts)
        .getter("forms", queries::doc_get_forms)
        .getter("images", queries::doc_get_images)
        .getter("links", queries::doc_get_links)
        .getter("anchors", queries::doc_get_anchors)
        .getter("embeds", queries::doc_get_embeds)
        .getter("plugins", queries::doc_get_embeds)
        .getter("all", queries::doc_get_all)
        .getter("styleSheets", props::doc_get_style_sheets)
        .getter("implementation", traversal::doc_get_implementation)
        // Metadata, URL, Visibility, Fullscreen, Cookie
        .getter("URL", props::doc_get_url)
        .getter("documentURI", props::doc_get_url)
        .getter_setter("domain", props::doc_get_domain, props::doc_set_domain)
        .getter_setter("location", props::doc_get_location, props::doc_set_location)
        .getter("referrer", props::doc_get_referrer)
        .getter("readyState", props::doc_get_ready_state)
        .getter("hidden", props::doc_get_false)
        .getter("visibilityState", props::doc_get_visible)
        .getter("webkitHidden", props::doc_get_false)
        .getter("webkitVisibilityState", props::doc_get_visible)
        .getter("fullscreenEnabled", props::doc_get_true)
        .getter("webkitFullscreenEnabled", props::doc_get_true)
        .getter("webkitIsFullScreen", props::doc_get_false)
        .getter("fullscreenElement", props::doc_get_null)
        .getter("pointerLockElement", props::doc_get_null)
        .getter("characterSet", props::doc_get_charset)
        .getter("charset", props::doc_get_charset)
        .getter("inputEncoding", props::doc_get_charset)
        .getter("contentType", props::doc_get_content_type)
        .getter("compatMode", props::doc_get_compat_mode)
        .getter_setter("dir", props::doc_get_dir, props::doc_set_dir)
        .getter_setter(
            "designMode",
            props::doc_get_design_mode,
            props::doc_set_design_mode,
        )
        .getter("defaultView", props::doc_get_default_view)
        .getter("activeElement", props::doc_get_active_element)
        .getter("currentScript", props::doc_get_current_script)
        .getter_setter("cookie", stream::doc_get_cookie, stream::doc_set_cookie)
        // Stream, Editing, Selection & Point queries
        .method("open", stream::doc_open, 0)
        .method("close", stream::doc_noop, 0)
        .method("write", stream::doc_write, 0)
        .method("writeln", stream::doc_writeln, 0)
        .method("hasFocus", props::doc_get_true, 0)
        .method("getSelection", stream::doc_get_selection, 0)
        .method("elementFromPoint", stream::doc_element_from_point, 2)
        .method("elementsFromPoint", stream::doc_elements_from_point, 2)
        .method("caretPositionFromPoint", props::doc_get_null, 2)
        .method("execCommand", props::doc_get_false, 1)
        .method("queryCommandSupported", props::doc_get_false, 1)
        .method("queryCommandEnabled", props::doc_get_false, 1)
        .method("exitFullscreen", stream::doc_exit_fullscreen, 0)
        .method("exitPointerLock", stream::doc_noop, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlDocument)
        .inherit(InterfaceId::Document)
        .finish();

    // Install canonical `[LegacyUnforgeable]` `window.document` on the main
    // Window context (not in `context_hook`, so child iframe realms can mount
    // their own iframe document cleanly).
    let _ = get_or_create_document(scope);
    install_window_document_accessor(scope);
}
