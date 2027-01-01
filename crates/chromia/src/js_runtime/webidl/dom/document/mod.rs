//! Native V8 WHATWG `Document` (constructable) and `HTMLDocument` (illegal
//! constructor) interfaces + canonical `[LegacyUnforgeable]` `window.document`.
//!
//! Zero `v8::Global` GC-cycle roots: `document` lives in `PRIV_WIN_DOCUMENT`,
//! `implementation` in `PRIV_DOC_IMPL`, `all` in `PRIV_DOC_ALL`, and all arena
//! nodes carry POD `DomNodeState { node_id }`.

pub(crate) mod iframe_doc;
mod props;
mod queries;
mod stream;
pub(crate) mod timeline_html;
mod traversal;

use super::arena_ops::{HTML_NS, mark_children_and_maybe_style_dirty, with_dom, with_dom_mut};
use super::custom_elements;
use super::element_attrs::{change_attribute, parse_nullable_ns};
use super::markup::Language;
use super::names::{element_name, forbidden_in_attribute, forbidden_in_element, name_in_namespace};
use super::node_mutations::copy_node;
use super::parent_child;
use super::placement::Call;
use super::wrapper::{
    DomNodeState, cache_wrapper, get_or_create_document, set_owner_doc, try_node_id, wrap_node,
    xml_content_type,
};
use crate::dom::node::{NodeData, QualName};
use crate::dom::{Dom, NodeId, is_xml_name};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_prop, require_construct_call, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::events::new_event;
use crate::js_runtime::webidl::observers::{
    DirectMutation, has_active_mutation_observers, notify_mutation_direct,
};
use crate::js_runtime::webidl::range::new_range;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use iframe_doc::{
    alloc_detached_document_node, install_window_document_accessor, new_detached_document,
    set_subtree_owner_doc,
};

pub(super) fn require_doc_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::Document) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

pub(super) fn find_first_tag_id(dom: &Dom, doc_id: u32, tag: &str) -> Option<u32> {
    dom.find_element(NodeId::from_raw(doc_id), &|node| {
        node.as_element()
            .is_some_and(|el| el.name.local.eq_ignore_ascii_case(tag))
    })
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
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DomCreateElement);
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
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
    if raw.is_empty() || forbidden_in_element(&raw).is_some() {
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
    let name = match xml_content_type(scope, doc_id) {
        None => QualName::with_ns(HTML_NS, tag_lower.clone()),
        Some("application/xhtml+xml") => QualName::with_ns(HTML_NS, raw),
        Some(_) => QualName::with_ns("", raw),
    };
    let Some(el_id) = with_dom_mut(scope, |dom| dom.create_element(name, Vec::new()).to_raw())
    else {
        return;
    };
    set_owner_doc(scope, el_id, doc_id);
    if tag_lower == "script" {
        super::html_elements::mark_script_force_async(scope, el_id);
    }
    if let Some(obj) = wrap_node(scope, el_id) {
        if tag_lower.contains('-') && Language::of(scope, doc_id).scripting {
            custom_elements::lifecycle::upgrade_element(scope, obj);
        }
        rv.set(obj.into());
    }
}

fn doc_create_element_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DomCreateElement);
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'createElementNS' on 'Document': 2 arguments required.",
        );
        return;
    }
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let Some(qname) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let caller = "Failed to execute 'createElementNS' on 'Document'";
    let Some(name) = element_name(scope, ns.as_deref(), &qname, caller) else {
        return;
    };
    let is_script = name.is_html() && name.local == "script";
    let may_be_custom = name.is_html() && name.local.contains('-');
    let Some(el_id) = with_dom_mut(scope, |dom| dom.create_element(name, Vec::new()).to_raw())
    else {
        return;
    };
    set_owner_doc(scope, el_id, doc_id);
    if is_script {
        super::html_elements::mark_script_force_async(scope, el_id);
    }
    if let Some(obj) = wrap_node(scope, el_id) {
        if may_be_custom && Language::of(scope, doc_id).scripting {
            custom_elements::lifecycle::upgrade_element(scope, obj);
        }
        rv.set(obj.into());
    }
}

fn doc_create_text_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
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
    set_owner_doc(scope, id, doc_id);
    if let Some(obj) = wrap_node(scope, id) {
        rv.set(obj.into());
    }
}

fn doc_create_processing_instruction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let call = Call::on(doc_id, "createProcessingInstruction");
    if !call.has_args(scope, &args, 2) {
        return;
    }
    let Some(target) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(data) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let error = if !is_xml_name(&target) {
        Some(format!(
            "The target provided ('{target}') is not a valid name."
        ))
    } else if data.contains("?>") {
        Some(format!("The data provided ('{data}') contains '?>'."))
    } else {
        None
    };
    if let Some(reason) = error {
        call.throw(scope, "InvalidCharacterError", &reason);
        return;
    }
    let id = with_dom_mut(scope, |dom| dom.allocate_pi(target, data));
    let Some(id) = id.map(NodeId::to_raw) else {
        return;
    };
    set_owner_doc(scope, id, doc_id);
    if let Some(node) = wrap_node(scope, id) {
        rv.set(node.into());
    }
}

fn doc_create_comment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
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
    set_owner_doc(scope, id, doc_id);
    if let Some(obj) = wrap_node(scope, id) {
        rv.set(obj.into());
    }
}

fn doc_create_document_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let Some(id) = with_dom_mut(scope, |dom| dom.create_document_fragment().to_raw()) else {
        return;
    };
    set_owner_doc(scope, id, doc_id);
    if let Some(obj) = wrap_node(scope, id) {
        rv.set(obj.into());
    }
}

fn doc_create_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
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
    if raw.is_empty() || forbidden_in_attribute(&raw).is_some() {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'createAttribute' on 'Document': The localName provided ('{raw}') contains an invalid character."
            ),
            "InvalidCharacterError",
        );
        return;
    }
    let name = match xml_content_type(scope, doc_id) {
        None => QualName::new(raw.to_ascii_lowercase()),
        Some(_) => QualName::new(raw),
    };
    if let Some(attr) = super::attr::new_detached_attr(scope, name) {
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
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let Some(qname) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let caller = "Failed to execute 'createAttributeNS' on 'Document'";
    let forbidden = forbidden_in_attribute;
    let Some(name) = name_in_namespace(scope, ns.as_deref(), &qname, forbidden, caller) else {
        return;
    };
    if let Some(attr) = super::attr::new_detached_attr(scope, name) {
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
    if let Some(name) = ctor_name
        && let Some(ctor_val) = get_prop(scope, global, name)
        && let Ok(ctor) = v8::Local::<v8::Function>::try_from(ctor_val)
        && let Some(empty) = v8_str(scope, "")
    {
        v8::tc_scope!(let tc, scope);
        if let Some(ev) = ctor.new_instance(tc, &[empty.into()]) {
            rv.set(ev.into());
            return;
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
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'importNode' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let node_val = args.get(0);
    let deep = args.length() >= 2 && args.get(1).boolean_value(scope);
    if let Some(copy) = super::attr::copy_attr(scope, node_val) {
        rv.set(copy.into());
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
    let Some(copy) = copy_node(scope, src_id, deep, Some(doc_id)) else {
        return;
    };
    if Language::of(scope, copy).scripting {
        custom_elements::lifecycle::upgrade_all(scope, &[copy]);
    }
    if let Some(copy) = wrap_node(scope, copy) {
        rv.set(copy.into());
    }
}

fn doc_adopt_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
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
        let (owner_id, name) = {
            let st = rc.borrow();
            (st.owner_node_id, st.name.clone())
        };
        if let Some(oid) = owner_id {
            let snap = super::attr::read_attr_value(scope, node_val).unwrap_or_default();
            if let Some(owner_el) = wrap_node(scope, oid) {
                change_attribute(scope, owner_el, oid, &name, None);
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
        mark_children_and_maybe_style_dirty(scope, &[pid], &[nid], &[]);
        if has_active_mutation_observers(scope)
            && let Some(p_obj) = wrap_node(scope, pid)
        {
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
    set_subtree_owner_doc(scope, nid, doc_id);
    rv.set(node_val);
}

// ---------------------------------------------------------------------------
// ParentNode mutation methods (`append`, `prepend`, `replaceChildren`)
// ---------------------------------------------------------------------------

/// Install native `Document`, `HTMLDocument`, and main-window `window.document`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Document, doc_ctor, 0)
        .inherit(InterfaceId::Node)
        // Creation
        .method("createElement", doc_create_element, 1)
        .method("createElementNS", doc_create_element_ns, 2)
        .method("createTextNode", doc_create_text_node, 1)
        .method("createComment", doc_create_comment, 1)
        .method(
            "createProcessingInstruction",
            doc_create_processing_instruction,
            2,
        )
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
        .method("append", parent_child::append, 0)
        .method("prepend", parent_child::prepend, 0)
        .method("replaceChildren", parent_child::replace_children, 0)
        .method("moveBefore", parent_child::move_before, 2)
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
        .getter("pictureInPictureEnabled", props::doc_get_true)
        .getter("timeline", timeline_html::doc_get_timeline)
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

    timeline_html::install(scope);

    // Install canonical `[LegacyUnforgeable]` `window.document` on the main
    // Window context (not in `context_hook`, so child iframe realms can mount
    // their own iframe document cleanly).
    let _ = get_or_create_document(scope);
    install_window_document_accessor(scope);
}
