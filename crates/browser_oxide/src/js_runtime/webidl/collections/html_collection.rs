//! Native V8 implementation of WHATWG DOM §4.2.10.2 `HTMLCollection`.
//!
//! Backed by a `v8::Private` `v8::Array` slot on the instance (zero `v8::Global`
//! GC-cycle roots) with BOTH an indexed property handler (`collection[i]`,
//! enumerable read-only) and a non-masking named property handler
//! (`collection.myId`, `collection.myName`, non-enumerable read-only matching
//! Chrome's `Object.keys` vs `Object.getOwnPropertyNames`).

use super::{copy_items_to_array, is_v8_array_index};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, install_transient_hook, set_private, throw_type_error, to_rust_string,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_HC_ITEMS: &str = "__bo_hc_items__";

/// Unit slab marker so `WebIdlStore` tracks brand identity and GC finalization.
struct HtmlCollectionMarker;

fn items_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if !WebIdlStore::is_instance(scope, obj.into(), InterfaceId::HtmlCollection) {
        return None;
    }
    let val = get_private(scope, obj, PRIV_HC_ITEMS)?;
    v8::Local::<v8::Array>::try_from(val).ok()
}

/// Read an element's `id` or `name` attribute cleanly with zero borrows held
/// across JS execution. Prefers `elem.getAttribute(attr)` (real DOM elements),
/// falling back to own/prototype string property `elem[attr]` for lightweight
/// mock objects.
fn read_elem_attr(
    scope: &mut v8::PinScope,
    elem: v8::Local<v8::Object>,
    attr: &str,
) -> Option<String> {
    v8::tc_scope!(let tc, scope);
    if let Some(ga_val) = get_prop(tc, elem, "getAttribute") {
        if let Ok(ga_fn) = v8::Local::<v8::Function>::try_from(ga_val) {
            if let Some(arg) = v8_str(tc, attr) {
                if let Some(res) = ga_fn.call(tc, elem.into(), &[arg.into()]) {
                    if !res.is_null_or_undefined() {
                        if let Some(s) = res.to_string(tc) {
                            let val = s.to_rust_string_lossy(tc);
                            if !val.is_empty() {
                                return Some(val);
                            }
                        }
                    }
                    return None;
                }
            }
        }
    }
    if let Some(v) = get_prop(tc, elem, attr) {
        if v.is_string() {
            if let Some(s) = v.to_string(tc) {
                let val = s.to_rust_string_lossy(tc);
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
}

/// Find the first element in `arr` whose `id` or `name` matches `target`
/// (WHATWG DOM §4.2.10.2). Returns `None` if `target` is empty or unmatched.
fn find_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
    target: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    if target.is_empty() {
        return None;
    }
    let len = arr.length();
    for i in 0..len {
        let Some(val) = arr.get_index(scope, i) else {
            continue;
        };
        let Ok(elem) = v8::Local::<v8::Object>::try_from(val) else {
            continue;
        };
        if read_elem_attr(scope, elem, "id").as_deref() == Some(target)
            || read_elem_attr(scope, elem, "name").as_deref() == Some(target)
        {
            return Some(elem);
        }
    }
    None
}

/// Construct a native `HTMLCollection` wrapping `items` in the current realm.
pub fn new_html_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    let arr = v8::Array::new_with_elements(scope, items);
    new_html_collection_from_internal_array(scope, arr)
}

fn new_html_collection_from_internal_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::HtmlCollection, HtmlCollectionMarker)?;
    set_private(scope, obj, PRIV_HC_ITEMS, arr.into());
    Some(obj)
}

// ---------------------------------------------------------------------------
// HTMLCollection.prototype accessors & methods
// ---------------------------------------------------------------------------

fn hc_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = items_of(scope, args.this())
        .map(|a| a.length())
        .unwrap_or(0);
    rv.set_uint32(len);
}

fn hc_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'HTMLCollection': 1 argument required, but only 0 present.",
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

fn hc_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'namedItem' on 'HTMLCollection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(arr) = items_of(scope, args.this()) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    match find_named_item(scope, arr, &name) {
        Some(el) => rv.set(el.into()),
        None => rv.set_null(),
    }
}

// ---------------------------------------------------------------------------
// V8 Indexed-property interceptor (`hc[0]`, `'0' in hc`, `Object.keys(hc)`)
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
// V8 Named-property interceptor (`hc.myId`, `'myName' in hc`,
// `Object.getOwnPropertyNames(hc)`) — NON_MASKING | ONLY_INTERCEPT_STRINGS
// ---------------------------------------------------------------------------

fn named_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(arr) = items_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    if key.is_empty() || is_v8_array_index(&key) {
        return v8::Intercepted::kNo;
    }
    if let Some(el) = find_named_item(scope, arr, &key) {
        rv.set(el.into());
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn named_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(arr) = items_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    if key.is_empty() || is_v8_array_index(&key) {
        return v8::Intercepted::kNo;
    }
    if find_named_item(scope, arr, &key).is_some() {
        // Matches Chrome: named properties on HTMLCollection are
        // `{ writable: false, enumerable: false, configurable: true }`.
        let attrs = v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM;
        rv.set_int32(attrs.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn named_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(arr) = items_of(scope, args.holder()) else {
        return;
    };
    let len = arr.length();
    let mut names: Vec<String> = Vec::new();
    for i in 0..len {
        let Some(val) = arr.get_index(scope, i) else {
            continue;
        };
        let Ok(elem) = v8::Local::<v8::Object>::try_from(val) else {
            continue;
        };
        for attr in ["id", "name"] {
            if let Some(v) = read_elem_attr(scope, elem, attr) {
                if !is_v8_array_index(&v) && !names.iter().any(|n| n == &v) {
                    names.push(v);
                }
            }
        }
    }
    let out = v8::Array::new(scope, names.len() as i32);
    for (i, n) in names.iter().enumerate() {
        if let Some(s) = v8_str(scope, n) {
            out.set_index(scope, i as u32, s.into());
        }
    }
    rv.set(out);
}

// ---------------------------------------------------------------------------
// Transient bootstrap factory (`__bo_make_html_collection`)
// ---------------------------------------------------------------------------

fn make_html_collection_cb<'s>(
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
    if let Some(obj) = new_html_collection_from_internal_array(scope, arr) {
        rv.set(obj.into());
    }
}

/// Register the native `HTMLCollection` template and install its transient
/// main-window bootstrap factory.
pub(super) fn install(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(indexed_getter)
        .query(indexed_query)
        .enumerator(indexed_enumerator);

    let named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(named_getter)
        .query(named_query)
        .enumerator(named_enumerator)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlCollection)
        .getter("length", hc_get_length)
        .method("item", hc_item, 1)
        .method("namedItem", hc_named_item, 1)
        .indexed_property_handler(indexed_cfg)
        .named_property_handler(named_cfg)
        .finish();

    if let Some(f) = v8::Function::builder(make_html_collection_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        install_transient_hook(
            scope,
            "__bo_make_html_collection",
            "__bo_bind_make_html_collection",
            f,
        );
    }
}
