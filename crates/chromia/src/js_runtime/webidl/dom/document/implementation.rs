//! `document.implementation` (<https://dom.spec.whatwg.org/#interface-domimplementation>).

use crate::dom::NodeId;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, set_private, throw_dom_exception, throw_type_error,
    to_rust_string,
};
use crate::js_runtime::webidl::dom::arena_ops::{HTML_NS, SVG_NS, with_dom_mut};
use crate::js_runtime::webidl::dom::document::{
    alloc_detached_document_node, new_detached_document, require_doc_id,
};
use crate::js_runtime::webidl::dom::element_attrs::parse_nullable_ns;
use crate::js_runtime::webidl::dom::names::element_name;
use crate::js_runtime::webidl::dom::node_mutations::remove;
use crate::js_runtime::webidl::dom::placement::Call;
use crate::js_runtime::webidl::dom::wrapper::{register_xml_doc, try_node_id, wrap_node};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_DOC_IMPL: &str = "__bo_doc_impl__";

fn impl_create_html_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let title = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        Some(s)
    } else {
        None
    };
    let doc_id = with_dom_mut(scope, |dom| {
        let d = alloc_detached_document_node(dom);
        let dt = dom.create_doctype("html".to_string(), String::new(), String::new());
        dom.append_child(d, dt);
        let html = dom.create_element(QualName::new("html"), Vec::new());
        let head = dom.create_element(QualName::new("head"), Vec::new());
        if let Some(t) = title {
            let title_el = dom.create_element(QualName::new("title"), Vec::new());
            let txt = dom.create_text(t);
            dom.append_child(title_el, txt);
            dom.append_child(head, title_el);
        }
        let body = dom.create_element(QualName::new("body"), Vec::new());
        dom.append_child(html, head);
        dom.append_child(html, body);
        dom.append_child(d, html);
        d.to_raw()
    });
    if let Some(obj) = doc_id.and_then(|id| new_detached_document(scope, id)) {
        rv.set(obj.into());
    }
}

fn impl_create_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let qname = if args.length() >= 2 && !args.get(1).is_null() {
        let Some(s) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        s
    } else {
        String::new()
    };
    let root_name = if qname.is_empty() {
        None
    } else {
        let caller = "Failed to execute 'createDocument' on 'DOMImplementation'";
        let Some(name) = element_name(scope, ns.as_deref(), &qname, caller) else {
            return;
        };
        Some(name)
    };
    let doctype_id = if args.get(2).is_null_or_undefined() {
        None
    } else if WebIdlStore::is_instance(scope, args.get(2), InterfaceId::DocumentType) {
        try_node_id(scope, args.get(2))
    } else {
        let call = Call::method("DOMImplementation", "createDocument");
        call.throw_type_error(scope, "parameter 3 is not of type 'DocumentType'.");
        return;
    };
    if let Some(doctype) = doctype_id {
        remove(scope, doctype);
    }
    let content_type = match ns.as_deref() {
        Some(HTML_NS) => "application/xhtml+xml",
        Some(SVG_NS) => "image/svg+xml",
        _ => "application/xml",
    };
    let doc_id = with_dom_mut(scope, |dom| {
        let d = alloc_detached_document_node(dom);
        if let Some(dt) = doctype_id {
            dom.append_child(d, NodeId::from_raw(dt));
        }
        if let Some(name) = root_name {
            let root = dom.create_element(name, Vec::new());
            dom.append_child(d, root);
        }
        d.to_raw()
    });
    if let Some(id) = doc_id {
        register_xml_doc(scope, id, content_type);
        if let Some(obj) = wrap_node(scope, id) {
            rv.set(obj.into());
        }
    }
}

fn impl_create_document_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 3 {
        throw_type_error(
            scope,
            "Failed to execute 'createDocumentType' on 'DOMImplementation': 3 arguments required.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(public_id) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(system_id) = to_rust_string(scope, args.get(2)) else {
        return;
    };
    if name.contains(['\0', '\t', '\n', '\x0C', '\r', ' ', '>']) {
        let message = format!(
            "Failed to execute 'createDocumentType' on 'DOMImplementation': The provided doctype name ('{name}') contains an invalid character."
        );
        throw_dom_exception(scope, &message, "InvalidCharacterError");
        return;
    }
    let dt_id = with_dom_mut(scope, |dom| {
        dom.create_doctype(name, public_id, system_id).to_raw()
    });
    if let Some(obj) = dt_id.and_then(|id| wrap_node(scope, id)) {
        rv.set(obj.into());
    }
}

fn impl_has_feature<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

/// `document.implementation`, the same object each time.
pub(super) fn of_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_doc_id(scope, this).is_none() {
        return;
    }
    if let Some(known) = get_private(scope, this, PRIV_DOC_IMPL)
        && known.is_object()
    {
        rv.set(known);
        return;
    }
    if let Some(made) = WebIdlStore::new_instance(scope, InterfaceId::DomImplementation, ()) {
        set_private(scope, this, PRIV_DOC_IMPL, made.into());
        rv.set(made.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::DomImplementation)
        .method("createDocument", impl_create_document, 2)
        .method("createDocumentType", impl_create_document_type, 3)
        .method("createHTMLDocument", impl_create_html_document, 0)
        .method("hasFeature", impl_has_feature, 0)
        .finish();
}
