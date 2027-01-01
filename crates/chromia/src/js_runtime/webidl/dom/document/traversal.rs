//! `DOMImplementation`, `TreeWalker`, and `NodeIterator` helpers for native V8
//! `Document` (Wave 3B).
//!
//! Zero `v8::Global` GC-cycle roots and zero per-call `v8::FunctionTemplate`
//! leaks: all state lives in `v8::Private` slots and methods use GC-collectable
//! `v8::Function::builder`.

use crate::dom::node::QualName;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_dom_exception, throw_type_error, to_rust_string,
    v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, SVG_NS, child_node_ids, node_type, with_dom, with_dom_mut,
};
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
const PRIV_TW_STATE: &str = "__bo_tw_state__";
const PRIV_TW_ROOT: &str = "__bo_tw_root__";
const PRIV_TW_CURRENT: &str = "__bo_tw_current__";
const PRIV_TW_FILTER: &str = "__bo_tw_filter__";
const PRIV_NI_INDEX: &str = "__bo_ni_index__";
const MAX_WALK: usize = 200_000;

// ---------------------------------------------------------------------------
// `Document.implementation` (`DOMImplementation`)
// ---------------------------------------------------------------------------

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

fn attach_method<F: v8::MapFnTo<v8::FunctionCallback>>(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    cb: F,
) {
    if let (Some(k), Some(f)) = (
        v8_str(scope, name),
        v8::Function::builder(cb)
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        f.set_name(k);
        let _ = obj.set(scope, k.into(), f.into());
    }
}

pub(crate) fn doc_get_implementation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_doc_id(scope, this).is_none() {
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_DOC_IMPL)
        && !existing.is_undefined()
    {
        rv.set(existing);
        return;
    }
    let obj = v8::Object::new(scope);
    attach_method(
        scope,
        obj,
        "createHTMLDocument",
        0,
        impl_create_html_document,
    );
    attach_method(scope, obj, "createDocument", 2, impl_create_document);
    attach_method(
        scope,
        obj,
        "createDocumentType",
        3,
        impl_create_document_type,
    );
    attach_method(scope, obj, "hasFeature", 0, impl_has_feature);
    if let Some(tag) = v8_str(scope, "DOMImplementation") {
        let sym = v8::Symbol::get_to_string_tag(scope);
        let _ = obj.define_own_property(
            scope,
            sym.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    set_private(scope, this, PRIV_DOC_IMPL, obj.into());
    rv.set(obj.into());
}

// ---------------------------------------------------------------------------
// `TreeWalker` & `NodeIterator` (DOM §6, cycle-free `v8::Private` state)
// ---------------------------------------------------------------------------

fn collect_tree_order(dom: &Dom, root_id: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![root_id];
    let mut visited = 0usize;
    while let Some(id) = stack.pop() {
        visited += 1;
        if visited > MAX_WALK {
            break;
        }
        out.push(id);
        let kids = child_node_ids(dom, id);
        for &cid in kids.iter().rev() {
            stack.push(cid);
        }
    }
    out
}

fn node_passes_filter(
    scope: &mut v8::PinScope,
    walker: v8::Local<v8::Object>,
    node_id: u32,
) -> Option<bool> {
    let mask = get_private(scope, walker, PRIV_TW_STATE)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0xFFFF_FFFF);
    let nt = with_dom(scope, |dom| node_type(dom, node_id)).unwrap_or(0);
    if nt == 0 || (mask & (1u32.wrapping_shl(nt - 1))) == 0 {
        return Some(false);
    }
    let Some(filter_val) = get_private(scope, walker, PRIV_TW_FILTER) else {
        return Some(true);
    };
    if filter_val.is_null_or_undefined() {
        return Some(true);
    }
    let Some(node_obj) = wrap_node(scope, node_id) else {
        return Some(false);
    };
    let res = if let Ok(f) = v8::Local::<v8::Function>::try_from(filter_val) {
        let undef = v8::undefined(scope);
        f.call(scope, undef.into(), &[node_obj.into()])?
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(filter_val) {
        if let Some(acc) = get_prop(scope, obj, "acceptNode")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            acc.call(scope, obj.into(), &[node_obj.into()])?
        } else {
            return Some(true);
        }
    } else {
        return Some(true);
    };
    Some(res.int32_value(scope).unwrap_or(1) == 1)
}

fn tw_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    walker: v8::Local<'s, v8::Object>,
    forward: bool,
    mut rv: v8::ReturnValue,
) {
    let Some(root_id) =
        get_private(scope, walker, PRIV_TW_ROOT).and_then(|v| try_node_id(scope, v))
    else {
        rv.set_null();
        return;
    };
    let cur_id = get_private(scope, walker, PRIV_TW_CURRENT)
        .and_then(|v| try_node_id(scope, v))
        .unwrap_or(root_id);
    let order = with_dom(scope, |dom| collect_tree_order(dom, root_id)).unwrap_or_default();
    let Some(pos) = order.iter().position(|&x| x == cur_id) else {
        rv.set_null();
        return;
    };
    let candidates: Vec<u32> = if forward {
        order[pos + 1..].to_vec()
    } else {
        order[..pos].iter().rev().copied().collect()
    };
    for cid in candidates {
        match node_passes_filter(scope, walker, cid) {
            Some(true) => {
                if let Some(obj) = wrap_node(scope, cid) {
                    set_private(scope, walker, PRIV_TW_CURRENT, obj.into());
                    rv.set(obj.into());
                    return;
                }
            }
            Some(false) => continue,
            None => return,
        }
    }
    rv.set_null();
}

fn tw_next_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tw_step(scope, args.this(), true, rv);
}

fn tw_prev_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tw_step(scope, args.this(), false, rv);
}

fn tw_get_current<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_TW_CURRENT) {
        rv.set(v);
    } else {
        rv.set_null();
    }
}

fn tw_set_current<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if try_node_id(scope, val).is_none() {
        throw_type_error(
            scope,
            "Failed to set the 'currentNode' property on 'TreeWalker': Failed to convert value to 'Node'.",
        );
        return;
    }
    set_private(scope, args.this(), PRIV_TW_CURRENT, val);
}

fn ni_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iter_obj: v8::Local<'s, v8::Object>,
    forward: bool,
    mut rv: v8::ReturnValue,
) {
    let Some(root_id) =
        get_private(scope, iter_obj, PRIV_TW_ROOT).and_then(|v| try_node_id(scope, v))
    else {
        rv.set_null();
        return;
    };
    let order = with_dom(scope, |dom| collect_tree_order(dom, root_id)).unwrap_or_default();
    let idx = get_private(scope, iter_obj, PRIV_NI_INDEX)
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(-1);
    if forward {
        let start = (idx + 1).max(0) as usize;
        for (offset, &cid) in order.iter().enumerate().skip(start) {
            match node_passes_filter(scope, iter_obj, cid) {
                Some(true) => {
                    let ni = v8::Integer::new(scope, offset as i32);
                    set_private(scope, iter_obj, PRIV_NI_INDEX, ni.into());
                    if let Some(obj) = wrap_node(scope, cid) {
                        rv.set(obj.into());
                        return;
                    }
                }
                Some(false) => continue,
                None => return,
            }
        }
    } else if idx > 0 {
        for offset in (0..idx as usize).rev() {
            let cid = order[offset];
            match node_passes_filter(scope, iter_obj, cid) {
                Some(true) => {
                    let ni = v8::Integer::new(scope, offset as i32);
                    set_private(scope, iter_obj, PRIV_NI_INDEX, ni.into());
                    if let Some(obj) = wrap_node(scope, cid) {
                        rv.set(obj.into());
                        return;
                    }
                }
                Some(false) => continue,
                None => return,
            }
        }
    }
    rv.set_null();
}

fn ni_next_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    ni_step(scope, args.this(), true, rv);
}

fn ni_prev_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    ni_step(scope, args.this(), false, rv);
}

fn ni_detach<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn build_traversal_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    is_walker: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let iface = if is_walker {
        "createTreeWalker"
    } else {
        "createNodeIterator"
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{iface}' on 'Document': 1 argument required, but only 0 present."
            ),
        );
        return None;
    }
    let root = args.get(0);
    if try_node_id(scope, root).is_none() {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{iface}' on 'Document': parameter 1 is not of type 'Node'."
            ),
        );
        return None;
    }
    let what_to_show = if args.length() >= 2 && !args.get(1).is_undefined() {
        args.get(1).uint32_value(scope)?
    } else {
        0xFFFF_FFFF
    };
    let filter: v8::Local<v8::Value> = if args.length() >= 3 && !args.get(2).is_undefined() {
        args.get(2)
    } else {
        v8::null(scope).into()
    };

    let obj = v8::Object::new(scope);
    let mask_v = v8::Integer::new_from_unsigned(scope, what_to_show);
    set_private(scope, obj, PRIV_TW_ROOT, root);
    set_private(scope, obj, PRIV_TW_CURRENT, root);
    set_private(scope, obj, PRIV_TW_STATE, mask_v.into());
    set_private(scope, obj, PRIV_TW_FILTER, filter);
    let neg1 = v8::Integer::new(scope, -1);
    set_private(scope, obj, PRIV_NI_INDEX, neg1.into());

    if let Some(k) = v8_str(scope, "root") {
        let _ = obj.set(scope, k.into(), root);
    }
    if let Some(k) = v8_str(scope, "whatToShow") {
        let _ = obj.set(scope, k.into(), mask_v.into());
    }
    if let Some(k) = v8_str(scope, "filter") {
        let _ = obj.set(scope, k.into(), filter);
    }

    if is_walker {
        if let (Some(k), Some(g), Some(s)) = (
            v8_str(scope, "currentNode"),
            v8::Function::builder(tw_get_current)
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
            v8::Function::builder(tw_set_current)
                .length(1)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        ) {
            let mut d = v8::PropertyDescriptor::new_from_get_set(g.into(), s.into());
            d.set_enumerable(true);
            d.set_configurable(true);
            let _ = obj.define_property(scope, k.into(), &d);
        }
        attach_method(scope, obj, "nextNode", 0, tw_next_node);
        attach_method(scope, obj, "previousNode", 0, tw_prev_node);
        attach_method(scope, obj, "firstChild", 0, tw_next_node);
        attach_method(scope, obj, "nextSibling", 0, tw_next_node);
        attach_method(scope, obj, "previousSibling", 0, tw_prev_node);
        attach_method(scope, obj, "parentNode", 0, tw_prev_node);
        attach_method(scope, obj, "lastChild", 0, tw_prev_node);
    } else {
        attach_method(scope, obj, "nextNode", 0, ni_next_node);
        attach_method(scope, obj, "previousNode", 0, ni_prev_node);
        attach_method(scope, obj, "detach", 0, ni_detach);
    }
    Some(obj)
}

pub(crate) fn doc_create_tree_walker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if let Some(obj) = build_traversal_obj(scope, &args, true) {
        rv.set(obj.into());
    }
}

pub(crate) fn doc_create_node_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    if let Some(obj) = build_traversal_obj(scope, &args, false) {
        rv.set(obj.into());
    }
}
