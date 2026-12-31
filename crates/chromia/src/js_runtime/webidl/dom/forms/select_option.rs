//! Native V8 `HTMLSelectElement` (`326`, inherits `HTMLElement`) plus shared
//! `<select>` mutation operations reused by `HTMLOptionsCollection`.

use super::state::{
    FormControlStore, collect_select_option_ids, is_option_selected, option_value_in_dom,
    select_selected_index, tag_lower_of,
};
use super::validity::{
    ctrl_check_validity, ctrl_get_form, ctrl_get_labels, ctrl_get_validation_message,
    ctrl_get_validity, ctrl_get_will_validate, ctrl_set_custom_validity,
};
use crate::dom::NodeId;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, get_private, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::collections::{new_html_collection, new_options_collection};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, get_attr, has_attr, mark_children_and_maybe_style_dirty, mark_move_children_dirty,
    with_dom, with_dom_mut,
};
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

const PRIV_SELECT_OPTIONS: &str = "__bo_select_options__";

pub(crate) fn select_set_selected_index(scope: &mut v8::PinScope, select_id: u32, idx: i32) {
    let opts = collect_select_option_ids(scope, select_id);
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        for (i, &oid) in opts.iter().enumerate() {
            st.option_selected
                .insert(oid, idx >= 0 && i == idx as usize);
        }
    }
}

pub(crate) fn select_set_length(scope: &mut v8::PinScope, select_id: u32, new_len: u32) {
    let capped = new_len.min(10_000) as usize;
    let opts = collect_select_option_ids(scope, select_id);
    if capped < opts.len() {
        let removed = &opts[capped..];
        let dirty_parents = with_dom_mut(scope, |dom| {
            let mut parents = Vec::new();
            for &oid in removed {
                let nid = NodeId::from_raw(oid);
                if let Some(pid) = dom.get(nid).and_then(|n| n.parent).map(NodeId::to_raw)
                    && !parents.contains(&pid)
                {
                    parents.push(pid);
                }
                dom.detach(nid);
            }
            parents
        })
        .unwrap_or_default();
        mark_children_and_maybe_style_dirty(scope, &dirty_parents, removed, &[]);
    } else if capped > opts.len() {
        let add_count = capped - opts.len();
        let _ = with_dom_mut(scope, |dom| {
            let sel = NodeId::from_raw(select_id);
            for _ in 0..add_count {
                let opt = dom.create_element(QualName::with_ns(HTML_NS, "option"), Vec::new());
                dom.append_child(sel, opt);
            }
        });
        mark_children_and_maybe_style_dirty(scope, &[select_id], &[], &[]);
    }
}

pub(crate) fn select_add_option(
    scope: &mut v8::PinScope,
    select_id: u32,
    el_val: v8::Local<v8::Value>,
    before_val: Option<v8::Local<v8::Value>>,
) {
    let Some(el_id) = try_node_id(scope, el_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'add': parameter 1 is not an HTMLElement.",
        );
        return;
    };
    let valid_child = with_dom(scope, |dom| {
        matches!(
            tag_lower_of(dom, el_id).as_deref(),
            Some("option" | "optgroup")
        )
    })
    .unwrap_or(false);
    if !valid_child {
        throw_type_error(
            scope,
            "Failed to execute 'add': parameter 1 is not an HTMLOptionElement or HTMLOptGroupElement.",
        );
        return;
    }

    let ref_node: Option<u32> = match before_val {
        None => None,
        Some(v) if v.is_null_or_undefined() => None,
        Some(v) => {
            if let Some(bid) = try_node_id(scope, v) {
                let is_child = with_dom(scope, |dom| {
                    dom.get(NodeId::from_raw(bid))
                        .and_then(|n| n.parent)
                        .map(NodeId::to_raw)
                        == Some(select_id)
                })
                .unwrap_or(false);
                if !is_child {
                    throw_dom_exception(
                        scope,
                        "Failed to execute 'add': reference node is not a child of this node.",
                        "NotFoundError",
                    );
                    return;
                }
                Some(bid)
            } else {
                let Some(idx) = v.int32_value(scope) else {
                    return;
                };
                if idx >= 0 {
                    collect_select_option_ids(scope, select_id)
                        .get(idx as usize)
                        .copied()
                } else {
                    None
                }
            }
        }
    };

    let moved = with_dom_mut(scope, |dom| {
        let sel = NodeId::from_raw(select_id);
        let child = NodeId::from_raw(el_id);
        let old_parent = dom.get(child).and_then(|n| n.parent).map(NodeId::to_raw);
        let target_parent = match ref_node {
            Some(rid) => {
                let parent = dom
                    .get(NodeId::from_raw(rid))
                    .and_then(|n| n.parent)
                    .unwrap_or(sel);
                dom.insert_before(parent, child, NodeId::from_raw(rid));
                parent.to_raw()
            }
            None => {
                dom.append_child(sel, child);
                select_id
            }
        };
        (old_parent, target_parent)
    });
    if let Some((old_parent, target_parent)) = moved {
        mark_move_children_dirty(scope, old_parent, target_parent, &[], &[el_id]);
    }
    if is_option_selected(scope, el_id) {
        super::state::set_option_selected(scope, el_id, true);
    }
}

pub(crate) fn select_remove_option(scope: &mut v8::PinScope, select_id: u32, index: i32) {
    if index < 0 {
        return;
    }
    if let Some(&oid) = collect_select_option_ids(scope, select_id).get(index as usize) {
        let old_parent = with_dom_mut(scope, |dom| {
            let nid = NodeId::from_raw(oid);
            let p = dom.get(nid).and_then(|n| n.parent).map(NodeId::to_raw);
            dom.detach(nid);
            p
        })
        .flatten();
        if let Some(pid) = old_parent {
            mark_children_and_maybe_style_dirty(scope, &[pid], &[oid], &[]);
        }
    }
}

pub(crate) fn select_set_index_item(
    scope: &mut v8::PinScope,
    select_id: u32,
    index: u32,
    val: v8::Local<v8::Value>,
) {
    if val.is_null_or_undefined() {
        select_remove_option(scope, select_id, index as i32);
        return;
    }
    let Some(opt_id) = try_node_id(scope, val) else {
        return;
    };
    let is_opt = with_dom(scope, |dom| {
        tag_lower_of(dom, opt_id).as_deref() == Some("option")
    })
    .unwrap_or(false);
    if !is_opt {
        return;
    }
    let opts = collect_select_option_ids(scope, select_id);
    let idx = index as usize;
    let replaced = with_dom_mut(scope, |dom| {
        let sel = NodeId::from_raw(select_id);
        let opt_old_parent = dom
            .get(NodeId::from_raw(opt_id))
            .and_then(|n| n.parent)
            .map(NodeId::to_raw);
        if idx < opts.len() {
            let old = NodeId::from_raw(opts[idx]);
            if old.to_raw() == opt_id {
                return None;
            }
            let parent = dom.get(old).and_then(|n| n.parent).unwrap_or(sel);
            dom.insert_before(parent, NodeId::from_raw(opt_id), old);
            dom.detach(old);
            Some((opt_old_parent, parent.to_raw(), Some(old.to_raw())))
        } else {
            let pad = (idx - opts.len()).min(10_000);
            for _ in 0..pad {
                let blank = dom.create_element(QualName::with_ns(HTML_NS, "option"), Vec::new());
                dom.append_child(sel, blank);
            }
            dom.append_child(sel, NodeId::from_raw(opt_id));
            Some((opt_old_parent, select_id, None))
        }
    })
    .flatten();
    if let Some((opt_old_parent, target_parent, old_opt)) = replaced {
        match old_opt {
            Some(old_id) => {
                mark_move_children_dirty(
                    scope,
                    opt_old_parent,
                    target_parent,
                    &[old_id],
                    &[opt_id],
                );
            }
            None => {
                mark_move_children_dirty(scope, opt_old_parent, target_parent, &[], &[opt_id]);
            }
        }
    }
}

fn sel_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ty = if with_dom(scope, |dom| has_attr(dom, id, "multiple")).unwrap_or(false) {
        "select-multiple"
    } else {
        "select-one"
    };
    if let Some(s) = v8_str(scope, ty) {
        rv.set(s.into());
    }
}

fn sel_get_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(existing) = get_private(scope, this, PRIV_SELECT_OPTIONS)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    if let Some(col) = new_options_collection(scope, id) {
        set_private(scope, this, PRIV_SELECT_OPTIONS, col.into());
        rv.set(col.into());
    }
}

fn sel_get_length<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        rv.set_uint32(collect_select_option_ids(s, id).len() as u32);
    }
}

fn sel_set_length<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if let (Some(id), Some(n)) = (try_node_id(s, a.this().into()), a.get(0).uint32_value(s)) {
        select_set_length(s, id, n);
    }
}

fn sel_get_selected_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let opts = collect_select_option_ids(scope, id);
    let is_mult = with_dom(scope, |dom| has_attr(dom, id, "multiple")).unwrap_or(false);
    let selected_ids: Vec<u32> = if is_mult {
        opts.into_iter()
            .filter(|&oid| is_option_selected(scope, oid))
            .collect()
    } else {
        let idx = select_selected_index(scope, id);
        if idx >= 0 {
            opts.get(idx as usize).copied().into_iter().collect()
        } else {
            Vec::new()
        }
    };
    let items: Vec<v8::Local<v8::Value>> = selected_ids
        .into_iter()
        .filter_map(|oid| wrap_node(scope, oid).map(Into::into))
        .collect();
    if let Some(hc) = new_html_collection(scope, &items) {
        rv.set(hc.into());
    }
}

fn sel_get_selected_index<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        rv.set_int32(select_selected_index(s, id));
    }
}

fn sel_set_selected_index<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if let (Some(id), Some(idx)) = (try_node_id(s, a.this().into()), a.get(0).int32_value(s)) {
        select_set_selected_index(s, id, idx);
    }
}

fn sel_get_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let idx = select_selected_index(scope, id);
    let val = if idx >= 0 {
        collect_select_option_ids(scope, id)
            .get(idx as usize)
            .and_then(|&oid| with_dom(scope, |dom| option_value_in_dom(dom, oid)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn sel_set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(target) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let opts = collect_select_option_ids(scope, id);
    let match_idx = with_dom(scope, |dom| {
        opts.iter()
            .position(|&oid| option_value_in_dom(dom, oid) == target)
    })
    .flatten();
    select_set_selected_index(scope, id, match_idx.map(|i| i as i32).unwrap_or(-1));
}

fn sel_add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'add' on 'HTMLSelectElement': 1 argument required.",
        );
        return;
    }
    if let Some(id) = try_node_id(scope, args.this().into()) {
        let before = (args.length() >= 2).then(|| args.get(1));
        select_add_option(scope, id, args.get(0), before);
    }
}

fn sel_remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if args.length() == 0 {
        let old_parent = with_dom_mut(scope, |dom| {
            let nid = NodeId::from_raw(id);
            let p = dom.get(nid).and_then(|n| n.parent).map(NodeId::to_raw);
            dom.detach(nid);
            p
        })
        .flatten();
        if let Some(pid) = old_parent {
            mark_children_and_maybe_style_dirty(scope, &[pid], &[id], &[]);
        }
    } else if let Some(idx) = args.get(0).int32_value(scope) {
        select_remove_option(scope, id, idx);
    }
}

fn sel_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'HTMLSelectElement': 1 argument required.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    match collect_select_option_ids(scope, id)
        .get(idx as usize)
        .and_then(|&oid| wrap_node(scope, oid))
    {
        Some(o) => rv.set(o.into()),
        None => rv.set_null(),
    }
}

fn sel_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'namedItem' on 'HTMLSelectElement': 1 argument required.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if name.is_empty() {
        rv.set_null();
        return;
    }
    let opts = collect_select_option_ids(scope, id);
    let found = with_dom(scope, |dom| {
        opts.into_iter().find(|&oid| {
            get_attr(dom, oid, "id").as_deref() == Some(name.as_str())
                || get_attr(dom, oid, "name").as_deref() == Some(name.as_str())
        })
    })
    .flatten();
    match found.and_then(|oid| wrap_node(scope, oid)) {
        Some(o) => rv.set(o.into()),
        None => rv.set_null(),
    }
}

fn sel_idx_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Some(id) = try_node_id(scope, args.holder().into()) else {
        return v8::Intercepted::kNo;
    };
    if let Some(&oid) = collect_select_option_ids(scope, id).get(index as usize) {
        if let Some(o) = wrap_node(scope, oid) {
            rv.set(o.into());
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn sel_idx_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
    args: v8::PropertyCallbackArguments<'s>,
    _rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Some(id) = try_node_id(scope, args.holder().into()) else {
        return v8::Intercepted::kNo;
    };
    select_set_index_item(scope, id, index, value);
    v8::Intercepted::kYes
}

fn sel_idx_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(id) = try_node_id(scope, args.holder().into()) else {
        return v8::Intercepted::kNo;
    };
    if (index as usize) < collect_select_option_ids(scope, id).len() {
        rv.set_int32(v8::PropertyAttribute::NONE.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn sel_idx_enum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(id) = try_node_id(scope, args.holder().into()) else {
        return;
    };
    let len = collect_select_option_ids(scope, id).len();
    let arr = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let idx = v8::Integer::new_from_unsigned(scope, i as u32);
        arr.set_index(scope, i as u32, idx.into());
    }
    rv.set(arr);
}

fn noop_show_picker<'s>(
    _: &mut v8::PinScope<'s, '_>,
    _: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
}

pub(super) fn install_select(scope: &mut v8::PinScope) {
    let sel_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(sel_idx_get)
        .setter(sel_idx_set)
        .query(sel_idx_query)
        .enumerator(sel_idx_enum);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlSelectElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::str("autocomplete"),
            ReflectAttr::bool("disabled"),
            ReflectAttr::bool("multiple"),
            ReflectAttr::str("name"),
            ReflectAttr::bool("required"),
            ReflectAttr::ulong("size", "size", 0),
        ])
        .getter("form", ctrl_get_form)
        .getter("type", sel_get_type)
        .getter("options", sel_get_options)
        .getter_setter("length", sel_get_length, sel_set_length)
        .getter("selectedOptions", sel_get_selected_options)
        .getter_setter(
            "selectedIndex",
            sel_get_selected_index,
            sel_set_selected_index,
        )
        .getter_setter("value", sel_get_value, sel_set_value)
        .getter("willValidate", ctrl_get_will_validate)
        .getter("validity", ctrl_get_validity)
        .getter("validationMessage", ctrl_get_validation_message)
        .getter("labels", ctrl_get_labels)
        .method("add", sel_add, 1)
        .method("checkValidity", ctrl_check_validity, 0)
        .method("item", sel_item, 1)
        .method("namedItem", sel_named_item, 1)
        .method("remove", sel_remove, 0)
        .method("reportValidity", ctrl_check_validity, 0)
        .method("setCustomValidity", ctrl_set_custom_validity, 1)
        .method("showPicker", noop_show_picker, 0)
        .indexed_property_handler(sel_idx)
        .finish();
}
