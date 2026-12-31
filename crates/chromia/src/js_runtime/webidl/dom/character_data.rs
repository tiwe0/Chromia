//! Native V8 implementations of WHATWG DOM §4.10–4.12 `CharacterData`, `Text`,
//! and `Comment` (`[Exposed=Window]`).
//!
//! All data mutations update `NodeData::{Text, Comment, ProcessingInstruction}`
//! **in-place** inside `DomState.dom` with UTF-16 code-unit offset semantics
//! and direct Rust `"characterData"` `MutationObserver` dispatch — completely
//! retiring JS `_swapLeafNode` and `_commentDataMap` hacks.

use super::arena_ops::{mark_node_style_and_maybe_style_epoch_dirty, with_dom, with_dom_mut};
use super::node::{legacy_null_to_empty_string, set_char_data_in_place};
use super::node_mutations::{
    child_node_after, child_node_before, child_node_remove, child_node_replace_with,
    insert_node_before,
};
use super::wrapper::{DomNodeState, cache_wrapper, try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::dom::node::NodeData;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, require_construct_call, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

fn read_char_data(scope: &v8::PinScope, node_id: u32) -> String {
    with_dom(scope, |dom| {
        match &dom.get(NodeId::from_raw(node_id))?.data {
            NodeData::Text(s)
            | NodeData::Comment(s)
            | NodeData::ProcessingInstruction { data: s, .. } => Some(s.clone()),
            _ => None,
        }
    })
    .flatten()
    .unwrap_or_default()
}

fn utf16_slice(s: &str, offset: usize, count: usize) -> Option<String> {
    let units: Vec<u16> = s.encode_utf16().collect();
    if offset > units.len() {
        return None;
    }
    let end = offset.saturating_add(count).min(units.len());
    Some(String::from_utf16_lossy(&units[offset..end]))
}

fn utf16_replace(s: &str, offset: usize, count: usize, replacement: &str) -> Option<String> {
    let units: Vec<u16> = s.encode_utf16().collect();
    if offset > units.len() {
        return None;
    }
    let end = offset.saturating_add(count).min(units.len());
    let mut out = Vec::with_capacity(units.len() - (end - offset) + replacement.len());
    out.extend_from_slice(&units[..offset]);
    out.extend(replacement.encode_utf16());
    out.extend_from_slice(&units[end..]);
    Some(String::from_utf16_lossy(&out))
}

// ---------------------------------------------------------------------------
// CharacterData accessors & methods
// ---------------------------------------------------------------------------

fn cd_get_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let s = read_char_data(scope, id);
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn cd_set_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to set the 'data' property on 'CharacterData': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    set_char_data_in_place(scope, this, id, val);
}

fn cd_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_uint32(0);
        return;
    };
    let len = read_char_data(scope, id).encode_utf16().count() as u32;
    rv.set_uint32(len);
}

fn cd_get_prev_element_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = dom.get(NodeId::from_raw(id))?.prev_sibling;
        while let Some(nid) = cur {
            let n = dom.get(nid)?;
            if n.is_element() {
                return Some(nid.to_raw());
            }
            cur = n.prev_sibling;
        }
        None
    })
    .flatten();
    match found.and_then(|eid| wrap_node(scope, eid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn cd_get_next_element_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = dom.get(NodeId::from_raw(id))?.next_sibling;
        while let Some(nid) = cur {
            let n = dom.get(nid)?;
            if n.is_element() {
                return Some(nid.to_raw());
            }
            cur = n.next_sibling;
        }
        None
    })
    .flatten();
    match found.and_then(|eid| wrap_node(scope, eid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn cd_substring_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'substringData' on 'CharacterData': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(offset) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(count) = args.get(1).uint32_value(scope) else {
        return;
    };
    let raw = read_char_data(scope, id);
    let Some(sub) = utf16_slice(&raw, offset as usize, count as usize) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'substringData' on 'CharacterData': \
             The offset is greater than the node's length.",
            "IndexSizeError",
        );
        return;
    };
    if let Some(s) = v8_str(scope, &sub) {
        rv.set(s.into());
    }
}

fn cd_append_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'appendData' on 'CharacterData': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(extra) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut updated = read_char_data(scope, id);
    updated.push_str(&extra);
    set_char_data_in_place(scope, this, id, updated);
}

fn cd_insert_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'insertData' on 'CharacterData': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(offset) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(data) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let raw = read_char_data(scope, id);
    let Some(updated) = utf16_replace(&raw, offset as usize, 0, &data) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'insertData' on 'CharacterData': \
             The offset is greater than the node's length.",
            "IndexSizeError",
        );
        return;
    };
    set_char_data_in_place(scope, this, id, updated);
}

fn cd_delete_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'deleteData' on 'CharacterData': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(offset) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(count) = args.get(1).uint32_value(scope) else {
        return;
    };
    let raw = read_char_data(scope, id);
    let Some(updated) = utf16_replace(&raw, offset as usize, count as usize, "") else {
        throw_dom_exception(
            scope,
            "Failed to execute 'deleteData' on 'CharacterData': \
             The offset is greater than the node's length.",
            "IndexSizeError",
        );
        return;
    };
    set_char_data_in_place(scope, this, id, updated);
}

fn cd_replace_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 3 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'replaceData' on 'CharacterData': 3 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(offset) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(count) = args.get(1).uint32_value(scope) else {
        return;
    };
    let Some(data) = to_rust_string(scope, args.get(2)) else {
        return;
    };
    let raw = read_char_data(scope, id);
    let Some(updated) = utf16_replace(&raw, offset as usize, count as usize, &data) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'replaceData' on 'CharacterData': \
             The offset is greater than the node's length.",
            "IndexSizeError",
        );
        return;
    };
    set_char_data_in_place(scope, this, id, updated);
}

fn cd_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(id) = try_node_id(scope, this.into()) {
        child_node_before(scope, this, id, &args);
    }
}

fn cd_after<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(scope, args.this().into()) {
        child_node_after(scope, id, &args);
    }
}

fn cd_replace_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(id) = try_node_id(scope, this.into()) {
        child_node_replace_with(scope, this, id, &args);
    }
}

fn cd_remove<'s>(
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
// Text (`new Text(data = "")`, `wholeText`, `assignedSlot`, `splitText`)
// ---------------------------------------------------------------------------

fn text_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Text") {
        return;
    }
    let data = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        s
    } else {
        String::new()
    };
    let Some(node_id) = with_dom_mut(scope, |dom| dom.create_text(data).to_raw()) else {
        return;
    };
    let this = args.this();
    WebIdlStore::wrap(scope, this, InterfaceId::Text, DomNodeState { node_id });
    cache_wrapper(scope, node_id, this);
}

fn text_get_whole_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let whole = with_dom(scope, |dom| {
        let mut first = NodeId::from_raw(id);
        while let Some(prev) = dom.get(first).and_then(|n| n.prev_sibling) {
            if matches!(dom.get(prev).map(|n| &n.data), Some(NodeData::Text(_))) {
                first = prev;
            } else {
                break;
            }
        }
        let mut out = String::new();
        let mut cur = Some(first);
        while let Some(nid) = cur {
            if let Some(t) = dom.get(nid).and_then(|n| n.as_text()) {
                out.push_str(t);
                cur = dom.get(nid).and_then(|n| n.next_sibling);
            } else {
                break;
            }
        }
        out
    })
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &whole) {
        rv.set(s.into());
    }
}

fn text_get_assigned_slot<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn text_split_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'splitText' on 'Text': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(offset) = args.get(0).uint32_value(scope) else {
        return;
    };
    let raw = read_char_data(scope, id);
    let units: Vec<u16> = raw.encode_utf16().collect();
    let off = offset as usize;
    if off > units.len() {
        throw_dom_exception(
            scope,
            "Failed to execute 'splitText' on 'Text': \
             The offset is greater than the node's length.",
            "IndexSizeError",
        );
        return;
    }
    let head = String::from_utf16_lossy(&units[..off]);
    let tail = String::from_utf16_lossy(&units[off..]);

    set_char_data_in_place(scope, this, id, head);

    let Some(new_id) = with_dom_mut(scope, |dom| dom.create_text(tail).to_raw()) else {
        return;
    };
    let Some(new_obj) = wrap_node(scope, new_id) else {
        return;
    };

    let parent_and_next = with_dom(scope, |dom| {
        let n = dom.get(NodeId::from_raw(id))?;
        Some((n.parent?.to_raw(), n.next_sibling.map(NodeId::to_raw)))
    })
    .flatten();
    if let Some((parent_id, next_sib)) = parent_and_next {
        let ref_val = next_sib.and_then(|nid| wrap_node(scope, nid).map(Into::into));
        let _ = insert_node_before(scope, parent_id, new_obj.into(), ref_val, "splitText");
    } else {
        mark_node_style_and_maybe_style_epoch_dirty(scope, id);
    }
    rv.set(new_obj.into());
}

// ---------------------------------------------------------------------------
// Comment (`new Comment(data = "")` — backed directly by `Dom::create_comment`)
// ---------------------------------------------------------------------------

fn comment_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Comment") {
        return;
    }
    let data = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        s
    } else {
        String::new()
    };
    let Some(node_id) = with_dom_mut(scope, |dom| dom.create_comment(data).to_raw()) else {
        return;
    };
    let this = args.this();
    WebIdlStore::wrap(scope, this, InterfaceId::Comment, DomNodeState { node_id });
    cache_wrapper(scope, node_id, this);
}

/// Install native `CharacterData`, `Text`, and `Comment` into the current Window context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CharacterData)
        .inherit(InterfaceId::Node)
        .getter_setter("data", cd_get_data, cd_set_data)
        .getter("length", cd_get_length)
        .getter("previousElementSibling", cd_get_prev_element_sibling)
        .getter("nextElementSibling", cd_get_next_element_sibling)
        .method("substringData", cd_substring_data, 2)
        .method("appendData", cd_append_data, 1)
        .method("insertData", cd_insert_data, 2)
        .method("deleteData", cd_delete_data, 2)
        .method("replaceData", cd_replace_data, 3)
        .method("before", cd_before, 0)
        .method("after", cd_after, 0)
        .method("replaceWith", cd_replace_with, 0)
        .method("remove", cd_remove, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::Text, text_ctor, 0)
        .inherit(InterfaceId::CharacterData)
        .getter("wholeText", text_get_whole_text)
        .getter("assignedSlot", text_get_assigned_slot)
        .method("splitText", text_split_text, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::Comment, comment_ctor, 0)
        .inherit(InterfaceId::CharacterData)
        .finish();
}
