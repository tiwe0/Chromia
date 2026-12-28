//! Query and collection helpers for native V8 `Document` (Wave 3B).

use super::super::arena_ops::{
    child_element_ids, find_element_by_id_in_root, get_attr, query_selector_in_root, with_dom,
    SVG_NS,
};
use super::super::wrapper::{try_node_id, wrap_node};
use super::require_doc_id;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    get_private, make_array_iterator, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::collections::{new_html_collection, new_node_list};
use deno_core::v8;

const PRIV_DOC_ALL: &str = "__bo_doc_all__";
const MAX_WALK: usize = 200_000;

fn collect_elements_matching(
    dom: &Dom,
    root_id: u32,
    mut pred: impl FnMut(&crate::dom::node::ElementData) -> bool,
) -> Vec<u32> {
    let mut out = Vec::new();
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
        if let Some(el) = node.as_element() {
            if pred(el) {
                out.push(nid.to_raw());
            }
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    out
}

fn wrap_ids_as_vec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ids: &[u32],
) -> Vec<v8::Local<'s, v8::Value>> {
    let mut vals: Vec<v8::Local<v8::Value>> = Vec::with_capacity(ids.len());
    for &id in ids {
        if let Some(obj) = wrap_node(scope, id) {
            vals.push(obj.into());
        }
    }
    vals
}

fn make_doc_html_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ids: &[u32],
) -> Option<v8::Local<'s, v8::Object>> {
    let vals = wrap_ids_as_vec(scope, ids);
    new_html_collection(scope, &vals)
}

fn make_doc_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ids: &[u32],
) -> Option<v8::Local<'s, v8::Object>> {
    let vals = wrap_ids_as_vec(scope, ids);
    new_node_list(scope, &vals)
}

pub(crate) fn doc_get_element_by_id<'s>(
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
            "Failed to execute 'getElementById' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(target) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        find_element_by_id_in_root(dom, doc_id, &target)
    })
    .flatten();
    match found.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(crate) fn doc_get_elements_by_tag_name<'s>(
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
            "Failed to execute 'getElementsByTagName' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(tag) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        if tag == "*" {
            collect_elements_matching(dom, doc_id, |_| true)
        } else {
            collect_elements_matching(dom, doc_id, |el| el.name.local.eq_ignore_ascii_case(&tag))
        }
    })
    .unwrap_or_default();
    if let Some(col) = make_doc_html_collection(scope, &ids) {
        rv.set(col.into());
    }
}

pub(crate) fn doc_get_elements_by_tag_name_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'getElementsByTagNameNS' on 'Document': 2 arguments required.",
        );
        return;
    }
    let ns_arg = args.get(0);
    let ns_opt: Option<String> = if ns_arg.is_null() || ns_arg.is_undefined() {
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
    let Some(local) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |el| {
            let local_ok = local == "*" || el.name.local == local;
            if !local_ok {
                return false;
            }
            match ns_opt.as_deref() {
                Some("*") => true,
                Some(SVG_NS) => {
                    el.name.ns.as_deref() == Some(SVG_NS)
                        || super::super::arena_ops::is_svg_tag(&el.name.local.to_ascii_lowercase())
                }
                Some(want) => el.name.ns.as_deref() == Some(want),
                None => el.name.ns.is_none(),
            }
        })
    })
    .unwrap_or_default();
    if let Some(col) = make_doc_html_collection(scope, &ids) {
        rv.set(col.into());
    }
}

pub(crate) fn doc_get_elements_by_class_name<'s>(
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
            "Failed to execute 'getElementsByClassName' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let wanted: Vec<&str> = raw.split_ascii_whitespace().collect();
    let ids = if wanted.is_empty() {
        Vec::new()
    } else {
        with_dom(scope, |dom| {
            collect_elements_matching(dom, doc_id, |el| {
                let Some(cls) = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("class"))
                else {
                    return false;
                };
                wanted
                    .iter()
                    .all(|w| cls.value.split_ascii_whitespace().any(|t| t == *w))
            })
        })
        .unwrap_or_default()
    };
    if let Some(col) = make_doc_html_collection(scope, &ids) {
        rv.set(col.into());
    }
}

pub(crate) fn doc_get_elements_by_name<'s>(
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
            "Failed to execute 'getElementsByName' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(target) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |el| {
            el.attrs
                .iter()
                .any(|a| a.name.local.eq_ignore_ascii_case("name") && a.value == target)
        })
    })
    .unwrap_or_default();
    if let Some(nl) = make_doc_node_list(scope, &ids) {
        rv.set(nl.into());
    }
}

pub(crate) fn doc_query_selector<'s>(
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
            "Failed to execute 'querySelector' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(sel) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let res = with_dom(scope, |dom| query_selector_in_root(dom, doc_id, &sel, true));
    match res {
        Some(Ok(ids)) => match ids.first().and_then(|&id| wrap_node(scope, id)) {
            Some(obj) => rv.set(obj.into()),
            None => rv.set_null(),
        },
        Some(Err(err)) => throw_dom_exception(
            scope,
            &format!("Failed to execute 'querySelector' on 'Document': '{sel}' is not a valid selector ({err})."),
            "SyntaxError",
        ),
        None => rv.set_null(),
    }
}

pub(crate) fn doc_query_selector_all<'s>(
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
            "Failed to execute 'querySelectorAll' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(sel) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let res = with_dom(scope, |dom| {
        query_selector_in_root(dom, doc_id, &sel, false)
    });
    match res {
        Some(Ok(ids)) => {
            if let Some(nl) = make_doc_node_list(scope, &ids) {
                rv.set(nl.into());
            }
        }
        Some(Err(err)) => throw_dom_exception(
            scope,
            &format!("Failed to execute 'querySelectorAll' on 'Document': '{sel}' is not a valid selector ({err})."),
            "SyntaxError",
        ),
        None => {
            if let Some(nl) = make_doc_node_list(scope, &[]) {
                rv.set(nl.into());
            }
        }
    }
}

fn doc_tag_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    tag: &str,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |el| el.name.local.eq_ignore_ascii_case(tag))
    })
    .unwrap_or_default();
    if let Some(col) = make_doc_html_collection(scope, &ids) {
        rv.set(col.into());
    }
}

pub(crate) fn doc_get_scripts<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_tag_collection(s, a, rv, "script");
}
pub(crate) fn doc_get_forms<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_tag_collection(s, a, rv, "form");
}
pub(crate) fn doc_get_images<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_tag_collection(s, a, rv, "img");
}
pub(crate) fn doc_get_embeds<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    doc_tag_collection(s, a, rv, "embed");
}

pub(crate) fn doc_get_links<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |el| {
            (el.name.local.eq_ignore_ascii_case("a") || el.name.local.eq_ignore_ascii_case("area"))
                && el
                    .attrs
                    .iter()
                    .any(|a| a.name.local.eq_ignore_ascii_case("href"))
        })
    })
    .unwrap_or_default();
    if let Some(col) = make_doc_html_collection(scope, &ids) {
        rv.set(col.into());
    }
}

pub(crate) fn doc_get_anchors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |el| {
            el.name.local.eq_ignore_ascii_case("a")
                && el
                    .attrs
                    .iter()
                    .any(|a| a.name.local.eq_ignore_ascii_case("name"))
        })
    })
    .unwrap_or_default();
    if let Some(col) = make_doc_html_collection(scope, &ids) {
        rv.set(col.into());
    }
}

pub(crate) fn doc_get_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let ids = with_dom(scope, |dom| child_element_ids(dom, doc_id)).unwrap_or_default();
    if let Some(col) = make_doc_html_collection(scope, &ids) {
        rv.set(col.into());
    }
}

pub(crate) fn doc_get_first_element_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let first = with_dom(scope, |dom| child_element_ids(dom, doc_id).first().copied()).flatten();
    match first.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(crate) fn doc_get_last_element_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let last = with_dom(scope, |dom| child_element_ids(dom, doc_id).last().copied()).flatten();
    match last.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

pub(crate) fn doc_get_child_element_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = require_doc_id(scope, args.this()) else {
        return;
    };
    let n = with_dom(scope, |dom| child_element_ids(dom, doc_id).len()).unwrap_or(0);
    rv.set_uint32(n as u32);
}

// ---------------------------------------------------------------------------
// `document.all` (iterable `HTMLAllCollection`-shaped helper)
// ---------------------------------------------------------------------------

fn all_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = try_node_id(scope, args.data()) else {
        return;
    };
    let n = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |_| true).len()
    })
    .unwrap_or(0);
    rv.set_uint32(n as u32);
}

fn all_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = try_node_id(scope, args.data()) else {
        return;
    };
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |_| true)
            .get(idx as usize)
            .copied()
    })
    .flatten();
    match found.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn all_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = try_node_id(scope, args.data()) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        if let Some(id) = find_element_by_id_in_root(dom, doc_id, &name) {
            return Some(id);
        }
        collect_elements_matching(dom, doc_id, |el| {
            el.attrs
                .iter()
                .any(|a| a.name.local.eq_ignore_ascii_case("name") && a.value == name)
        })
        .into_iter()
        .next()
    })
    .flatten();
    match found.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn all_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(doc_id) = try_node_id(scope, args.data()) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        collect_elements_matching(dom, doc_id, |_| true)
    })
    .unwrap_or_default();
    let mut vals: Vec<v8::Local<v8::Value>> = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(obj) = wrap_node(scope, id) {
            vals.push(obj.into());
        }
    }
    if let Some(iter) = make_array_iterator(scope, &vals) {
        rv.set(iter);
    }
}

pub(crate) fn doc_get_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_doc_id(scope, this).is_none() {
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_DOC_ALL) {
        if !existing.is_undefined() {
            rv.set(existing);
            return;
        }
    }
    let obj = v8::Object::new(scope);
    let data: v8::Local<v8::Value> = this.into();
    if let (Some(k), Some(g)) = (
        v8_str(scope, "length"),
        v8::Function::builder(all_get_length)
            .length(0)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let mut d = v8::PropertyDescriptor::new_from_get_set(g.into(), v8::undefined(scope).into());
        d.set_enumerable(true);
        d.set_configurable(true);
        let _ = obj.define_property(scope, k.into(), &d);
    }
    if let (Some(k), Some(f)) = (
        v8_str(scope, "item"),
        v8::Function::builder(all_item)
            .length(1)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8_str(scope, "namedItem"),
        v8::Function::builder(all_named_item)
            .length(1)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
    if let Some(iter_fn) = v8::Function::builder(all_iterator)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let sym = v8::Symbol::get_iterator(scope);
        let _ = obj.define_own_property(
            scope,
            sym.into(),
            iter_fn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    if let Some(tag) = v8_str(scope, "HTMLAllCollection") {
        let sym = v8::Symbol::get_to_string_tag(scope);
        let _ = obj.define_own_property(
            scope,
            sym.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    set_private(scope, this, PRIV_DOC_ALL, obj.into());
    rv.set(obj.into());
}

/// Detect `<meta charset="...">` if present, else Chrome's `"windows-1252"`.
pub(crate) fn detect_document_charset(dom: &Dom, doc_id: u32) -> String {
    let metas =
        collect_elements_matching(dom, doc_id, |el| el.name.local.eq_ignore_ascii_case("meta"));
    for mid in metas {
        if let Some(cs) = get_attr(dom, mid, "charset") {
            let trimmed = cs.trim();
            if trimmed.eq_ignore_ascii_case("utf-8") || trimmed.eq_ignore_ascii_case("utf8") {
                return "UTF-8".to_string();
            }
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "windows-1252".to_string()
}
