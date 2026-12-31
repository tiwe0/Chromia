//! Native V8 `AnimationTimeline`, `DocumentTimeline` (`document.timeline`),
//! `Document.parseHTMLUnsafe(html)`, declarative Shadow DOM adoption, and
//! `Element.prototype.{setHTMLUnsafe, getHTML}` (WHATWG HTML §13.3 / Web Animations).

use super::super::arena_ops::{
    is_in_active_document, mark_children_and_maybe_style_dirty, mark_layout_and_maybe_style_dirty,
    replace_children_with_html, with_dom, with_dom_mut,
};
use super::super::node_mutations::notify_subtree_disconnected;
use super::super::wrapper::{emit_child_list_mo, try_node_id, wrap_node};
use super::iframe_doc::{
    alloc_detached_document_node, new_detached_document, on_detached_from_doc,
    populate_document_from_html, root_document_id,
};
use super::require_doc_id;
use crate::dom::node::{NodeData, ShadowRootMode};
use crate::dom::{Dom, NodeId, ShadowTemplates};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_prop, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_DOC_TIMELINE: &str = "__chromia_doc_timeline__";
const PRIV_TL_START_MS: &str = "__chromia_tl_start_ms__";
const PRIV_TL_ORIGIN_TIME: &str = "__chromia_tl_origin_time__";
pub(crate) const PRIV_SR_SERIALIZABLE: &str = "__chromia_sr_serializable__";

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn doc_timeline_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DocumentTimeline': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let mut origin_time = 0.0_f64;
    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to construct 'DocumentTimeline': The provided value is not of type 'DocumentTimelineOptions'.",
            );
            return;
        };
        let Ok(ot_v) = try_get_prop(scope, opts, "originTime") else {
            return;
        };
        if !ot_v.is_undefined() {
            let Some(n) = ot_v.number_value(scope) else {
                return;
            };
            if !n.is_finite() {
                throw_type_error(
                    scope,
                    "Failed to construct 'DocumentTimeline': The provided double value is non-finite.",
                );
                return;
            }
            origin_time = n;
        }
    }
    let start = v8::Number::new(scope, now_ms());
    let origin = v8::Number::new(scope, origin_time);
    set_private(scope, args.this(), PRIV_TL_START_MS, start.into());
    set_private(scope, args.this(), PRIV_TL_ORIGIN_TIME, origin.into());
}

fn tl_get_current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let start = get_private(scope, args.this(), PRIV_TL_START_MS)
        .and_then(|v| v.number_value(scope))
        .unwrap_or_else(now_ms);
    let origin = get_private(scope, args.this(), PRIV_TL_ORIGIN_TIME)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let elapsed = (now_ms() - start) - origin;
    // Match Chrome's 0.1ms coarsened timeline precision.
    let coarsened = (elapsed * 10.0).floor() / 10.0;
    rv.set_double(coarsened);
}

/// Install static `Document.parseHTMLUnsafe(html)` on the `Document` constructor.
fn install_doc_statics_in_context(scope: &mut v8::PinScope) {
    if let Some(doc_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::Document)
        && let (Some(key), Some(func)) = (
            v8_str(scope, "parseHTMLUnsafe"),
            v8::Function::builder(doc_parse_html_unsafe)
                .length(1)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        )
    {
        func.set_name(key);
        let _ = doc_ctor.define_own_property(
            scope,
            key.into(),
            func.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AnimationTimeline)
        .getter("currentTime", tl_get_current_time)
        .finish();
    InterfaceBuilder::new(scope, InterfaceId::DocumentTimeline, doc_timeline_ctor, 0)
        .inherit(InterfaceId::AnimationTimeline)
        .finish();
    install_doc_statics_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_doc_statics_in_context);
}

/// `Document.prototype.timeline` getter (`[SameObject]` `DocumentTimeline`).
pub(super) fn doc_get_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_doc_id(scope, this).is_none() {
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_DOC_TIMELINE)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::DocumentTimeline) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    if let Some(tl) = ctor.new_instance(tc, &[]) {
        set_private(tc, this, PRIV_DOC_TIMELINE, tl.into());
        rv.set(tl.into());
    }
}

// ---------------------------------------------------------------------------
// Declarative Shadow DOM adoption (`<template shadowrootmode="open|closed">`)
// ---------------------------------------------------------------------------

/// Scan `root_id`'s descendants and convert declarative
/// `<template shadowrootmode="open|closed">` elements into real `ShadowRoot`s
/// attached to their parent host elements. Returns `(shadow_root_id, serializable)` pairs.
fn adopt_declarative_shadow_roots(dom: &mut Dom, root_id: u32) -> Vec<(u32, bool)> {
    let mut templates: Vec<(NodeId, NodeId, ShadowRootMode, bool)> = Vec::new();
    let mut stack = vec![NodeId::from_raw(root_id)];
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > 200_000 {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element()
            && el.name.local.eq_ignore_ascii_case("template")
            && let Some(parent_id) = node.parent
            && let Some(mode_attr) = el
                .attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case("shadowrootmode"))
        {
            let mode = if mode_attr.value.eq_ignore_ascii_case("open") {
                Some(ShadowRootMode::Open)
            } else if mode_attr.value.eq_ignore_ascii_case("closed") {
                Some(ShadowRootMode::Closed)
            } else {
                None
            };
            if let Some(m) = mode {
                let serializable = el
                    .attrs
                    .iter()
                    .any(|a| a.name.local.eq_ignore_ascii_case("shadowrootserializable"));
                templates.push((parent_id, nid, m, serializable));
                continue;
            }
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }

    let mut created = Vec::new();
    for (host_id, tpl_id, mode, serializable) in templates {
        let can_attach = dom
            .get(host_id)
            .and_then(|n| n.as_element())
            .is_some_and(|e| e.shadow_root.is_none());
        if !can_attach {
            continue;
        }
        let sr_id = dom.create_shadow_root(host_id, mode);
        let tpl_children = dom.children(tpl_id);
        for cid in tpl_children {
            dom.detach(cid);
            dom.append_child(sr_id, cid);
        }
        dom.detach(tpl_id);
        created.push((sr_id.to_raw(), serializable));
        // Recursively adopt nested declarative shadow roots inside the new shadow tree.
        let nested = adopt_declarative_shadow_roots(dom, sr_id.to_raw());
        created.extend(nested);
    }
    created
}

fn mark_created_shadow_roots(scope: &mut v8::PinScope, created: &[(u32, bool)]) {
    for &(sr_id, serializable) in created {
        if serializable && let Some(sr_obj) = wrap_node(scope, sr_id) {
            let yes = v8::Boolean::new(scope, true);
            set_private(scope, sr_obj, PRIV_SR_SERIALIZABLE, yes.into());
        }
    }
}

/// Static `Document.parseHTMLUnsafe(html)` (WHATWG HTML §13.3).
fn doc_parse_html_unsafe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'parseHTMLUnsafe' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(html) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((doc_id, created_srs)) = with_dom_mut(scope, |dom| {
        let id = alloc_detached_document_node(dom).to_raw();
        populate_document_from_html(dom, id, &html);
        let srs = adopt_declarative_shadow_roots(dom, id);
        (id, srs)
    }) else {
        return;
    };
    mark_created_shadow_roots(scope, &created_srs);
    if let Some(doc_obj) = new_detached_document(scope, doc_id) {
        rv.set(doc_obj.into());
    }
}

// ---------------------------------------------------------------------------
// `Element.prototype.setHTMLUnsafe(html)` & `Element.prototype.getHTML(opts?)`
// ---------------------------------------------------------------------------

/// `Element.prototype.setHTMLUnsafe(html)` (WHATWG HTML §13.3).
pub(crate) fn el_set_html_unsafe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setHTMLUnsafe' on 'Element': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(html) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let (was_connected, prev_doc) = with_dom(scope, |dom| {
        (is_in_active_document(dom, nid), root_document_id(dom, nid))
    })
    .unwrap_or((false, None));
    let (old_kids, new_kids, created_srs) = with_dom_mut(scope, |dom| {
        let (old_c, new_c) = replace_children_with_html(dom, nid, &html);
        let srs = adopt_declarative_shadow_roots(dom, nid);
        (old_c, new_c, srs)
    })
    .unwrap_or_default();
    mark_created_shadow_roots(scope, &created_srs);
    for &old in &old_kids {
        on_detached_from_doc(scope, old, prev_doc);
    }
    if created_srs.is_empty() {
        mark_children_and_maybe_style_dirty(scope, &[nid], &old_kids, &new_kids);
    } else {
        mark_layout_and_maybe_style_dirty(scope, &[nid], &old_kids, &new_kids);
    }
    for &old in &old_kids {
        notify_subtree_disconnected(scope, old, was_connected);
    }
    emit_child_list_mo(scope, nid, &new_kids, &old_kids, None, None);
}

/// The shadow roots below `node_id` that `getHTML()` writes, with their
/// `<template>` start tags.
fn shadow_templates(
    scope: &mut v8::PinScope,
    node_id: u32,
    serializable: bool,
    explicit: &[u32],
) -> ShadowTemplates {
    let mut templates = ShadowTemplates::new();
    let mut trees = vec![NodeId::from_raw(node_id)];
    while let Some(tree) = trees.pop() {
        let roots = with_dom(scope, |dom| {
            let elements = dom.preorder(tree).filter_map(|n| n.as_element());
            let roots = elements.filter_map(|el| el.shadow_root);
            let modes = roots.filter_map(|id| match dom.get(id)?.data {
                NodeData::ShadowRoot { mode, .. } => Some((id, mode)),
                _ => None,
            });
            modes.collect::<Vec<_>>()
        });
        for (id, mode) in roots.unwrap_or_default() {
            let is_serializable = wrap_node(scope, id.to_raw())
                .and_then(|root| get_private(scope, root, PRIV_SR_SERIALIZABLE))
                .is_some_and(|v| v.boolean_value(scope));
            if explicit.contains(&id.to_raw()) || (serializable && is_serializable) {
                let mode = match mode {
                    ShadowRootMode::Open => "open",
                    ShadowRootMode::Closed => "closed",
                };
                let flag = match is_serializable {
                    true => " shadowrootserializable=\"\"",
                    false => "",
                };
                let tag = format!("<template shadowrootmode=\"{mode}\"{flag}>");
                templates.insert(id, tag);
                trees.push(id);
            }
        }
    }
    templates
}

/// `Element.prototype.getHTML(options?)` (WHATWG HTML §13.3).
pub(crate) fn el_get_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let mut serializable_shadow_roots = false;
    let mut explicit_shadow_roots: Vec<u32> = Vec::new();
    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to execute 'getHTML' on 'Element': parameter 1 is not of type 'GetHTMLOptions'.",
            );
            return;
        };
        match try_get_opt_bool(scope, opts, "serializableShadowRoots") {
            Ok(Some(b)) => serializable_shadow_roots = b,
            Ok(None) => {}
            Err(()) => return,
        }
        let Ok(sr_val) = try_get_prop(scope, opts, "shadowRoots") else {
            return;
        };
        if !sr_val.is_undefined() {
            if let Ok(arr) = v8::Local::<v8::Array>::try_from(sr_val) {
                for i in 0..arr.length() {
                    if let Some(item) = arr.get_index(scope, i) {
                        if let Some(sr_id) = try_node_id(scope, item) {
                            explicit_shadow_roots.push(sr_id);
                        } else {
                            throw_type_error(
                                scope,
                                "Failed to execute 'getHTML' on 'Element': shadowRoots entries must be ShadowRoot objects.",
                            );
                            return;
                        }
                    }
                }
            } else {
                throw_type_error(
                    scope,
                    "Failed to execute 'getHTML' on 'Element': Failed to read the 'shadowRoots' property: Value is not iterable.",
                );
                return;
            }
        }
    }

    let templates = if serializable_shadow_roots || !explicit_shadow_roots.is_empty() {
        shadow_templates(
            scope,
            nid,
            serializable_shadow_roots,
            &explicit_shadow_roots,
        )
    } else {
        ShadowTemplates::new()
    };
    let html = with_dom(scope, |dom| {
        dom.serialize_with_shadow_roots(NodeId::from_raw(nid), &templates)
    })
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &html) {
        rv.set(s.into());
    }
}
