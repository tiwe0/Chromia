//! Native V8 Wave 6 IndexedDB Engine (`[Exposed=(Window,Worker)]`) backed by
//! direct Rust `OpState` storage (`IdbState`) and `webidl::clone_encoding`
//! structured-clone serialization.
//!
//! Interfaces (`InterfaceId 158..=168`, all `[Exposed=(Window,Worker)]`):
//! - `IDBFactory` (+ `globalThis.indexedDB` accessor)
//! - `IDBRequest`, `IDBOpenDBRequest`
//! - `IDBDatabase`, `IDBTransaction`, `IDBObjectStore`, `IDBIndex`
//! - `IDBCursor`, `IDBCursorWithValue`, `IDBKeyRange`, `IDBVersionChangeEvent`
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Zero `RefCell` / `OpState` borrows held across V8/JS execution.
//! - Strict DoS/OOM caps (`MAX_DATABASES`, `MAX_STORES_PER_DB`,
//!   `MAX_RECORDS_PER_STORE`, `MAX_VALUE_BYTES`, `MAX_TOTAL_IDB_BYTES`).

mod cursor;
mod cursor_methods;
mod database;
mod factory;
mod index;
mod key;
mod key_range;
mod object_store;
mod request;
mod state;
mod store_mutations;
mod store_reads;
mod transaction;
mod value_codec;

use deno_core::v8;

use crate::js_runtime::webidl::store::WebIdlStore;

pub use state::{
    IdbState, estimated_usage_bytes, export_idb_state, export_state, import_idb_state, import_state,
};

/// Return `true` if a serialized IndexedDB JSON snapshot contains zero databases.
pub fn is_empty_idb_snapshot(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::Null => true,
        serde_json::Value::Object(map) => match map.get("databases") {
            Some(serde_json::Value::Array(arr)) => arr.is_empty(),
            None => map.is_empty(),
            _ => false,
        },
        _ => false,
    }
}

/// Install only the `globalThis.indexedDB` accessor (and child-realm hook)
/// without eagerly building the 11 IndexedDB `FunctionTemplate`s.
pub(crate) fn install_global_accessor_only(scope: &mut v8::PinScope) {
    factory::install_realm_globals(scope);
    WebIdlStore::register_context_hook(scope, factory::install_realm_globals);
}

/// Install all 11 native IndexedDB WebIDL interfaces, `globalThis.indexedDB`
/// accessor, and non-enumerable `__exportIndexedDB` / `__importIndexedDB` hooks
/// (plus register the child-realm context hook).
pub fn install(scope: &mut v8::PinScope, _is_worker: bool) {
    // Register in strict WebIDL inheritance order:
    // Event -> IDBVersionChangeEvent
    // EventTarget -> IDBRequest -> IDBOpenDBRequest
    // EventTarget -> IDBDatabase, IDBTransaction
    // Object -> IDBKeyRange, IDBFactory, IDBObjectStore, IDBIndex
    // Object -> IDBCursor -> IDBCursorWithValue
    request::install_requests(scope);
    factory::install_factory(scope);
    key_range::install_key_range(scope);
    database::install_database(scope);
    transaction::install_transaction(scope);
    object_store::install_object_store(scope);
    index::install_index(scope);
    cursor_methods::install_cursors(scope);

    if !WebIdlStore::is_suppressing_global_define(scope) {
        factory::install_realm_globals(scope);
        WebIdlStore::register_context_hook(scope, factory::install_realm_globals);
    }
}

/// Reset per-document IndexedDB state on warm page reuse (`Page::reset_for_reuse`).
/// Leaves shared multi-tab `SharedBrowserContext` databases intact.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    state::clear_local_idb_only(scope);
}
