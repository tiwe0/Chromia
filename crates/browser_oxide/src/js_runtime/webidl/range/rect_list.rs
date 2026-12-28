//! Native V8 implementation of `DOMRectList` (W3C Geometry Interfaces Level 1,
//! `[Exposed=Window]`).
//!
//! Backing `DOMRect` instances are held in a JS `v8::Array` inside a
//! `v8::Private` slot on the `DOMRectList` wrapper (zero `v8::Global` roots).

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    get_private, make_array_iterator, set_private, throw_type_error, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_RECTLIST_ITEMS: &str = "__bo_rectlist_items__";

/// Marker state stored in `WebIdlStore` for `DOMRectList` instances.
struct DomRectListState;

/// Construct a native `DOMRectList` wrapping `rects` (`DOMRect` objects).
pub fn new_dom_rect_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rects: &[v8::Local<'s, v8::Object>],
) -> Option<v8::Local<'s, v8::Object>> {
    let vals: Vec<v8::Local<'s, v8::Value>> = rects.iter().map(|&r| r.into()).collect();
    let arr = v8::Array::new_with_elements(scope, &vals);
    let list = WebIdlStore::new_instance(scope, InterfaceId::DomRectList, DomRectListState)?;
    set_private(scope, list, PRIV_RECTLIST_ITEMS, arr.into());
    Some(list)
}

fn backing_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let val = get_private(scope, obj, PRIV_RECTLIST_ITEMS)?;
    v8::Local::<v8::Array>::try_from(val).ok()
}

fn rect_list_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'DOMRectList': Illegal constructor",
    );
}

fn rect_list_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = backing_array(scope, args.this())
        .map(|a| a.length())
        .unwrap_or(0);
    rv.set_uint32(len);
}

fn rect_list_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'DOMRectList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(arr) = backing_array(scope, args.this()) {
        if idx < arr.length() {
            if let Some(el) = arr.get_index(scope, idx) {
                rv.set(el);
                return;
            }
        }
    }
    rv.set_null();
}

fn rect_list_iter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mut items = Vec::new();
    if let Some(arr) = backing_array(scope, args.this()) {
        let len = arr.length();
        items.reserve(len as usize);
        for i in 0..len {
            if let Some(v) = arr.get_index(scope, i) {
                items.push(v);
            }
        }
    }
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn rect_list_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    if let Some(arr) = backing_array(scope, args.holder()) {
        if index < arr.length() {
            if let Some(el) = arr.get_index(scope, index) {
                rv.set(el);
                return v8::Intercepted::kYes;
            }
        }
    }
    v8::Intercepted::kNo
}

fn rect_list_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    if let Some(arr) = backing_array(scope, args.holder()) {
        if index < arr.length() {
            // PropertyAttribute::READ_ONLY (1) => read-only, enumerable, configurable.
            rv.set_int32(1);
            return v8::Intercepted::kYes;
        }
    }
    v8::Intercepted::kNo
}

fn rect_list_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let len = backing_array(scope, args.holder())
        .map(|a| a.length())
        .unwrap_or(0);
    let out = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(scope, i);
        out.set_index(scope, i, v.into());
    }
    rv.set(out);
}

/// Install `DOMRectList` into the current Window context.
pub(super) fn install_rect_list(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(rect_list_indexed_getter)
        .query(rect_list_indexed_query)
        .enumerator(rect_list_indexed_enumerator);

    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::new(scope, InterfaceId::DomRectList, rect_list_ctor, 0)
        .indexed_property_handler(indexed_cfg)
        .getter("length", rect_list_get_length)
        .method("item", rect_list_item, 1)
        .symbol_method(sym_iter, "values", rect_list_iter, 0)
        .finish();
}
