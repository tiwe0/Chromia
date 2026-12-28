//! Native V8 implementation of WHATWG DOM §4.2.10 `NodeList`.
//!
//! Items are stored inside a `v8::Private` `v8::Array` slot on the `NodeList`
//! wrapper itself (zero `v8::Global` strong roots), allowing V8 GC to trace
//! and reclaim arbitrary JS cycles cleanly.

use super::copy_items_to_array;
use crate::js_runtime::webidl::builder::{
    get_private, install_transient_hook, set_private, throw_type_error, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_NL_ITEMS: &str = "__bo_nl_items__";

/// Unit slab marker so `WebIdlStore` tracks brand identity and GC finalization.
struct NodeListMarker;

fn items_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if !WebIdlStore::is_instance(scope, obj.into(), InterfaceId::NodeList) {
        return None;
    }
    let val = get_private(scope, obj, PRIV_NL_ITEMS)?;
    v8::Local::<v8::Array>::try_from(val).ok()
}

/// Construct a native `NodeList` wrapping `items` in the current realm.
pub fn new_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    let arr = v8::Array::new_with_elements(scope, items);
    new_node_list_from_internal_array(scope, arr)
}

fn new_node_list_from_internal_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::NodeList, NodeListMarker)?;
    set_private(scope, obj, PRIV_NL_ITEMS, arr.into());
    Some(obj)
}

// ---------------------------------------------------------------------------
// NodeList.prototype accessors & methods
// ---------------------------------------------------------------------------

fn nl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = items_of(scope, args.this())
        .map(|a| a.length())
        .unwrap_or(0);
    rv.set_uint32(len);
}

fn nl_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'NodeList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(arr) = items_of(scope, args.this()) else {
        return;
    };
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    if idx < arr.length() {
        if let Some(val) = arr.get_index(scope, idx) {
            rv.set(val);
            return;
        }
    }
    rv.set_null();
}

// ---------------------------------------------------------------------------
// V8 Indexed-property interceptor (`nodeList[0]`, `'0' in nodeList`,
// `Object.keys(nodeList)`)
// ---------------------------------------------------------------------------

fn indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Some(arr) = items_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if index < arr.length() {
        if let Some(val) = arr.get_index(scope, index) {
            rv.set(val);
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(arr) = items_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if index < arr.length() {
        // `{ writable: false, enumerable: true, configurable: true }`
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(arr) = items_of(scope, args.holder()) else {
        return;
    };
    let len = arr.length();
    let out = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(scope, i);
        out.set_index(scope, i, v.into());
    }
    rv.set(out);
}

// ---------------------------------------------------------------------------
// Transient bootstrap factory (`__bo_make_node_list`)
// ---------------------------------------------------------------------------

fn make_node_list_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let src = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(arr) = copy_items_to_array(scope, src) else {
        return;
    };
    if let Some(obj) = new_node_list_from_internal_array(scope, arr) {
        rv.set(obj.into());
    }
}

/// Register the native `NodeList` template and install its transient
/// main-window bootstrap factory.
pub(super) fn install(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(indexed_getter)
        .query(indexed_query)
        .enumerator(indexed_enumerator);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::NodeList)
        .getter("length", nl_get_length)
        .method("item", nl_item, 1)
        .indexed_property_handler(indexed_cfg)
        .finish();

    if let Some(f) = v8::Function::builder(make_node_list_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        install_transient_hook(scope, "__bo_make_node_list", "__bo_bind_make_node_list", f);
    }
}
