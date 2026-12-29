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
mod form_collections;
mod html_collection;
mod node_list;

pub use dom_token_list::new_dom_token_list;
pub use form_collections::{
    new_form_controls_collection, new_options_collection, new_radio_node_list,
};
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
    bind_array_iterators(scope, InterfaceId::HtmlFormControlsCollection, false);
    bind_array_iterators(scope, InterfaceId::HtmlOptionsCollection, false);
    bind_array_iterators(scope, InterfaceId::RadioNodeList, false);
}

/// Install `DOMTokenList`, `NodeList`, `HTMLCollection`,
/// `HTMLFormControlsCollection`, `HTMLOptionsCollection`, and `RadioNodeList`
/// into the current context (Window realms only; no-op in Worker realms).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    dom_token_list::install(scope);
    node_list::install(scope);
    html_collection::install(scope);
    form_collections::install(scope);

    install_collections_context_hook(scope);
    WebIdlStore::register_context_hook(scope, install_collections_context_hook);
}
