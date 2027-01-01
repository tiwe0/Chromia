//! Native V8 implementations of WHATWG DOM `DocumentType`, `DocumentFragment`,
//! and `ShadowRoot` (`[Exposed=Window]`).

use super::arena_ops::{
    child_element_ids, find_element_by_id_in_root, query_selector_in_root, with_dom, with_dom_mut,
};
use super::wrapper::{
    DomNodeState, DomWrapperCache, PRIV_SHADOW_HOST, cache_wrapper, try_node_id, wrap_node,
};
use super::{markup, parent_child};
use crate::dom::NodeId;
use crate::dom::node::{NodeData, ShadowOptions};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, require_construct_call, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::collections::{new_html_collection, new_node_list};
use crate::js_runtime::webidl::range::get_window_selection;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_SR_ONSLOTCHANGE: &str = "__bo_sr_onslotchange__";
const PRIV_SR_ADOPTED_SHEETS: &str = "__bo_sr_adopted_sheets__";
const PRIV_SR_STYLESHEETS: &str = "__bo_sr_stylesheets__";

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
                NodeData::ShadowRoot { mode, .. } => Some(mode.as_str()),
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
    if let Some(cached) = get_private(scope, this, PRIV_SHADOW_HOST)
        && cached.is_object()
    {
        rv.set(cached);
        return;
    }
    let host_id = try_node_id(scope, this.into())
        .and_then(|id| {
            with_dom(scope, |dom| match dom.get(NodeId::from_raw(id))?.data {
                NodeData::ShadowRoot { host, .. } => Some(host.to_raw()),
                _ => None,
            })
        })
        .flatten();
    if let Some(hid) = host_id
        && let Some(host_obj) = wrap_node(scope, hid)
    {
        set_private(scope, this, PRIV_SHADOW_HOST, host_obj.into());
        rv.set(host_obj.into());
        return;
    }
    rv.set_null();
}

/// What the shadow root `this` was made with.
fn shadow_options(scope: &v8::PinScope, this: v8::Local<v8::Object>) -> ShadowOptions {
    let options = try_node_id(scope, this.into()).and_then(|id| {
        with_dom(scope, |dom| match dom.get(NodeId::from_raw(id))?.data {
            NodeData::ShadowRoot { options, .. } => Some(options),
            _ => None,
        })?
    });
    options.unwrap_or_default()
}

fn sr_get_delegates_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(shadow_options(scope, args.this()).delegates_focus);
}

fn sr_get_slot_assignment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mode = match shadow_options(scope, args.this()).manual_slots {
        true => "manual",
        false => "named",
    };
    if let Some(mode) = v8_str(scope, mode) {
        rv.set(mode.into());
    }
}

fn sr_get_serializable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(shadow_options(scope, args.this()).serializable);
}

fn sr_get_clonable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(shadow_options(scope, args.this()).clonable);
}

fn sr_get_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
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
    if inside && let Some(el) = wrap_node(scope, act_id) {
        rv.set(el.into());
        return;
    }
    rv.set_null();
}

fn sr_get_stylesheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_SR_STYLESHEETS)
        && existing.is_object()
    {
        rv.set(existing);
        return;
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
    if let Some(v) = get_private(scope, args.this(), PRIV_SR_ONSLOTCHANGE)
        && v.is_function()
    {
        rv.set(v);
        return;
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
    if let Some(existing) = get_private(scope, this, PRIV_SR_ADOPTED_SHEETS)
        && existing.is_object()
    {
        rv.set(existing);
        return;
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
        .method("before", parent_child::before, 0)
        .method("after", parent_child::after, 0)
        .method("replaceWith", parent_child::replace_with, 0)
        .method("remove", parent_child::remove, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DocumentFragment, df_ctor, 0)
        .inherit(InterfaceId::Node)
        .getter("children", df_get_children)
        .getter("firstElementChild", df_get_first_element_child)
        .getter("lastElementChild", df_get_last_element_child)
        .getter("childElementCount", df_get_child_element_count)
        .method("prepend", parent_child::prepend, 0)
        .method("append", parent_child::append, 0)
        .method("replaceChildren", parent_child::replace_children, 0)
        .method("querySelector", df_query_selector, 1)
        .method("querySelectorAll", df_query_selector_all, 1)
        .method("getElementById", df_get_element_by_id, 1)
        .method("moveBefore", parent_child::move_before, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ShadowRoot)
        .inherit(InterfaceId::DocumentFragment)
        .getter("mode", sr_get_mode)
        .getter("host", sr_get_host)
        .getter("delegatesFocus", sr_get_delegates_focus)
        .getter("slotAssignment", sr_get_slot_assignment)
        .getter("serializable", sr_get_serializable)
        .getter("clonable", sr_get_clonable)
        .getter_setter("innerHTML", markup::get_inner_html, markup::set_inner_html)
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
        .method("getHTML", markup::get_html, 0)
        .method("setHTMLUnsafe", markup::set_html_unsafe, 1)
        .method("setHTML", markup::set_inner_html, 1)
        .finish();
}
