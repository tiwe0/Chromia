//! Pure-Rust `OpState` storage (`IdbState`) backing native IndexedDB, with
//! lossless snapshot export/import (`profile_store` & `page_persistence`
//! compatible), atomic transaction rollback snapshots, and DoS/OOM caps.
//!
//! Safety invariants:
//! - Zero V8 handles stored in `OpState` -> zero GC-cycle leaks.
//! - Every `OpState` borrow is strictly scoped and dropped before returning to JS.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use deno_core::{v8, JsRuntime, OpState};

use super::key::{IdbKey, KeyPath};
use crate::js_runtime::state::DomState;
use crate::tab_context::{normalize_origin, TabContextBinding};

/// Maximum databases per isolate.
pub(crate) const MAX_DATABASES: usize = 256;
/// Maximum object stores per database.
pub(crate) const MAX_STORES_PER_DB: usize = 256;
/// Maximum indexes per object store.
pub(crate) const MAX_INDEXES_PER_STORE: usize = 128;
/// Maximum records per object store.
pub(crate) const MAX_RECORDS_PER_STORE: usize = 100_000;
/// Maximum serialized byte size of a single stored value (32 MiB).
pub(crate) const MAX_VALUE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum cumulative byte usage across all IndexedDB records in an isolate (128 MiB).
pub(crate) const MAX_TOTAL_IDB_BYTES: usize = 128 * 1024 * 1024;

const WIRE_ENVELOPE_KEY: &str = "__bo_v8s";
const KEY_DATE_TAG: &str = "__bo_idb_date";
const KEY_BIN_TAG: &str = "__bo_idb_bin";

/// Value stored inside an object store record.
#[derive(Debug, Clone)]
pub(crate) enum StoredValue {
    /// Lossless V8 `ValueSerializer` payload (preserves Date, Map, Set, RegExp,
    /// TypedArray, Blob, File, DOMRect, BigInt, cyclic graphs, etc.).
    V8Bytes(Vec<u8>),
    /// Plain JSON value imported from a JSON snapshot before V8 mutation;
    /// re-exports verbatim and materializes directly to V8 on read.
    Json(serde_json::Value),
}

impl StoredValue {
    pub(crate) fn byte_len(&self) -> usize {
        match self {
            Self::V8Bytes(b) => b.len(),
            Self::Json(v) => json_approx_bytes(v, 0),
        }
    }
}

fn json_approx_bytes(v: &serde_json::Value, depth: usize) -> usize {
    if depth > 64 {
        return 8;
    }
    match v {
        serde_json::Value::Null | serde_json::Value::Bool(_) => 4,
        serde_json::Value::Number(_) => 8,
        serde_json::Value::String(s) => s.len() + 2,
        serde_json::Value::Array(arr) => {
            arr.iter()
                .map(|e| json_approx_bytes(e, depth + 1))
                .sum::<usize>()
                + 8
        }
        serde_json::Value::Object(map) => {
            map.iter()
                .map(|(k, val)| k.len() + json_approx_bytes(val, depth + 1))
                .sum::<usize>()
                + 16
        }
    }
}

/// Pure-Rust backing state for an `IDBIndex`.
#[derive(Debug, Clone)]
pub(crate) struct IndexData {
    pub(crate) name: String,
    pub(crate) key_path: Option<KeyPath>,
    pub(crate) unique: bool,
    pub(crate) multi_entry: bool,
    /// Sorted mapping `index_key -> set of primary keys` (ordered by W3C IDB key rules).
    pub(crate) entries: BTreeMap<IdbKey, BTreeSet<IdbKey>>,
    /// Set when `V8Bytes` records were imported without a V8 scope so index
    /// entries are lazily populated on the first V8 query or write.
    pub(crate) dirty: bool,
}

impl IndexData {
    pub(crate) fn new(
        name: String,
        key_path: Option<KeyPath>,
        unique: bool,
        multi_entry: bool,
    ) -> Self {
        Self {
            name,
            key_path,
            unique,
            multi_entry,
            entries: BTreeMap::new(),
            dirty: false,
        }
    }

    /// Remove every entry pointing to `primary_key`.
    pub(crate) fn remove_primary(&mut self, primary_key: &IdbKey) {
        self.entries.retain(|_, pks| {
            pks.remove(primary_key);
            !pks.is_empty()
        });
    }

    /// Check whether inserting `index_keys` for `primary_key` would violate `unique`.
    pub(crate) fn check_unique(&self, index_keys: &[IdbKey], primary_key: &IdbKey) -> bool {
        if !self.unique {
            return true;
        }
        for ik in index_keys {
            if let Some(existing) = self.entries.get(ik) {
                if existing.iter().any(|pk| pk != primary_key) {
                    return false;
                }
            }
        }
        true
    }

    /// Insert `index_keys` pointing to `primary_key`.
    pub(crate) fn insert_keys(&mut self, index_keys: &[IdbKey], primary_key: &IdbKey) {
        for ik in index_keys {
            self.entries
                .entry(ik.clone())
                .or_default()
                .insert(primary_key.clone());
        }
    }
}

/// Pure-Rust backing state for an `IDBObjectStore`.
#[derive(Debug, Clone)]
pub(crate) struct StoreData {
    pub(crate) name: String,
    pub(crate) key_path: Option<KeyPath>,
    pub(crate) auto_increment: bool,
    pub(crate) next_key: u64,
    pub(crate) records: BTreeMap<IdbKey, StoredValue>,
    pub(crate) indexes: BTreeMap<String, IndexData>,
    /// Legacy wire-encoded keys (`{ "__bo_v8s": "..." }`) imported from older
    /// snapshots before a V8 scope was available; drained on first V8 access.
    pub(crate) pending_v8_records: Vec<(Vec<u8>, StoredValue)>,
}

impl StoreData {
    pub(crate) fn new(name: String, key_path: Option<KeyPath>, auto_increment: bool) -> Self {
        Self {
            name,
            key_path,
            auto_increment,
            next_key: 1,
            records: BTreeMap::new(),
            indexes: BTreeMap::new(),
            pending_v8_records: Vec::new(),
        }
    }

    pub(crate) fn byte_len(&self) -> usize {
        self.records
            .iter()
            .map(|(k, v)| k.byte_len().saturating_add(v.byte_len()))
            .sum::<usize>()
            .saturating_add(
                self.pending_v8_records
                    .iter()
                    .map(|(k, v)| k.len().saturating_add(v.byte_len()))
                    .sum::<usize>(),
            )
    }

    pub(crate) fn bump_auto_increment(&mut self, key: &IdbKey) {
        if !self.auto_increment {
            return;
        }
        if let IdbKey::Number(n) = key {
            if n.is_finite() && *n >= 1.0 {
                let floor = n.floor() as u64;
                if floor >= self.next_key {
                    self.next_key = floor.saturating_add(1);
                }
            }
        }
    }
}

/// Pure-Rust backing state for an `IDBDatabase`.
#[derive(Debug, Clone)]
pub(crate) struct DatabaseData {
    pub(crate) name: String,
    pub(crate) version: u64,
    pub(crate) stores: BTreeMap<String, StoreData>,
    /// Preserves object store creation/import order for lossless snapshot export.
    pub(crate) store_order: Vec<String>,
}

impl DatabaseData {
    pub(crate) fn new(name: String, version: u64) -> Self {
        Self {
            name,
            version,
            stores: BTreeMap::new(),
            store_order: Vec::new(),
        }
    }

    pub(crate) fn insert_store(&mut self, store: StoreData) {
        let name = store.name.clone();
        if !self.stores.contains_key(&name) {
            self.store_order.push(name.clone());
        }
        self.stores.insert(name, store);
    }

    pub(crate) fn remove_store(&mut self, name: &str) -> Option<StoreData> {
        let removed = self.stores.remove(name)?;
        self.store_order.retain(|n| n != name);
        Some(removed)
    }

    pub(crate) fn rename_store(
        &mut self,
        old_name: &str,
        new_name: String,
    ) -> Result<(), (&'static str, &'static str)> {
        if self.stores.contains_key(&new_name) {
            return Err((
                "ConstraintError",
                "An object store with that name already exists.",
            ));
        }
        let Some(mut st) = self.stores.remove(old_name) else {
            return Err(("InvalidStateError", "Object store was deleted."));
        };
        st.name = new_name.clone();
        self.stores.insert(new_name.clone(), st);
        for slot in &mut self.store_order {
            if slot == old_name {
                *slot = new_name;
                break;
            }
        }
        Ok(())
    }

    pub(crate) fn byte_len(&self) -> usize {
        self.stores.values().map(StoreData::byte_len).sum()
    }
}

/// Per-isolate IndexedDB registry stored directly in deno_core's `OpState`.
#[derive(Debug, Clone, Default)]
pub struct IdbState {
    pub(crate) databases: BTreeMap<String, DatabaseData>,
    pub(crate) next_tx_id: u64,
}

impl IdbState {
    pub(crate) fn alloc_tx_id(&mut self) -> u64 {
        self.next_tx_id = self.next_tx_id.wrapping_add(1).max(1);
        self.next_tx_id
    }

    pub(crate) fn total_bytes(&self) -> usize {
        self.databases.values().map(DatabaseData::byte_len).sum()
    }

    pub(crate) fn clear(&mut self) {
        self.databases.clear();
    }
}

fn shared_idb_handle_from_op_state(op_state: &OpState) -> Option<Arc<Mutex<IdbState>>> {
    let binding = op_state.try_borrow::<TabContextBinding>()?;
    let origin = op_state
        .try_borrow::<DomState>()
        .and_then(|d| d.base_url.as_ref().map(|u| normalize_origin(u.as_str())))
        .or_else(|| {
            binding
                .context
                .get_inbox(&binding.tab_id)
                .map(|i| i.origin())
        })
        .unwrap_or_else(|| "null".to_string());
    if origin.is_empty() || origin == "null" {
        return None;
    }
    Some(binding.context.indexed_db_for_origin(&origin))
}

fn shared_idb_handle(scope: &v8::PinScope) -> Option<Arc<Mutex<IdbState>>> {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    shared_idb_handle_from_op_state(&borrowed)
}

/// Borrow `IdbState` immutably from either the shared multi-tab `BrowserContext`
/// (dropping `OpState` and `L3` before locking `L4`) or local `OpState`.
pub(crate) fn with_idb<R>(scope: &v8::PinScope, f: impl FnOnce(&IdbState) -> R) -> Option<R> {
    if let Some(shared) = shared_idb_handle(scope) {
        let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        return Some(f(&guard));
    }
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    let idb = borrowed.try_borrow::<IdbState>()?;
    Some(f(idb))
}

/// Borrow `IdbState` mutably from either the shared multi-tab `BrowserContext`
/// (dropping `OpState` and `L3` before locking `L4`) or local `OpState`.
pub(crate) fn with_idb_mut<R>(scope: &v8::PinScope, f: impl FnOnce(&mut IdbState) -> R) -> R {
    if let Some(shared) = shared_idb_handle(scope) {
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        return f(&mut guard);
    }
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if !borrowed.has::<IdbState>() {
        borrowed.put(IdbState::default());
    }
    let idb = borrowed.borrow_mut::<IdbState>();
    f(idb)
}

pub(crate) fn clear_local_idb_only(scope: &v8::PinScope) {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if let Some(idb) = borrowed.try_borrow_mut::<IdbState>() {
        idb.clear();
    }
}

// ============================================================================
// Pure-Rust JSON Snapshot Export & Import
// ============================================================================

fn encode_key_json(key: &IdbKey) -> serde_json::Value {
    match key {
        IdbKey::Number(n) => {
            if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n <= (i64::MAX as f64) {
                serde_json::Value::Number(serde_json::Number::from(*n as i64))
            } else {
                serde_json::Number::from_f64(*n)
                    .map(serde_json::Value::Number)
                    .unwrap_or(serde_json::Value::Null)
            }
        }
        IdbKey::String(s) => serde_json::Value::String(s.clone()),
        IdbKey::Date(ms) => serde_json::json!({ KEY_DATE_TAG: ms }),
        IdbKey::Binary(bytes) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            serde_json::json!({ KEY_BIN_TAG: b64 })
        }
        IdbKey::Array(items) => {
            serde_json::Value::Array(items.iter().map(encode_key_json).collect())
        }
    }
}

enum DecodedKey {
    Ready(IdbKey),
    LegacyV8Wire(Vec<u8>),
}

fn decode_key_json(val: &serde_json::Value, depth: usize) -> Option<DecodedKey> {
    if depth > super::key::MAX_KEY_DEPTH {
        return None;
    }
    match val {
        serde_json::Value::Number(n) => Some(DecodedKey::Ready(IdbKey::number(n.as_f64()?)?)),
        serde_json::Value::String(s) => Some(DecodedKey::Ready(IdbKey::String(s.clone()))),
        serde_json::Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                match decode_key_json(item, depth + 1)? {
                    DecodedKey::Ready(k) => out.push(k),
                    DecodedKey::LegacyV8Wire(_) => return None,
                }
            }
            Some(DecodedKey::Ready(IdbKey::Array(out)))
        }
        serde_json::Value::Object(map) if map.len() == 1 => {
            if let Some(ms) = map.get(KEY_DATE_TAG).and_then(serde_json::Value::as_f64) {
                return Some(DecodedKey::Ready(IdbKey::date(ms)?));
            }
            if let Some(b64) = map.get(KEY_BIN_TAG).and_then(serde_json::Value::as_str) {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64.as_bytes())
                    .ok()?;
                return Some(DecodedKey::Ready(IdbKey::Binary(bytes)));
            }
            if let Some(b64) = map
                .get(WIRE_ENVELOPE_KEY)
                .and_then(serde_json::Value::as_str)
            {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64.as_bytes())
                    .ok()?;
                return Some(DecodedKey::LegacyV8Wire(bytes));
            }
            None
        }
        _ => None,
    }
}

fn encode_value_json(val: &StoredValue) -> serde_json::Value {
    match val {
        StoredValue::V8Bytes(bytes) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            serde_json::json!({ WIRE_ENVELOPE_KEY: b64 })
        }
        StoredValue::Json(v) => v.clone(),
    }
}

fn decode_value_json(val: &serde_json::Value) -> StoredValue {
    if let serde_json::Value::Object(map) = val {
        if map.len() == 1 {
            if let Some(b64) = map
                .get(WIRE_ENVELOPE_KEY)
                .and_then(serde_json::Value::as_str)
            {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes())
                {
                    if bytes.len() <= MAX_VALUE_BYTES {
                        return StoredValue::V8Bytes(bytes);
                    }
                }
            }
        }
    }
    StoredValue::Json(val.clone())
}

fn encode_key_path_json(kp: &Option<KeyPath>) -> serde_json::Value {
    match kp {
        None => serde_json::Value::Null,
        Some(KeyPath::Single(s)) => serde_json::Value::String(s.clone()),
        Some(KeyPath::Multi(arr)) => serde_json::Value::Array(
            arr.iter()
                .map(|s| serde_json::Value::String(s.clone()))
                .collect(),
        ),
    }
}

fn decode_key_path_json(val: Option<&serde_json::Value>) -> Option<KeyPath> {
    match val {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(KeyPath::Single(s.clone())),
        Some(serde_json::Value::Array(arr)) => {
            let items: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect();
            if items.is_empty() {
                None
            } else {
                Some(KeyPath::Multi(items))
            }
        }
        _ => None,
    }
}

fn eval_json_path<'a>(val: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    if path.is_empty() {
        return Some(val);
    }
    let mut cur = val;
    for seg in path.split('.') {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn json_to_idb_key(val: &serde_json::Value, depth: usize) -> Option<IdbKey> {
    if depth > super::key::MAX_KEY_DEPTH {
        return None;
    }
    match val {
        serde_json::Value::Number(n) => IdbKey::number(n.as_f64()?),
        serde_json::Value::String(s) => Some(IdbKey::String(s.clone())),
        serde_json::Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(json_to_idb_key(item, depth + 1)?);
            }
            Some(IdbKey::Array(out))
        }
        _ => None,
    }
}

fn extract_index_keys_from_json(
    val: &serde_json::Value,
    key_path: &KeyPath,
    multi_entry: bool,
) -> Vec<IdbKey> {
    match key_path {
        KeyPath::Single(p) => {
            let Some(found) = eval_json_path(val, p) else {
                return Vec::new();
            };
            if multi_entry {
                if let serde_json::Value::Array(arr) = found {
                    let mut out = Vec::new();
                    for elem in arr {
                        if let Some(k) = json_to_idb_key(elem, 0) {
                            if !out.contains(&k) {
                                out.push(k);
                            }
                        }
                    }
                    return out;
                }
            }
            json_to_idb_key(found, 0).into_iter().collect()
        }
        KeyPath::Multi(paths) => {
            let mut keys = Vec::with_capacity(paths.len());
            for p in paths {
                let Some(found) = eval_json_path(val, p) else {
                    return Vec::new();
                };
                let Some(k) = json_to_idb_key(found, 0) else {
                    return Vec::new();
                };
                keys.push(k);
            }
            vec![IdbKey::Array(keys)]
        }
    }
}

/// Export an [`IdbState`] directly to JSON (`{"version": 1, "databases": [...]}`).
pub fn export_idb_state(idb: &IdbState) -> serde_json::Value {
    let mut databases = Vec::with_capacity(idb.databases.len());
    for db in idb.databases.values() {
        let mut stores = Vec::with_capacity(db.stores.len());
        for store in db.store_order.iter().filter_map(|n| db.stores.get(n)) {
            let indexes: Vec<serde_json::Value> = store
                .indexes
                .values()
                .map(|idx| {
                    serde_json::json!({
                        "name": idx.name,
                        "keyPath": encode_key_path_json(&idx.key_path),
                        "unique": idx.unique,
                        "multiEntry": idx.multi_entry,
                    })
                })
                .collect();
            let mut records: Vec<serde_json::Value> =
                Vec::with_capacity(store.records.len() + store.pending_v8_records.len());
            for (k, v) in &store.records {
                records.push(serde_json::json!({
                    "key": encode_key_json(k),
                    "value": encode_value_json(v),
                }));
            }
            for (raw_k, v) in &store.pending_v8_records {
                let b64 = base64::engine::general_purpose::STANDARD.encode(raw_k);
                records.push(serde_json::json!({
                    "key": { WIRE_ENVELOPE_KEY: b64 },
                    "value": encode_value_json(v),
                }));
            }
            stores.push(serde_json::json!({
                "name": store.name,
                "keyPath": encode_key_path_json(&store.key_path),
                "autoIncrement": store.auto_increment,
                "nextKey": store.next_key,
                "indexes": indexes,
                "records": records,
            }));
        }
        databases.push(serde_json::json!({
            "name": db.name,
            "version": db.version,
            "stores": stores,
        }));
    }
    serde_json::json!({
        "version": 1,
        "databases": databases,
    })
}

/// Export all in-memory IndexedDB databases, stores, indexes, and records from
/// `OpState` (or the bound multi-tab `SharedBrowserContext` origin) as JSON.
pub fn export_state(op_state: &OpState) -> serde_json::Value {
    if let Some(shared) = shared_idb_handle_from_op_state(op_state) {
        let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        return export_idb_state(&guard);
    }
    let Some(idb) = op_state.try_borrow::<IdbState>() else {
        return serde_json::json!({ "version": 1, "databases": [] });
    };
    export_idb_state(idb)
}

/// Import a serialized IndexedDB JSON snapshot directly into an [`IdbState`].
pub fn import_idb_state(state: &mut IdbState, snapshot: &serde_json::Value) -> Result<(), String> {
    let Some(obj) = snapshot.as_object() else {
        return Err("IndexedDB snapshot must be a JSON object".to_string());
    };
    let mut new_dbs: BTreeMap<String, DatabaseData> = BTreeMap::new();
    let mut total_bytes: usize = 0;

    if let Some(dbs) = obj.get("databases").and_then(serde_json::Value::as_array) {
        for db_spec in dbs.iter().take(MAX_DATABASES) {
            let Some(db_obj) = db_spec.as_object() else {
                continue;
            };
            let Some(db_name) = db_obj.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let version = db_obj
                .get("version")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1)
                .max(1);
            let mut db = DatabaseData::new(db_name.to_string(), version);
            if let Some(store_specs) = db_obj.get("stores").and_then(serde_json::Value::as_array) {
                for st_spec in store_specs.iter().take(MAX_STORES_PER_DB) {
                    let Some(st_obj) = st_spec.as_object() else {
                        continue;
                    };
                    let Some(st_name) = st_obj.get("name").and_then(serde_json::Value::as_str)
                    else {
                        continue;
                    };
                    // Guard against duplicate store names in malformed snapshots.
                    if db.stores.contains_key(st_name) {
                        continue;
                    }
                    let key_path = decode_key_path_json(st_obj.get("keyPath"));
                    let auto_inc = st_obj
                        .get("autoIncrement")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    let mut store = StoreData::new(st_name.to_string(), key_path, auto_inc);
                    if let Some(nk) = st_obj.get("nextKey").and_then(serde_json::Value::as_u64) {
                        if nk >= 1 {
                            store.next_key = nk;
                        }
                    }
                    if let Some(idx_specs) =
                        st_obj.get("indexes").and_then(serde_json::Value::as_array)
                    {
                        for idx_spec in idx_specs.iter().take(MAX_INDEXES_PER_STORE) {
                            if let Some(s) = idx_spec.as_str() {
                                store.indexes.entry(s.to_string()).or_insert_with(|| {
                                    IndexData::new(s.to_string(), None, false, false)
                                });
                            } else if let Some(idx_obj) = idx_spec.as_object() {
                                if let Some(iname) =
                                    idx_obj.get("name").and_then(serde_json::Value::as_str)
                                {
                                    let ikp = decode_key_path_json(idx_obj.get("keyPath"));
                                    let unique = idx_obj
                                        .get("unique")
                                        .and_then(serde_json::Value::as_bool)
                                        .unwrap_or(false);
                                    let multi = idx_obj
                                        .get("multiEntry")
                                        .and_then(serde_json::Value::as_bool)
                                        .unwrap_or(false);
                                    store.indexes.entry(iname.to_string()).or_insert_with(|| {
                                        IndexData::new(iname.to_string(), ikp, unique, multi)
                                    });
                                }
                            }
                        }
                    }
                    let mut has_v8_records = false;
                    if let Some(rec_specs) =
                        st_obj.get("records").and_then(serde_json::Value::as_array)
                    {
                        for rec in rec_specs.iter().take(MAX_RECORDS_PER_STORE) {
                            let Some(rec_obj) = rec.as_object() else {
                                continue;
                            };
                            let Some(raw_key) = rec_obj.get("key") else {
                                continue;
                            };
                            let raw_val = rec_obj.get("value").unwrap_or(&serde_json::Value::Null);
                            let stored_val = decode_value_json(raw_val);
                            let entry_bytes = stored_val.byte_len();
                            if total_bytes.saturating_add(entry_bytes) > MAX_TOTAL_IDB_BYTES {
                                break;
                            }
                            match decode_key_json(raw_key, 0) {
                                Some(DecodedKey::Ready(key)) => {
                                    total_bytes = total_bytes
                                        .saturating_add(key.byte_len())
                                        .saturating_add(entry_bytes);
                                    store.bump_auto_increment(&key);
                                    match &stored_val {
                                        StoredValue::V8Bytes(_) => has_v8_records = true,
                                        StoredValue::Json(jv) => {
                                            for idx in store.indexes.values_mut() {
                                                if let Some(ref kp) = idx.key_path {
                                                    let iks = extract_index_keys_from_json(
                                                        jv,
                                                        kp,
                                                        idx.multi_entry,
                                                    );
                                                    idx.insert_keys(&iks, &key);
                                                }
                                            }
                                        }
                                    }
                                    store.records.insert(key, stored_val);
                                }
                                Some(DecodedKey::LegacyV8Wire(raw_k_bytes)) => {
                                    has_v8_records = true;
                                    total_bytes = total_bytes
                                        .saturating_add(raw_k_bytes.len())
                                        .saturating_add(entry_bytes);
                                    store.pending_v8_records.push((raw_k_bytes, stored_val));
                                }
                                None => {}
                            }
                        }
                    }
                    if has_v8_records {
                        for idx in store.indexes.values_mut() {
                            idx.dirty = true;
                        }
                    }
                    db.insert_store(store);
                }
            }
            new_dbs.insert(db_name.to_string(), db);
        }
    }

    state.databases = new_dbs;
    Ok(())
}

/// Import a serialized IndexedDB JSON snapshot into `OpState` (or the bound
/// multi-tab `SharedBrowserContext` origin), replacing existing databases.
pub fn import_state(op_state: &mut OpState, snapshot: &serde_json::Value) -> Result<(), String> {
    if let Some(shared) = shared_idb_handle_from_op_state(op_state) {
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        return import_idb_state(&mut guard, snapshot);
    }
    if !op_state.has::<IdbState>() {
        op_state.put(IdbState::default());
    }
    let state = op_state.borrow_mut::<IdbState>();
    import_idb_state(state, snapshot)
}

/// Return estimated in-memory IndexedDB usage in bytes for `StorageManager.estimate()`.
pub fn estimated_usage_bytes(op_state: &OpState) -> u64 {
    if let Some(shared) = shared_idb_handle_from_op_state(op_state) {
        let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        return guard.total_bytes() as u64;
    }
    op_state
        .try_borrow::<IdbState>()
        .map_or(0, |s| s.total_bytes() as u64)
}
