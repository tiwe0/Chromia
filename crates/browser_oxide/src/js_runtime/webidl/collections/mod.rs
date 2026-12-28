//! Native V8 Wave 3A DOM collection interfaces (`[Exposed=Window]` only):
//! - `DOMTokenList` (backed live by `DomState` attributes)
//! - `NodeList` (backed by a `v8::Private` `v8::Array` slot)
//! - `HTMLCollection` (backed by a `v8::Private` `v8::Array` slot + named
//!   property lookup for `id`/`name`)
//!
//! Per WebIDL §3.7.7.1 and real Chrome, `DOMTokenList.prototype` and
//! `NodeList.prototype` alias `entries`, `keys`, `values`, `forEach`, and
//! `[Symbol.iterator]` to the current realm's `Array.prototype` methods, and
//! `HTMLCollection.prototype[Symbol.iterator]` aliases
//! `Array.prototype[Symbol.iterator]`.

mod dom_token_list;
mod html_collection;
mod node_list;

pub use dom_token_list::new_dom_token_list;
pub use html_collection::new_html_collection;
pub use node_list::new_node_list;

use crate::js_runtime::webidl::builder::{get_prop, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// Returns `true` iff `key` is a canonical V8 array index (`0..=u32::MAX - 1`).
pub(super) fn is_v8_array_index(key: &str) -> bool {
    let Ok(idx) = key.parse::<u32>() else {
        return false;
    };
    idx != u32::MAX && idx.to_string() == key
}

/// Snapshot elements from a JS `Array` or array-like value into a fresh
/// internal `v8::Array` (isolating the collection from caller mutations).
/// Returns `None` if reading an element or `length` throws a JS exception.
pub(super) fn copy_items_to_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    src: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Array>> {
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(src) {
        let len = arr.length();
        let out = v8::Array::new(scope, len as i32);
        for i in 0..len {
            let el = arr.get_index(scope, i)?;
            out.set_index(scope, i, el);
        }
        return Some(out);
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(src) {
        let len_val = get_prop(scope, obj, "length")?;
        if !len_val.is_undefined() {
            let len = len_val.uint32_value(scope)?;
            let capped = len.min(1_000_000);
            let out = v8::Array::new(scope, capped as i32);
            for i in 0..capped {
                let el = obj.get_index(scope, i)?;
                out.set_index(scope, i, el);
            }
            return Some(out);
        }
    }
    Some(v8::Array::new(scope, 0))
}

/// Bind the current realm's `Array.prototype` value-iterator methods and
/// `[Symbol.iterator]` onto `id`'s prototype, matching Chrome & WebIDL §3.7.7.1.
fn bind_array_iterators(scope: &mut v8::PinScope, id: InterfaceId, include_methods: bool) {
    let global = scope.get_current_context().global(scope);
    let Some(arr_ctor) =
        get_prop(scope, global, "Array").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(arr_proto) = get_prop(scope, arr_ctor, "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(proto) = WebIdlStore::get_prototype(scope, id) else {
        return;
    };
    if include_methods {
        for name in ["entries", "keys", "values", "forEach"] {
            if let (Some(k), Some(method)) = (v8_str(scope, name), get_prop(scope, arr_proto, name))
            {
                let _ =
                    proto.define_own_property(scope, k.into(), method, v8::PropertyAttribute::NONE);
            }
        }
    }
    let sym_iter = v8::Symbol::get_iterator(scope);
    if let Some(arr_iter) = arr_proto.get(scope, sym_iter.into()) {
        let _ = proto.define_own_property(
            scope,
            sym_iter.into(),
            arr_iter,
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

/// Per-context hook executed in both main window and child iframe realms to
/// bind each realm's own `Array.prototype` iterator methods.
fn install_collections_context_hook(scope: &mut v8::PinScope) {
    bind_array_iterators(scope, InterfaceId::DomTokenList, true);
    bind_array_iterators(scope, InterfaceId::NodeList, true);
    bind_array_iterators(scope, InterfaceId::HtmlCollection, false);
}

/// Install `DOMTokenList`, `NodeList`, and `HTMLCollection` into the current
/// context (Window realms only; no-op in Worker realms).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    dom_token_list::install(scope);
    node_list::install(scope);
    html_collection::install(scope);

    install_collections_context_hook(scope);
    WebIdlStore::register_context_hook(scope, install_collections_context_hook);
}
