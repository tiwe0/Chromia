//! Native V8 Media Source Extensions `SourceBufferList` (`206`,
//! `[Exposed=(Window,Worker)]`) with V8 indexed property access (`list[i]`),
//! `[Symbol.iterator]`, and asynchronous `addsourcebuffer`/`removesourcebuffer`
//! event dispatch.

use deno_core::v8;

use super::media_source_registry::{dispatch_trusted_event, schedule_mse_macrotask};
use super::shared::{get_event_handler, set_event_handler};
use super::source_buffer::{sb_is_updating, sb_mark_detached_silent};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, make_array_iterator, set_private, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_SBL_ITEMS: &str = "__bo_sbl_items__";
const PRIV_SBL_ONADD: &str = "__bo_sbl_onadd__";
const PRIV_SBL_ONREMOVE: &str = "__bo_sbl_onremove__";

struct SourceBufferListState;

fn sbl_event_macrotask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(target) = payload
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(ev_type) = payload
        .get_index(scope, 1)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
    else {
        return;
    };
    dispatch_trusted_event(scope, target, &ev_type);
}

fn queue_sbl_event(scope: &mut v8::PinScope, sbl_obj: v8::Local<v8::Object>, event_type: &str) {
    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, sbl_obj.into());
    if let Some(ev_str) = v8_str(scope, event_type) {
        payload.set_index(scope, 1, ev_str.into());
        schedule_mse_macrotask(scope, sbl_event_macrotask_cb, payload.into());
    }
}

fn sbl_items_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sbl: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    get_private(scope, sbl, PRIV_SBL_ITEMS).and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
}

/// Construct an empty native `SourceBufferList`.
pub(super) fn new_source_buffer_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj =
        WebIdlStore::new_instance(scope, InterfaceId::SourceBufferList, SourceBufferListState)?;
    let arr = v8::Array::new(scope, 0);
    set_private(scope, obj, PRIV_SBL_ITEMS, arr.into());
    Some(obj)
}

/// Append `sb_obj` to `sbl_obj` and queue `"addsourcebuffer"`.
pub(super) fn sbl_push_buffer(
    scope: &mut v8::PinScope,
    sbl_obj: v8::Local<v8::Object>,
    sb_obj: v8::Local<v8::Object>,
) {
    if let Some(arr) = sbl_items_array(scope, sbl_obj) {
        let len = arr.length();
        arr.set_index(scope, len, sb_obj.into());
    } else {
        let arr = v8::Array::new(scope, 1);
        arr.set_index(scope, 0, sb_obj.into());
        set_private(scope, sbl_obj, PRIV_SBL_ITEMS, arr.into());
    }
    queue_sbl_event(scope, sbl_obj, "addsourcebuffer");
}

/// Return `true` iff `sb_obj` is currently present in `sbl_obj`.
pub(super) fn sbl_contains_buffer(
    scope: &mut v8::PinScope,
    sbl_obj: v8::Local<v8::Object>,
    sb_obj: v8::Local<v8::Object>,
) -> bool {
    let Some(arr) = sbl_items_array(scope, sbl_obj) else {
        return false;
    };
    let target: v8::Local<v8::Value> = sb_obj.into();
    for i in 0..arr.length() {
        if let Some(item) = arr.get_index(scope, i)
            && item.same_value(target)
        {
            return true;
        }
    }
    false
}

/// Return `true` iff any `SourceBuffer` in `sbl_obj` has `updating == true`.
pub(super) fn sbl_any_updating(scope: &mut v8::PinScope, sbl_obj: v8::Local<v8::Object>) -> bool {
    let Some(arr) = sbl_items_array(scope, sbl_obj) else {
        return false;
    };
    for i in 0..arr.length() {
        if let Some(item) = arr.get_index(scope, i)
            && sb_is_updating(scope, item)
        {
            return true;
        }
    }
    false
}

/// Remove `sb_obj` from `sbl_obj`; returns `true` and queues
/// `"removesourcebuffer"` when found.
pub(super) fn sbl_remove_buffer(
    scope: &mut v8::PinScope,
    sbl_obj: v8::Local<v8::Object>,
    sb_obj: v8::Local<v8::Object>,
) -> bool {
    let Some(arr) = sbl_items_array(scope, sbl_obj) else {
        return false;
    };
    let target: v8::Local<v8::Value> = sb_obj.into();
    let len = arr.length();
    let mut kept = Vec::with_capacity(len as usize);
    let mut found = false;
    for i in 0..len {
        if let Some(item) = arr.get_index(scope, i) {
            if !found && item.same_value(target) {
                found = true;
            } else {
                kept.push(item);
            }
        }
    }
    if !found {
        return false;
    }
    let next_arr = v8::Array::new(scope, kept.len() as i32);
    for (i, item) in kept.into_iter().enumerate() {
        next_arr.set_index(scope, i as u32, item);
    }
    set_private(scope, sbl_obj, PRIV_SBL_ITEMS, next_arr.into());
    queue_sbl_event(scope, sbl_obj, "removesourcebuffer");
    true
}

/// Empty `sbl_obj` (optionally marking each contained `SourceBuffer` removed)
/// and queue `"removesourcebuffer"` when non-empty.
pub(super) fn sbl_clear_all_buffers(
    scope: &mut v8::PinScope,
    sbl_obj: v8::Local<v8::Object>,
    mark_removed: bool,
) {
    let Some(arr) = sbl_items_array(scope, sbl_obj) else {
        return;
    };
    let len = arr.length();
    if len == 0 {
        return;
    }
    if mark_removed {
        for i in 0..len {
            if let Some(item) = arr.get_index(scope, i)
                && let Ok(sb_obj) = v8::Local::<v8::Object>::try_from(item)
            {
                sb_mark_detached_silent(scope, sb_obj);
            }
        }
    }
    let empty = v8::Array::new(scope, 0);
    set_private(scope, sbl_obj, PRIV_SBL_ITEMS, empty.into());
    queue_sbl_event(scope, sbl_obj, "removesourcebuffer");
}

// ============================================================================
// WebIDL callbacks & indexed property interceptor
// ============================================================================

fn sbl_get_onadd<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_SBL_ONADD));
}

fn sbl_set_onadd<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_SBL_ONADD, args.get(0));
}

fn sbl_get_onremove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_SBL_ONREMOVE));
}

fn sbl_set_onremove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_SBL_ONREMOVE, args.get(0));
}

fn sbl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = sbl_items_array(scope, args.this()).map_or(0, |a| a.length());
    rv.set_uint32(len);
}

fn sbl_iter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mut elems = Vec::new();
    if let Some(arr) = sbl_items_array(scope, args.this()) {
        for i in 0..arr.length() {
            if let Some(e) = arr.get_index(scope, i) {
                elems.push(e);
            }
        }
    }
    if let Some(iter) = make_array_iterator(scope, &elems) {
        rv.set(iter);
    }
}

fn sbl_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    if let Some(arr) = sbl_items_array(scope, args.holder())
        && index < arr.length()
        && let Some(el) = arr.get_index(scope, index)
    {
        rv.set(el);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn sbl_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    if let Some(arr) = sbl_items_array(scope, args.holder())
        && index < arr.length()
    {
        rv.set_int32(1);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn sbl_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let len = sbl_items_array(scope, args.holder()).map_or(0, |a| a.length());
    let out = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(scope, i);
        out.set_index(scope, i, v.into());
    }
    rv.set(out);
}

/// Register `SourceBufferList` (`206`).
pub(super) fn install(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(sbl_indexed_getter)
        .query(sbl_indexed_query)
        .enumerator(sbl_indexed_enumerator);
    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SourceBufferList)
        .inherit(InterfaceId::EventTarget)
        .indexed_property_handler(indexed_cfg)
        .getter("length", sbl_get_length)
        .getter_setter("onaddsourcebuffer", sbl_get_onadd, sbl_set_onadd)
        .getter_setter("onremovesourcebuffer", sbl_get_onremove, sbl_set_onremove)
        .symbol_method(sym_iter, "[Symbol.iterator]", sbl_iter, 0)
        .finish();
}
