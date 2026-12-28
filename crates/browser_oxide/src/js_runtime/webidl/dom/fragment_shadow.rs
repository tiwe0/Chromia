//! Native V8 implementations of WHATWG DOM `DocumentType`, `DocumentFragment`,
//! and `ShadowRoot` (`[Exposed=Window]`).

use super::arena_ops::{
    child_element_ids, find_element_by_id_in_root, is_in_active_document, mark_layout_dirty,
    query_selector_in_root, replace_children_with_html, with_dom, with_dom_mut,
};
use super::node_mutations::{
    child_node_after, child_node_before, child_node_remove, child_node_replace_with,
    insert_node_before, notify_subtree_disconnected, notify_subtree_inserted, parent_node_append,
    parent_node_prepend, parent_node_replace_children,
};
use super::wrapper::{
    cache_wrapper, try_node_id, wrap_node, DomNodeState, DomWrapperCache, PRIV_SHADOW_HOST,
};
use crate::dom::node::{NodeData, ShadowRootMode};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::collections::{new_html_collection, new_node_list};
use crate::js_runtime::webidl::observers::{
    has_active_mutation_observers, notify_mutation_direct, DirectMutation,
};
use crate::js_runtime::webidl::range::get_window_selection;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_SR_ONSLOTCHANGE: &str = "__bo_sr_onslotchange__";
const PRIV_SR_ADOPTED_SHEETS: &str = "__bo_sr_adopted_sheets__";
const PRIV_SR_STYLESHEETS: &str = "__bo_sr_stylesheets__";
/// `v8::Private` boolean storing `delegatesFocus` set by `Element.attachShadow`.
pub(crate) const PRIV_SR_DELEGATES_FOCUS: &str = "__bo_sr_delegates_focus__";
/// `v8::Private` string storing `slotAssignment` (`"named"` / `"manual"`).
pub(crate) const PRIV_SR_SLOT_ASSIGNMENT: &str = "__bo_sr_slot_assignment__";

// ---------------------------------------------------------------------------
// DocumentType
// ---------------------------------------------------------------------------

fn dt_get_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    mut rv: v8::ReturnValue,
    pick: impl FnOnce(&str, &str, &str) -> String,
) {
    let val = try_node_id(scope, this.into())
        .and_then(|id| {
            with_dom(scope, |dom| {
                if let NodeData::DocumentType {
                    name,
                    public_id,
                    system_id,
                } = &dom.get(NodeId::from_raw(id))?.data
                {
                    Some(pick(name, public_id, system_id))
                } else {
                    None
                }
            })
        })
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn dt_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dt_get_field(scope, args.this(), rv, |n, _, _| n.to_string());
}

fn dt_get_public_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dt_get_field(scope, args.this(), rv, |_, p, _| p.to_string());
}

fn dt_get_system_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dt_get_field(scope, args.this(), rv, |_, _, s| s.to_string());
}

fn dt_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(id) = try_node_id(scope, this.into()) {
        child_node_before(scope, this, id, &args);
    }
}

fn dt_after<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(scope, args.this().into()) {
        child_node_after(scope, id, &args);
    }
}

fn dt_replace_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(id) = try_node_id(scope, this.into()) {
        child_node_replace_with(scope, this, id, &args);
    }
}

fn dt_remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(id) = try_node_id(scope, this.into()) {
        child_node_remove(scope, this, id);
    }
}

// ---------------------------------------------------------------------------
// DocumentFragment (`new DocumentFragment()` + ParentNode mixin)
// ---------------------------------------------------------------------------

fn df_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "DocumentFragment") {
        return;
    }
    let Some(node_id) = with_dom_mut(scope, |dom| dom.create_document_fragment().to_raw()) else {
        return;
    };
    let this = args.this();
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::DocumentFragment,
        DomNodeState { node_id },
    );
    cache_wrapper(scope, node_id, this);
}

fn df_get_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ids = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| child_element_ids(dom, id)))
        .unwrap_or_default();
    let items: Vec<v8::Local<v8::Value>> = ids
        .into_iter()
        .filter_map(|eid| wrap_node(scope, eid).map(Into::into))
        .collect();
    if let Some(hc) = new_html_collection(scope, &items) {
        rv.set(hc.into());
    }
}

fn df_get_first_element_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let first = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| child_element_ids(dom, id).into_iter().next()))
        .flatten();
    match first.and_then(|eid| wrap_node(scope, eid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn df_get_last_element_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let last = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| child_element_ids(dom, id).into_iter().last()))
        .flatten();
    match last.and_then(|eid| wrap_node(scope, eid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn df_get_child_element_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let count = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| child_element_ids(dom, id).len() as u32))
        .unwrap_or(0);
    rv.set_uint32(count);
}

fn df_prepend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(scope, args.this().into()) {
        parent_node_prepend(scope, id, &args);
    }
}

fn df_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(scope, args.this().into()) {
        parent_node_append(scope, id, &args);
    }
}

fn df_replace_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(scope, args.this().into()) {
        parent_node_replace_children(scope, id, &args);
    }
}

fn df_query_selector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'querySelector' on 'DocumentFragment': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let Some(sel) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let res = with_dom(scope, |dom| query_selector_in_root(dom, id, &sel, true));
    match res {
        Some(Ok(hits)) => match hits.first().and_then(|&hid| wrap_node(scope, hid)) {
            Some(obj) => rv.set(obj.into()),
            None => rv.set_null(),
        },
        Some(Err(_)) => {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute 'querySelector' on 'DocumentFragment': \
                     '{sel}' is not a valid selector."
                ),
                "SyntaxError",
            );
        }
        None => rv.set_null(),
    }
}

fn df_query_selector_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'querySelectorAll' on 'DocumentFragment': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        if let Some(nl) = new_node_list(scope, &[]) {
            rv.set(nl.into());
        }
        return;
    };
    let Some(sel) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let res = with_dom(scope, |dom| query_selector_in_root(dom, id, &sel, false));
    match res {
        Some(Ok(hits)) => {
            let items: Vec<v8::Local<v8::Value>> = hits
                .into_iter()
                .filter_map(|hid| wrap_node(scope, hid).map(Into::into))
                .collect();
            if let Some(nl) = new_node_list(scope, &items) {
                rv.set(nl.into());
            }
        }
        Some(Err(_)) => {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute 'querySelectorAll' on 'DocumentFragment': \
                     '{sel}' is not a valid selector."
                ),
                "SyntaxError",
            );
        }
        None => {
            if let Some(nl) = new_node_list(scope, &[]) {
                rv.set(nl.into());
            }
        }
    }
}

fn df_get_element_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getElementById' on 'DocumentFragment': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let Some(target) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let hit = with_dom(scope, |dom| find_element_by_id_in_root(dom, id, &target)).flatten();
    match hit.and_then(|eid| wrap_node(scope, eid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn df_move_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'moveBefore' on 'DocumentFragment': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(pid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let _ = insert_node_before(scope, pid, args.get(0), Some(args.get(1)), "moveBefore");
}

// ---------------------------------------------------------------------------
// ShadowRoot (inherits DocumentFragment)
// ---------------------------------------------------------------------------

fn sr_get_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mode_str = try_node_id(scope, args.this().into())
        .and_then(|id| {
            with_dom(scope, |dom| match dom.get(NodeId::from_raw(id))?.data {
                NodeData::ShadowRoot {
                    mode: ShadowRootMode::Closed,
                    ..
                } => Some("closed"),
                NodeData::ShadowRoot {
                    mode: ShadowRootMode::Open,
                    ..
                } => Some("open"),
                _ => None,
            })
        })
        .flatten()
        .unwrap_or("open");
    if let Some(s) = v8_str(scope, mode_str) {
        rv.set(s.into());
    }
}

fn sr_get_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(cached) = get_private(scope, this, PRIV_SHADOW_HOST) {
        if cached.is_object() {
            rv.set(cached);
            return;
        }
    }
    let host_id = try_node_id(scope, this.into())
        .and_then(|id| {
            with_dom(scope, |dom| match dom.get(NodeId::from_raw(id))?.data {
                NodeData::ShadowRoot { host, .. } => Some(host.to_raw()),
                _ => None,
            })
        })
        .flatten();
    if let Some(hid) = host_id {
        if let Some(host_obj) = wrap_node(scope, hid) {
            set_private(scope, this, PRIV_SHADOW_HOST, host_obj.into());
            rv.set(host_obj.into());
            return;
        }
    }
    rv.set_null();
}

fn sr_get_delegates_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_SR_DELEGATES_FOCUS)
        .is_some_and(|v| v.boolean_value(scope));
    rv.set_bool(val);
}

fn sr_get_slot_assignment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_SR_SLOT_ASSIGNMENT) {
        if v.is_string() {
            rv.set(v);
            return;
        }
    }
    if let Some(s) = v8_str(scope, "named") {
        rv.set(s.into());
    }
}

fn sr_get_false<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn sr_get_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn sr_get_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let html = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| dom.serialize_inner_html(NodeId::from_raw(id))))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &html) {
        rv.set(s.into());
    }
}

fn sr_set_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(html) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let was_conn = with_dom(scope, |dom| is_in_active_document(dom, id)).unwrap_or(false);
    let (old_kids, new_kids) =
        with_dom_mut(scope, |dom| replace_children_with_html(dom, id, &html)).unwrap_or_default();
    mark_layout_dirty(scope);
    for &cid in &old_kids {
        notify_subtree_disconnected(scope, cid, was_conn);
    }
    if has_active_mutation_observers(scope) && (!old_kids.is_empty() || !new_kids.is_empty()) {
        let removed_nodes: Vec<v8::Local<v8::Value>> = old_kids
            .iter()
            .filter_map(|&cid| wrap_node(scope, cid).map(Into::into))
            .collect();
        let added_nodes: Vec<v8::Local<v8::Value>> = new_kids
            .iter()
            .filter_map(|&cid| wrap_node(scope, cid).map(Into::into))
            .collect();
        notify_mutation_direct(
            scope,
            DirectMutation {
                record_type: "childList",
                target_node_id: id as i32,
                target: this.into(),
                added_nodes,
                removed_nodes,
                previous_sibling: None,
                next_sibling: None,
                attribute_name: None,
                attribute_namespace: None,
                old_value: None,
            },
        );
    }
    notify_subtree_inserted(scope, &new_kids, false);
}

fn sr_get_active_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sr_id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let active = scope
        .get_slot::<DomWrapperCache>()
        .and_then(|c| c.active_element);
    let Some(act_id) = active else {
        rv.set_null();
        return;
    };
    let inside = with_dom(scope, |dom| {
        super::arena_ops::is_ancestor_or_self(dom, sr_id, act_id)
    })
    .unwrap_or(false);
    if inside {
        if let Some(el) = wrap_node(scope, act_id) {
            rv.set(el.into());
            return;
        }
    }
    rv.set_null();
}

fn sr_get_stylesheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_SR_STYLESHEETS) {
        if existing.is_object() {
            rv.set(existing);
            return;
        }
    }
    if let Some(list) = WebIdlStore::new_instance(scope, InterfaceId::StyleSheetList, ()) {
        set_private(scope, this, PRIV_SR_STYLESHEETS, list.into());
        rv.set(list.into());
    }
}

fn sr_get_onslotchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_SR_ONSLOTCHANGE) {
        if v.is_function() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

fn sr_set_onslotchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    let stored: v8::Local<v8::Value> = if val.is_function() {
        val
    } else {
        v8::null(scope).into()
    };
    set_private(scope, args.this(), PRIV_SR_ONSLOTCHANGE, stored);
}

fn sr_get_adopted_sheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_SR_ADOPTED_SHEETS) {
        if existing.is_object() {
            rv.set(existing);
            return;
        }
    }
    let arr = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_SR_ADOPTED_SHEETS, arr.into());
    rv.set(arr.into());
}

fn sr_set_adopted_sheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_array() {
        set_private(scope, args.this(), PRIV_SR_ADOPTED_SHEETS, val);
    }
}

fn sr_noop_setter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn sr_get_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_window_selection(scope) {
        Some(sel) => rv.set(sel.into()),
        None => rv.set_null(),
    }
}

fn sr_empty_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = v8::Array::new(scope, 0);
    rv.set(arr.into());
}

/// Install native `DocumentType`, `DocumentFragment`, and `ShadowRoot` into
/// the current Window context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::DocumentType)
        .inherit(InterfaceId::Node)
        .getter("name", dt_get_name)
        .getter("publicId", dt_get_public_id)
        .getter("systemId", dt_get_system_id)
        .method("before", dt_before, 0)
        .method("after", dt_after, 0)
        .method("replaceWith", dt_replace_with, 0)
        .method("remove", dt_remove, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DocumentFragment, df_ctor, 0)
        .inherit(InterfaceId::Node)
        .getter("children", df_get_children)
        .getter("firstElementChild", df_get_first_element_child)
        .getter("lastElementChild", df_get_last_element_child)
        .getter("childElementCount", df_get_child_element_count)
        .method("prepend", df_prepend, 0)
        .method("append", df_append, 0)
        .method("replaceChildren", df_replace_children, 0)
        .method("querySelector", df_query_selector, 1)
        .method("querySelectorAll", df_query_selector_all, 1)
        .method("getElementById", df_get_element_by_id, 1)
        .method("moveBefore", df_move_before, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ShadowRoot)
        .inherit(InterfaceId::DocumentFragment)
        .getter("mode", sr_get_mode)
        .getter("host", sr_get_host)
        .getter("delegatesFocus", sr_get_delegates_focus)
        .getter("slotAssignment", sr_get_slot_assignment)
        .getter("serializable", sr_get_false)
        .getter("clonable", sr_get_false)
        .getter_setter("innerHTML", sr_get_inner_html, sr_set_inner_html)
        .getter("activeElement", sr_get_active_element)
        .getter("styleSheets", sr_get_stylesheets)
        .getter_setter("onslotchange", sr_get_onslotchange, sr_set_onslotchange)
        .getter_setter(
            "adoptedStyleSheets",
            sr_get_adopted_sheets,
            sr_set_adopted_sheets,
        )
        .getter_setter("fullscreenElement", sr_get_null, sr_noop_setter)
        .getter("pointerLockElement", sr_get_null)
        .getter("pictureInPictureElement", sr_get_null)
        .method("getSelection", sr_get_selection, 0)
        .method("elementFromPoint", sr_get_null, 2)
        .method("elementsFromPoint", sr_empty_array, 2)
        .method("getAnimations", sr_empty_array, 0)
        .method("getHTML", sr_get_inner_html, 0)
        .method("setHTMLUnsafe", sr_set_inner_html, 1)
        .method("setHTML", sr_set_inner_html, 1)
        .finish();
}
