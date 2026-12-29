//! Native V8 WHATWG `HTMLScriptElement` (`313`), `HTMLLinkElement` (`311`),
//! `HTMLStyleElement` (`312`), `HTMLSlotElement` (`322`),
//! `HTMLDialogElement` (`315`), and `HTMLObjectElement` (`300`).

use crate::dom::node::NodeData;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_dom_exception, throw_type_error, to_rust_string,
    try_get_opt_bool, v8_str, InterfaceBuilder, ReflectAttr,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    child_node_ids, get_attr, has_attr, is_connected, mark_layout_dirty, with_dom, with_dom_mut,
};
use crate::js_runtime::webidl::dom::element_attrs::{
    remove_attribute_internal, set_attribute_internal,
};
use crate::js_runtime::webidl::dom::forms::validity::ctrl_get_validity;
use crate::js_runtime::webidl::dom::{try_node_id, wrap_node};
use crate::js_runtime::webidl::events::{dispatch_event_on, new_event};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::collections::{HashMap, HashSet};

const PRIV_EL_SHEET: &str = "__bo_el_stylesheet__";
const PRIV_SLOT_MANUAL: &str = "__bo_slot_manual_nodes__";

#[derive(Default)]
struct DialogModuleState {
    return_values: HashMap<u32, String>,
    modal_open: HashMap<u32, bool>,
    /// WHATWG HTML §4.12.1.1 `"force async"` flag for dynamically created
    /// `<script>` elements (set by `createElement`/`createElementNS`, cleared
    /// by assigning `script.async = ...` or adding an `async` content attr).
    force_async_scripts: HashSet<u32>,
}

/// Mark a newly created HTML `<script>` node as having the HTML §4.12.1.1
/// `"force async"` flag set (`script.async === true` without an `async` attr).
pub(crate) fn mark_script_force_async(scope: &mut v8::PinScope, node_id: u32) {
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, DialogModuleState::default) {
        rc.borrow_mut().force_async_scripts.insert(node_id);
    }
}

/// Clear the HTML §4.12.1.1 `"force async"` flag on a `<script>` node.
pub(crate) fn clear_script_force_async(scope: &mut v8::PinScope, node_id: u32) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<DialogModuleState>(scope) {
        rc.borrow_mut().force_async_scripts.remove(&node_id);
    }
}

/// Effective WHATWG HTML §4.12.1.1 `HTMLScriptElement.prototype.async` value:
/// `true` iff `"force async"` is set OR the element has an `async` attribute.
pub(crate) fn is_script_async(scope: &v8::PinScope, node_id: u32) -> bool {
    let forced = WebIdlStore::try_clone_module_rc::<DialogModuleState>(scope)
        .is_some_and(|rc| rc.borrow().force_async_scripts.contains(&node_id));
    forced || with_dom(scope, |dom| has_attr(dom, node_id, "async")).unwrap_or(false)
}

/// Clear transient per-document dialog and script force-async state on warm page reuse.
pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<DialogModuleState>(scope) {
        let mut st = rc.borrow_mut();
        st.return_values.clear();
        st.modal_open.clear();
        st.force_async_scripts.clear();
    }
}

// ---------------------------------------------------------------------------
// HTMLScriptElement
// ---------------------------------------------------------------------------

fn script_get_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let text = with_dom(scope, |dom| dom.text_content(NodeId::from_raw(id))).unwrap_or_default();
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}

fn script_set_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let _ = with_dom_mut(scope, |dom| {
        let nid = NodeId::from_raw(id);
        for c in dom.children(nid) {
            dom.detach(c);
        }
        if !text.is_empty() {
            let t = dom.create_text(text);
            dom.append_child(nid, t);
        }
    });
}

fn script_get_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    rv.set_bool(is_script_async(scope, id));
}

fn script_set_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    clear_script_force_async(scope, id);
    if args.get(0).boolean_value(scope) {
        set_attribute_internal(scope, this, id, "async", String::new());
    } else {
        let _ = remove_attribute_internal(scope, this, id, "async");
    }
}

fn script_supports<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'supports' on 'HTMLScriptElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(kind) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let ok = matches!(
        kind.as_str(),
        "classic" | "module" | "importmap" | "speculationrules"
    );
    rv.set_bool(ok);
}

// ---------------------------------------------------------------------------
// HTMLLinkElement & HTMLStyleElement `.sheet`
// ---------------------------------------------------------------------------

fn get_or_create_css_sheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    css_text: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(existing) = get_private(scope, el, PRIV_EL_SHEET) {
        if !existing.is_undefined() && !existing.is_null() {
            return Some(existing);
        }
    }
    let ctor = WebIdlStore::get_constructor(scope, InterfaceId::CssStyleSheet)?;
    let sheet = ctor.new_instance(scope, &[])?;
    if !css_text.is_empty() {
        if let Some(rs_fn) = get_prop(scope, sheet, "replaceSync")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            if let Some(cs) = v8_str(scope, css_text) {
                v8::tc_scope!(let tc, scope);
                let _ = rs_fn.call(tc, sheet.into(), &[cs.into()]);
            }
        }
    }
    set_private(scope, el, PRIV_EL_SHEET, sheet.into());
    Some(sheet.into())
}

fn link_get_sheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let is_active_sheet = with_dom(scope, |dom| {
        if !is_connected(dom, id) {
            return false;
        }
        get_attr(dom, id, "rel").is_some_and(|r| {
            r.split_ascii_whitespace()
                .any(|tok| tok.eq_ignore_ascii_case("stylesheet"))
        })
    })
    .unwrap_or(false);
    if !is_active_sheet {
        rv.set_null();
        return;
    }
    match get_or_create_css_sheet(scope, this, "") {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn style_get_sheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let css = with_dom(scope, |dom| {
        if !is_connected(dom, id) {
            return None;
        }
        Some(dom.text_content(NodeId::from_raw(id)))
    })
    .flatten();
    let Some(css_text) = css else {
        rv.set_null();
        return;
    };
    match get_or_create_css_sheet(scope, this, &css_text) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

// ---------------------------------------------------------------------------
// HTMLSlotElement
// ---------------------------------------------------------------------------

fn find_enclosing_shadow_host(dom: &Dom, id: u32) -> Option<u32> {
    let mut cur = Some(NodeId::from_raw(id));
    for _ in 0..10_000 {
        let nid = cur?;
        let node = dom.get(nid)?;
        if let NodeData::ShadowRoot { host, .. } = &node.data {
            return Some(host.to_raw());
        }
        cur = node.parent;
    }
    None
}

fn collect_assigned_nodes(
    scope: &mut v8::PinScope,
    slot_obj: v8::Local<v8::Object>,
    slot_id: u32,
    flatten: bool,
    elements_only: bool,
) -> Vec<u32> {
    // 1. Imperative manual slot assignment (`slot.assign(...)`) takes priority.
    if let Some(manual_val) = get_private(scope, slot_obj, PRIV_SLOT_MANUAL) {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(manual_val) {
            let mut out = Vec::new();
            for i in 0..arr.length() {
                if let Some(v) = arr.get_index(scope, i) {
                    if let Some(nid) = try_node_id(scope, v) {
                        if !elements_only
                            || with_dom(scope, |dom| {
                                dom.get(NodeId::from_raw(nid))
                                    .is_some_and(|n| n.as_element().is_some())
                            })
                            .unwrap_or(false)
                        {
                            out.push(nid);
                        }
                    }
                }
            }
            if !out.is_empty() || !flatten {
                return out;
            }
        }
    }

    // 2. Named/default slot matching across enclosing ShadowRoot's host children.
    with_dom(scope, |dom| {
        let slot_name = get_attr(dom, slot_id, "name").unwrap_or_default();
        let mut assigned = Vec::new();
        if let Some(host_id) = find_enclosing_shadow_host(dom, slot_id) {
            for cid in child_node_ids(dom, host_id) {
                let Some(node) = dom.get(NodeId::from_raw(cid)) else {
                    continue;
                };
                match &node.data {
                    NodeData::Element(_) => {
                        let target = get_attr(dom, cid, "slot").unwrap_or_default();
                        if target == slot_name {
                            assigned.push(cid);
                        }
                    }
                    NodeData::Text(_) if !elements_only && slot_name.is_empty() => {
                        assigned.push(cid);
                    }
                    _ => {}
                }
            }
        }
        if assigned.is_empty() && flatten {
            for cid in child_node_ids(dom, slot_id) {
                let Some(node) = dom.get(NodeId::from_raw(cid)) else {
                    continue;
                };
                if !elements_only || node.as_element().is_some() {
                    assigned.push(cid);
                }
            }
        }
        assigned
    })
    .unwrap_or_default()
}

fn parse_flatten_opt(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Result<bool, ()> {
    if args.length() < 1 || args.get(0).is_null_or_undefined() {
        return Ok(false);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "The provided value is not of type 'AssignedNodesOptions'.",
        );
        return Err(());
    };
    Ok(try_get_opt_bool(scope, obj, "flatten")?.unwrap_or(false))
}

fn slot_assigned_nodes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Ok(flatten) = parse_flatten_opt(scope, &args) else {
        return;
    };
    let ids = collect_assigned_nodes(scope, this, id, flatten, false);
    let arr = v8::Array::new(scope, ids.len() as i32);
    for (i, nid) in ids.into_iter().enumerate() {
        if let Some(obj) = wrap_node(scope, nid) {
            arr.set_index(scope, i as u32, obj.into());
        }
    }
    rv.set(arr.into());
}

fn slot_assigned_elements<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Ok(flatten) = parse_flatten_opt(scope, &args) else {
        return;
    };
    let ids = collect_assigned_nodes(scope, this, id, flatten, true);
    let arr = v8::Array::new(scope, ids.len() as i32);
    for (i, nid) in ids.into_iter().enumerate() {
        if let Some(obj) = wrap_node(scope, nid) {
            arr.set_index(scope, i as u32, obj.into());
        }
    }
    rv.set(arr.into());
}

fn slot_assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if try_node_id(scope, this.into()).is_none() {
        return;
    }
    let arr = v8::Array::new(scope, args.length());
    for i in 0..args.length() {
        let v = args.get(i);
        if try_node_id(scope, v).is_none() {
            throw_type_error(
                scope,
                "Failed to execute 'assign' on 'HTMLSlotElement': parameter is not of type '(Element or Text)'.",
            );
            return;
        }
        arr.set_index(scope, i as u32, v);
    }
    set_private(scope, this, PRIV_SLOT_MANUAL, arr.into());
}

// ---------------------------------------------------------------------------
// HTMLDialogElement
// ---------------------------------------------------------------------------

fn dialog_get_return_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let val = WebIdlStore::clone_module_rc(scope, DialogModuleState::default)
        .and_then(|rc| rc.borrow().return_values.get(&id).cloned())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn dialog_set_return_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, DialogModuleState::default) {
        rc.borrow_mut().return_values.insert(id, val);
    }
}

fn dialog_show<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let already_open = with_dom(scope, |dom| has_attr(dom, id, "open")).unwrap_or(false);
    if already_open {
        return;
    }
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, DialogModuleState::default) {
        rc.borrow_mut().modal_open.insert(id, false);
    }
    set_attribute_internal(scope, this, id, "open", String::new());
}

fn dialog_show_modal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let (already_open, connected) = with_dom(scope, |dom| {
        (has_attr(dom, id, "open"), is_connected(dom, id))
    })
    .unwrap_or((false, false));
    if already_open {
        throw_dom_exception(
            scope,
            "Failed to execute 'showModal' on 'HTMLDialogElement': The element already has an 'open' attribute, and therefore cannot be opened modally.",
            "InvalidStateError",
        );
        return;
    }
    if !connected {
        throw_dom_exception(
            scope,
            "Failed to execute 'showModal' on 'HTMLDialogElement': The element is not in a Document.",
            "InvalidStateError",
        );
        return;
    }
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, DialogModuleState::default) {
        rc.borrow_mut().modal_open.insert(id, true);
    }
    set_attribute_internal(scope, this, id, "open", String::new());
}

fn close_dialog_inner(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    id: u32,
    ret_val: Option<String>,
) {
    let is_open = with_dom(scope, |dom| has_attr(dom, id, "open")).unwrap_or(false);
    if !is_open {
        return;
    }
    if let Some(rv_str) = ret_val {
        if let Some(rc) = WebIdlStore::clone_module_rc(scope, DialogModuleState::default) {
            rc.borrow_mut().return_values.insert(id, rv_str);
        }
    }
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, DialogModuleState::default) {
        rc.borrow_mut().modal_open.remove(&id);
    }
    let _ = remove_attribute_internal(scope, this, id, "open");
    mark_layout_dirty(scope);
    if let Some(ev) = new_event(scope, "close", false, false) {
        let _ = dispatch_event_on(scope, this, ev);
    }
}

fn dialog_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let ret = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        Some(s)
    } else {
        None
    };
    close_dialog_inner(scope, this, id, ret);
}

fn dialog_request_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let is_open = with_dom(scope, |dom| has_attr(dom, id, "open")).unwrap_or(false);
    if !is_open {
        return;
    }
    let ret = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        Some(s)
    } else {
        None
    };
    if let Some(ev) = new_event(scope, "cancel", false, true) {
        if dispatch_event_on(scope, this, ev) == Some(false) {
            return;
        }
    }
    close_dialog_inner(scope, this, id, ret);
}

// ---------------------------------------------------------------------------
// HTMLObjectElement
// ---------------------------------------------------------------------------

fn obj_get_form<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
        for _ in 0..512 {
            let nid = cur?;
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
                if el.name.local.eq_ignore_ascii_case("form") {
                    return Some(nid.to_raw());
                }
            }
            cur = dom.get(nid).and_then(|n| n.parent);
        }
        None
    })
    .flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(f) => rv.set(f.into()),
        None => rv.set_null(),
    }
}

fn obj_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn obj_false<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn obj_true<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn obj_empty_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

fn obj_noop<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

/// Register native `HTMLScriptElement`, `HTMLLinkElement`, `HTMLStyleElement`,
/// `HTMLSlotElement`, `HTMLDialogElement`, and `HTMLObjectElement`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlScriptElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::url("src"),
            ReflectAttr::str("type"),
            ReflectAttr::bool_attr("noModule", "nomodule"),
            ReflectAttr::bool("defer"),
            ReflectAttr::nullable_str("crossOrigin", "crossorigin"),
            ReflectAttr::str("integrity"),
            ReflectAttr::str_attr("referrerPolicy", "referrerpolicy"),
            ReflectAttr::token_list("blocking", "blocking"),
            ReflectAttr::str_attr("fetchPriority", "fetchpriority"),
            ReflectAttr::str("charset"),
            ReflectAttr::str("event"),
            ReflectAttr::str_attr("htmlFor", "for"),
        ])
        .getter_setter("async", script_get_async, script_set_async)
        .getter_setter("text", script_get_text, script_set_text)
        .static_method("supports", script_supports, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlLinkElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::url("href"),
            ReflectAttr::nullable_str("crossOrigin", "crossorigin"),
            ReflectAttr::str("rel"),
            ReflectAttr::token_list("relList", "rel"),
            ReflectAttr::str("as"),
            ReflectAttr::str("media"),
            ReflectAttr::str("integrity"),
            ReflectAttr::str("hreflang"),
            ReflectAttr::str("type"),
            ReflectAttr::token_list("sizes", "sizes"),
            ReflectAttr::str_attr("imageSrcset", "imagesrcset"),
            ReflectAttr::str_attr("imageSizes", "imagesizes"),
            ReflectAttr::str_attr("referrerPolicy", "referrerpolicy"),
            ReflectAttr::token_list("blocking", "blocking"),
            ReflectAttr::bool("disabled"),
            ReflectAttr::str_attr("fetchPriority", "fetchpriority"),
            ReflectAttr::str("charset"),
            ReflectAttr::str("rev"),
            ReflectAttr::str("target"),
        ])
        .getter("sheet", link_get_sheet)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlStyleElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::bool("disabled"),
            ReflectAttr::str("media"),
            ReflectAttr::str("type"),
            ReflectAttr::token_list("blocking", "blocking"),
        ])
        .getter("sheet", style_get_sheet)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlSlotElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::str("name")])
        .method("assignedNodes", slot_assigned_nodes, 0)
        .method("assignedElements", slot_assigned_elements, 0)
        .method("assign", slot_assign, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlDialogElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::bool("open"),
            ReflectAttr::str_attr("closedBy", "closedby"),
        ])
        .getter_setter(
            "returnValue",
            dialog_get_return_value,
            dialog_set_return_value,
        )
        .method("show", dialog_show, 0)
        .method("showModal", dialog_show_modal, 0)
        .method("close", dialog_close, 0)
        .method("requestClose", dialog_request_close, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlObjectElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::url("data"),
            ReflectAttr::str("type"),
            ReflectAttr::str("name"),
            ReflectAttr::str_attr("useMap", "usemap"),
            ReflectAttr::str("width"),
            ReflectAttr::str("height"),
            ReflectAttr::str("align"),
            ReflectAttr::str("archive"),
            ReflectAttr::str("code"),
            ReflectAttr::bool("declare"),
            ReflectAttr::ulong("hspace", "hspace", 0),
            ReflectAttr::str("standby"),
            ReflectAttr::ulong("vspace", "vspace", 0),
            ReflectAttr::url_attr("codeBase", "codebase"),
            ReflectAttr::str_attr("codeType", "codetype"),
            ReflectAttr::str("border"),
        ])
        .getter("form", obj_get_form)
        .getter("contentDocument", obj_null)
        .getter("contentWindow", obj_null)
        .method("getSVGDocument", obj_null, 0)
        .getter("willValidate", obj_false)
        .getter("validity", ctrl_get_validity)
        .getter("validationMessage", obj_empty_str)
        .method("checkValidity", obj_true, 0)
        .method("reportValidity", obj_true, 0)
        .method("setCustomValidity", obj_noop, 1)
        .finish();
}
