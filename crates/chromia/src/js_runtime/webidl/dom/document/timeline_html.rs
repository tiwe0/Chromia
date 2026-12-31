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
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    define_on_global, get_private, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_prop, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_DOC_TIMELINE: &str = "__chromia_doc_timeline__";
const PRIV_TL_START_MS: &str = "__chromia_tl_start_ms__";
const PRIV_TL_ORIGIN_TIME: &str = "__chromia_tl_origin_time__";
pub(crate) const PRIV_SR_SERIALIZABLE: &str = "__chromia_sr_serializable__";

struct TimelineTemplates {
    anim_timeline: v8::Global<v8::FunctionTemplate>,
    doc_timeline: v8::Global<v8::FunctionTemplate>,
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn anim_timeline_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'AnimationTimeline': Illegal constructor",
    );
}

fn doc_timeline_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DocumentTimeline': Please use the 'new' operator.",
        );
        return;
    }
    let mut origin_time = 0.0_f64;
    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to construct 'DocumentTimeline': parameter 1 is not of type 'DocumentTimelineOptions'.",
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

fn ensure_timeline_templates(scope: &mut v8::PinScope) {
    if scope.get_slot::<TimelineTemplates>().is_some() {
        return;
    }
    let tag_sym = v8::Symbol::get_to_string_tag(scope);

    let anim_t = v8::FunctionTemplate::builder(anim_timeline_ctor)
        .length(0)
        .build(scope);
    if let Some(name) = v8_str(scope, "AnimationTimeline") {
        anim_t.set_class_name(name);
        anim_t.prototype_template(scope).set_with_attr(
            tag_sym.into(),
            name.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    anim_t.read_only_prototype();
    let anim_sig = v8::Signature::new(scope, anim_t);
    let ct_fn = v8::FunctionTemplate::builder(tl_get_current_time)
        .length(0)
        .signature(anim_sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(gn) = v8_str(scope, "get currentTime") {
        ct_fn.set_class_name(gn);
    }
    if let Some(k) = v8_str(scope, "currentTime") {
        anim_t.prototype_template(scope).set_accessor_property(
            k.into(),
            Some(ct_fn),
            None,
            v8::PropertyAttribute::NONE,
        );
    }

    let doc_t = v8::FunctionTemplate::builder(doc_timeline_ctor)
        .length(0)
        .build(scope);
    if let Some(name) = v8_str(scope, "DocumentTimeline") {
        doc_t.set_class_name(name);
        doc_t.prototype_template(scope).set_with_attr(
            tag_sym.into(),
            name.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    doc_t.read_only_prototype();
    doc_t.inherit(anim_t);

    let cache = TimelineTemplates {
        anim_timeline: v8::Global::new(scope, anim_t),
        doc_timeline: v8::Global::new(scope, doc_t),
    };
    scope.set_slot(cache);
}

fn install_timelines_and_doc_statics_in_context(scope: &mut v8::PinScope) {
    if let Some((anim_t, doc_t)) = scope.get_slot::<TimelineTemplates>().map(|c| {
        (
            v8::Local::new(scope, &c.anim_timeline),
            v8::Local::new(scope, &c.doc_timeline),
        )
    }) && let Some(anim_fn) = anim_t.get_function(scope)
    {
        if let Some(n) = v8_str(scope, "AnimationTimeline") {
            anim_fn.set_name(n);
        }
        define_on_global(scope, "AnimationTimeline", anim_fn.into());
        if let Some(doc_fn) = doc_t.get_function(scope) {
            if let Some(n) = v8_str(scope, "DocumentTimeline") {
                doc_fn.set_name(n);
            }
            let _ = doc_fn.set_prototype(scope, anim_fn.into());
            define_on_global(scope, "DocumentTimeline", doc_fn.into());
        }
    }

    // Install static `Document.parseHTMLUnsafe(html)` on `Document` constructor.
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
    ensure_timeline_templates(scope);
    install_timelines_and_doc_statics_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_timelines_and_doc_statics_in_context);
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
    let Some(doc_t) = scope
        .get_slot::<TimelineTemplates>()
        .map(|c| v8::Local::new(scope, &c.doc_timeline))
    else {
        return;
    };
    let Some(ctor) = doc_t.get_function(scope) else {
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

fn escape_attr_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\u{00a0}' => out.push_str("&nbsp;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_text_content(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{00a0}' => out.push_str("&nbsp;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_void_html_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn serialize_children_with_shadows(
    scope: &mut v8::PinScope,
    parent_id: u32,
    serializable_shadow_roots: bool,
    explicit_shadow_roots: &[u32],
    depth: usize,
    out: &mut String,
) {
    if depth > 256 {
        return;
    }
    let child_ids: Vec<u32> = with_dom(scope, |dom| {
        dom.children(NodeId::from_raw(parent_id))
            .into_iter()
            .map(NodeId::to_raw)
            .collect()
    })
    .unwrap_or_default();

    for cid in child_ids {
        enum NodeSnap {
            Text(String),
            Comment(String),
            Element {
                tag: String,
                attrs: Vec<(String, String)>,
                shadow_root: Option<(u32, ShadowRootMode)>,
            },
            Other,
        }
        let snap = with_dom(scope, |dom| {
            let node = dom.get(NodeId::from_raw(cid))?;
            Some(match &node.data {
                NodeData::Text(t) => NodeSnap::Text(t.clone()),
                NodeData::Comment(c) => NodeSnap::Comment(c.clone()),
                NodeData::Element(el) => {
                    let sr =
                        el.shadow_root
                            .and_then(|sr_id| match dom.get(sr_id).map(|n| &n.data) {
                                Some(NodeData::ShadowRoot { mode, .. }) => {
                                    Some((sr_id.to_raw(), *mode))
                                }
                                _ => None,
                            });
                    NodeSnap::Element {
                        tag: el.name.local.clone(),
                        attrs: el
                            .attrs
                            .iter()
                            .map(|a| (a.name.local.clone(), a.value.clone()))
                            .collect(),
                        shadow_root: sr,
                    }
                }
                _ => NodeSnap::Other,
            })
        })
        .flatten();

        match snap {
            Some(NodeSnap::Text(t)) => out.push_str(&escape_text_content(&t)),
            Some(NodeSnap::Comment(c)) => {
                out.push_str("<!--");
                out.push_str(&c);
                out.push_str("-->");
            }
            Some(NodeSnap::Element {
                tag,
                attrs,
                shadow_root,
            }) => {
                out.push('<');
                out.push_str(&tag);
                for (k, v) in &attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    out.push_str(&escape_attr_value(v));
                    out.push('"');
                }
                out.push('>');
                if !is_void_html_tag(&tag.to_ascii_lowercase()) {
                    if let Some((sr_id, mode)) = shadow_root {
                        let is_serializable = wrap_node(scope, sr_id)
                            .and_then(|o| get_private(scope, o, PRIV_SR_SERIALIZABLE))
                            .is_some_and(|v| v.boolean_value(scope));
                        let include = explicit_shadow_roots.contains(&sr_id)
                            || (serializable_shadow_roots && is_serializable);
                        if include {
                            let mode_s = match mode {
                                ShadowRootMode::Open => "open",
                                ShadowRootMode::Closed => "closed",
                            };
                            out.push_str("<template shadowrootmode=\"");
                            out.push_str(mode_s);
                            out.push('"');
                            if is_serializable {
                                out.push_str(" shadowrootserializable=\"\"");
                            }
                            out.push('>');
                            serialize_children_with_shadows(
                                scope,
                                sr_id,
                                serializable_shadow_roots,
                                explicit_shadow_roots,
                                depth + 1,
                                out,
                            );
                            out.push_str("</template>");
                        }
                    }
                    serialize_children_with_shadows(
                        scope,
                        cid,
                        serializable_shadow_roots,
                        explicit_shadow_roots,
                        depth + 1,
                        out,
                    );
                    out.push_str("</");
                    out.push_str(&tag);
                    out.push('>');
                }
            }
            _ => {}
        }
    }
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

    let html = if !serializable_shadow_roots && explicit_shadow_roots.is_empty() {
        with_dom(scope, |dom| dom.serialize_inner_html(NodeId::from_raw(nid))).unwrap_or_default()
    } else {
        let mut out = String::new();
        serialize_children_with_shadows(
            scope,
            nid,
            serializable_shadow_roots,
            &explicit_shadow_roots,
            0,
            &mut out,
        );
        out
    };
    if let Some(s) = v8_str(scope, &html) {
        rv.set(s.into());
    }
}
