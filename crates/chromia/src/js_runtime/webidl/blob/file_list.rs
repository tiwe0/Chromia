//! Native V8 W3C File API `FileList` (`InterfaceId::FileList`, `510`).
//!
//! Exposed in both `Window` and `Worker` realms (`[Exposed=(Window,Worker)]`).
//! Stores its `File` elements in a `v8::Private` `v8::Array` slot directly on
//! the `FileList` JS wrapper (zero `v8::Global` strong roots, zero GC cycles)
//! and supports `length`, `.item(index)`, bracket indexing (`files[0]`,
//! `'0' in files`, `Object.keys(files)`), and `Symbol.iterator` (aliased to
//! `Array.prototype[Symbol.iterator]`).

use super::super::builder::{
    InterfaceBuilder, get_private, get_prop, set_private, throw_type_error, v8_str,
};
use super::super::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_FL_ITEMS: &str = "__bo_fl_items__";

/// Unit slab marker so `WebIdlStore` tracks `FileList` brand identity.
struct FileListMarker;

fn items_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if !WebIdlStore::is_instance(scope, obj.into(), InterfaceId::FileList) {
        return None;
    }
    let val = get_private(scope, obj, PRIV_FL_ITEMS)?;
    v8::Local::<v8::Array>::try_from(val).ok()
}

/// Construct a native `FileList` wrapping `files` in the current realm.
pub fn new_file_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    files: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    let arr = v8::Array::new_with_elements(scope, files);
    let obj = WebIdlStore::new_instance(scope, InterfaceId::FileList, FileListMarker)?;
    set_private(scope, obj, PRIV_FL_ITEMS, arr.into());
    Some(obj)
}

/// Read the contained `File` JS objects from a native `FileList` instance.
pub fn file_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<v8::Value>,
) -> Option<Vec<v8::Local<'s, v8::Object>>> {
    let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
    let arr = items_of(scope, obj)?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        if let Some(item) = arr.get_index(scope, i)
            && let Ok(file_obj) = v8::Local::<v8::Object>::try_from(item)
        {
            out.push(file_obj);
        }
    }
    Some(out)
}

fn fl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(arr) = items_of(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set_uint32(arr.length());
}

fn fl_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(arr) = items_of(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'FileList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    if idx < arr.length()
        && let Some(val) = arr.get_index(scope, idx)
    {
        rv.set(val);
        return;
    }
    rv.set_null();
}

fn fl_indexed_getter<'s>(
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

fn fl_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(arr) = items_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if index < arr.length() {
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn fl_indexed_enumerator<'s>(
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

fn bind_file_list_iterator(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(arr_proto) = get_prop(scope, global, "Array")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|ctor| get_prop(scope, ctor, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::FileList) else {
        return;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    if let Some(arr_iter) = arr_proto.get(scope, sym_iter.into()) {
        let _ = proto.define_own_property(
            scope,
            sym_iter.into(),
            arr_iter,
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    // Ensure FileList.prototype[Symbol.toStringTag] matches Chrome ("FileList").
    if let Some(tag) = v8_str(scope, "FileList") {
        let sym_tag = v8::Symbol::get_to_string_tag(scope);
        let _ = proto.define_own_property(
            scope,
            sym_tag.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

/// Register the native `FileList` interface and per-context iterator hook.
pub(super) fn install(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(fl_indexed_getter)
        .query(fl_indexed_query)
        .enumerator(fl_indexed_enumerator);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::FileList)
        .getter("length", fl_get_length)
        .method("item", fl_item, 1)
        .indexed_property_handler(indexed_cfg)
        .finish();

    bind_file_list_iterator(scope);
    WebIdlStore::register_context_hook(scope, bind_file_list_iterator);
}
