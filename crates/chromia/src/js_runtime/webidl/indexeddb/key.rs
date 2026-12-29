//! W3C IndexedDB 3.0 Key model, comparison ordering, key-path extraction and
//! injection, and native `IDBKeyRange` interface (`InterfaceId::IdbKeyRange`).
//!
//! Ordering per W3C IndexedDB §2.4:
//! `Number < Date < String (UTF-16 code units) < Binary (bytes) < Array`.
//!
//! Safety invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero `v8::Global`, zero `get_backing_store`.
//! - Binary keys copied via `ArrayBufferView::copy_contents` with strict cap.
//! - Array key conversion tracks visited ancestors (`MAX_KEY_DEPTH = 64`) to
//!   reject cyclic arrays with `DataError` instead of recursing indefinitely.
//! - Key injection refuses `__proto__` / `constructor` / `prototype` segments.

use std::cmp::Ordering;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    throw_dom_exception, to_rust_string, try_get_prop, v8_str,
};

/// Maximum nesting depth permitted in compound Array keys.
pub(crate) const MAX_KEY_DEPTH: usize = 64;
/// Maximum elements permitted inside a single Array key.
pub(crate) const MAX_KEY_ARRAY_LEN: usize = 4_096;
/// Maximum byte length permitted for a single Binary key (4 MiB).
pub(crate) const MAX_KEY_BYTES: usize = 4 * 1024 * 1024;

/// Normalized W3C IndexedDB key value.
#[derive(Debug, Clone)]
pub(crate) enum IdbKey {
    /// Finite non-NaN IEEE-754 double (`-0.0` normalized to `+0.0`).
    Number(f64),
    /// Finite non-NaN epoch milliseconds (`-0.0` normalized to `+0.0`).
    Date(f64),
    /// JavaScript string compared by UTF-16 code units.
    String(String),
    /// Binary key (`ArrayBuffer` / `ArrayBufferView`) compared lexicographically.
    Binary(Vec<u8>),
    /// Compound array key compared element-wise.
    Array(Vec<IdbKey>),
}

impl IdbKey {
    pub(crate) fn number(v: f64) -> Option<Self> {
        if v.is_nan() {
            return None;
        }
        Some(Self::Number(if v == 0.0 { 0.0 } else { v }))
    }

    pub(crate) fn date(ms: f64) -> Option<Self> {
        if ms.is_nan() {
            return None;
        }
        Some(Self::Date(if ms == 0.0 { 0.0 } else { ms }))
    }

    fn type_rank(&self) -> u8 {
        match self {
            Self::Number(_) => 0,
            Self::Date(_) => 1,
            Self::String(_) => 2,
            Self::Binary(_) => 3,
            Self::Array(_) => 4,
        }
    }

    /// Approximate in-memory size in bytes for quota / `StorageManager` accounting.
    pub(crate) fn byte_len(&self) -> usize {
        match self {
            Self::Number(_) | Self::Date(_) => 8,
            Self::String(s) => s.len(),
            Self::Binary(b) => b.len(),
            Self::Array(items) => items.iter().map(Self::byte_len).sum::<usize>() + 16,
        }
    }
}

impl PartialEq for IdbKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for IdbKey {}

impl PartialOrd for IdbKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for IdbKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let rank = self.type_rank().cmp(&other.type_rank());
        if rank != Ordering::Equal {
            return rank;
        }
        match (self, other) {
            (Self::Number(a), Self::Number(b)) | (Self::Date(a), Self::Date(b)) => a.total_cmp(b),
            (Self::String(a), Self::String(b)) => a.encode_utf16().cmp(b.encode_utf16()),
            (Self::Binary(a), Self::Binary(b)) => a.cmp(b),
            (Self::Array(a), Self::Array(b)) => {
                for (ea, eb) in a.iter().zip(b.iter()) {
                    let c = ea.cmp(eb);
                    if c != Ordering::Equal {
                        return c;
                    }
                }
                a.len().cmp(&b.len())
            }
            _ => unreachable!(),
        }
    }
}

/// Key path descriptor on an `IDBObjectStore` or `IDBIndex`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyPath {
    Single(String),
    Multi(Vec<String>),
}

impl KeyPath {
    pub(crate) fn to_v8<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        match self {
            Self::Single(s) => v8_str(scope, s).map(Into::into),
            Self::Multi(list) => {
                let arr = v8::Array::new(scope, list.len() as i32);
                for (i, item) in list.iter().enumerate() {
                    if let Some(s) = v8_str(scope, item) {
                        arr.set_index(scope, i as u32, s.into());
                    }
                }
                Some(arr.into())
            }
        }
    }
}

/// Validate a single dot-separated keyPath string per W3C IndexedDB §2.5.
pub(crate) fn is_valid_key_path_str(path: &str) -> bool {
    if path.is_empty() {
        return true;
    }
    path.split('.').all(is_valid_js_identifier)
}

fn is_valid_js_identifier(seg: &str) -> bool {
    let mut chars = seg.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let start_ok = first == '_' || first == '$' || first.is_alphabetic();
    if !start_ok {
        return false;
    }
    chars.all(|c| c == '_' || c == '$' || c.is_alphanumeric())
}

/// Parse a JS `keyPath` parameter (`null`/`undefined` | string | iterable of strings).
/// Throws `SyntaxError` if the keyPath is invalid, or propagates JS exceptions.
pub(crate) fn parse_key_path(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    allow_null: bool,
    ctx_name: &str,
) -> Result<Option<KeyPath>, ()> {
    if val.is_undefined() || val.is_null() {
        if allow_null {
            return Ok(None);
        }
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{ctx_name}': The keyPath argument contains an invalid key path."
            ),
            "SyntaxError",
        );
        return Err(());
    }
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(val) {
        let len = arr.length() as usize;
        if len == 0 || len > 256 {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute '{ctx_name}': The keyPath argument contains an invalid key path."
                ),
                "SyntaxError",
            );
            return Err(());
        }
        let mut paths = Vec::with_capacity(len);
        for i in 0..len {
            let elem = arr.get_index(scope, i as u32).ok_or(())?;
            let s = to_rust_string(scope, elem).ok_or(())?;
            if !is_valid_key_path_str(&s) {
                throw_dom_exception(
                    scope,
                    &format!(
                        "Failed to execute '{ctx_name}': The keyPath argument contains an invalid key path."
                    ),
                    "SyntaxError",
                );
                return Err(());
            }
            paths.push(s);
        }
        return Ok(Some(KeyPath::Multi(paths)));
    }
    let s = to_rust_string(scope, val).ok_or(())?;
    if !is_valid_key_path_str(&s) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{ctx_name}': The keyPath argument contains an invalid key path."
            ),
            "SyntaxError",
        );
        return Err(());
    }
    Ok(Some(KeyPath::Single(s)))
}

/// Error returned while converting a JS value to an [`IdbKey`].
pub(crate) enum KeyConvErr {
    /// A JS getter threw an exception already pending on `scope`.
    JsException,
    /// Value is not a valid IndexedDB key (`DataError`).
    DataError(&'static str),
}

impl KeyConvErr {
    pub(crate) fn throw_on(self, scope: &mut v8::PinScope, ctx: &str) {
        if let Self::DataError(detail) = self {
            throw_dom_exception(scope, &format!("{ctx}: {detail}"), "DataError");
        }
    }
}

/// Convert a JS value into an [`IdbKey`] per W3C IndexedDB §4.2 "convert a
/// value to a key".
pub(crate) fn v8_to_idb_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Result<IdbKey, KeyConvErr> {
    let mut seen: Vec<v8::Local<'s, v8::Object>> = Vec::new();
    v8_to_idb_key_inner(scope, val, &mut seen, 0)
}

fn v8_to_idb_key_inner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
    depth: usize,
) -> Result<IdbKey, KeyConvErr> {
    if depth > MAX_KEY_DEPTH {
        return Err(KeyConvErr::DataError(
            "The key exceeds maximum array depth.",
        ));
    }
    if val.is_number() {
        let n = val
            .number_value(scope)
            .ok_or(KeyConvErr::DataError("The parameter is not a valid key."))?;
        return IdbKey::number(n).ok_or(KeyConvErr::DataError("The parameter is not a valid key."));
    }
    if val.is_string() {
        let s = val.to_rust_string_lossy(scope);
        return Ok(IdbKey::String(s));
    }
    if let Ok(date) = v8::Local::<v8::Date>::try_from(val) {
        let ms = date.value_of();
        return IdbKey::date(ms).ok_or(KeyConvErr::DataError("The parameter is not a valid key."));
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        if ab.was_detached() {
            return Err(KeyConvErr::DataError("The ArrayBuffer is detached."));
        }
        let len = ab.byte_length();
        if len > MAX_KEY_BYTES {
            return Err(KeyConvErr::DataError("Binary key exceeds maximum size."));
        }
        let mut bytes = vec![0u8; len];
        if len > 0 {
            let u8_view = v8::Uint8Array::new(scope, ab, 0, len)
                .ok_or(KeyConvErr::DataError("Unable to read binary key."))?;
            let copied = u8_view.copy_contents(&mut bytes);
            bytes.truncate(copied);
        }
        return Ok(IdbKey::Binary(bytes));
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        if view.buffer(scope).is_some_and(|ab| ab.was_detached()) {
            return Err(KeyConvErr::DataError(
                "The ArrayBufferView buffer is detached.",
            ));
        }
        let len = view.byte_length();
        if len > MAX_KEY_BYTES {
            return Err(KeyConvErr::DataError("Binary key exceeds maximum size."));
        }
        let mut bytes = vec![0u8; len];
        if len > 0 {
            let copied = view.copy_contents(&mut bytes);
            bytes.truncate(copied);
        }
        return Ok(IdbKey::Binary(bytes));
    }
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(val) {
        let obj: v8::Local<'s, v8::Object> = arr.into();
        if seen.iter().any(|prev| prev.same_value(obj.into())) {
            return Err(KeyConvErr::DataError(
                "The parameter is not a valid key (cyclic array).",
            ));
        }
        let len = arr.length() as usize;
        if len > MAX_KEY_ARRAY_LEN {
            return Err(KeyConvErr::DataError("Array key exceeds maximum length."));
        }
        seen.push(obj);
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let has = v8_str(scope, &i.to_string())
                .and_then(|k| arr.has_own_property(scope, k.into()))
                .unwrap_or(false);
            if !has {
                seen.pop();
                return Err(KeyConvErr::DataError(
                    "The parameter is not a valid key (sparse array).",
                ));
            }
            let Some(elem) = arr.get_index(scope, i as u32) else {
                seen.pop();
                return Err(KeyConvErr::JsException);
            };
            match v8_to_idb_key_inner(scope, elem, seen, depth + 1) {
                Ok(k) => out.push(k),
                Err(e) => {
                    seen.pop();
                    return Err(e);
                }
            }
        }
        seen.pop();
        return Ok(IdbKey::Array(out));
    }
    Err(KeyConvErr::DataError("The parameter is not a valid key."))
}

/// Convert an [`IdbKey`] back into a fresh JS value in the current realm.
pub(crate) fn idb_key_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: &IdbKey,
) -> Option<v8::Local<'s, v8::Value>> {
    match key {
        IdbKey::Number(n) => Some(v8::Number::new(scope, *n).into()),
        IdbKey::Date(ms) => v8::Date::new(scope, *ms).map(Into::into),
        IdbKey::String(s) => v8_str(scope, s).map(Into::into),
        IdbKey::Binary(bytes) => {
            if bytes.is_empty() {
                Some(v8::ArrayBuffer::new(scope, 0).into())
            } else {
                let store =
                    v8::ArrayBuffer::new_backing_store_from_vec(bytes.clone()).make_shared();
                Some(v8::ArrayBuffer::with_backing_store(scope, &store).into())
            }
        }
        IdbKey::Array(items) => {
            let arr = v8::Array::new(scope, items.len() as i32);
            for (i, item) in items.iter().enumerate() {
                let elem = idb_key_to_v8(scope, item)?;
                arr.set_index(scope, i as u32, elem);
            }
            Some(arr.into())
        }
    }
}

/// Evaluate a single dot-separated keyPath against a JS value (returns `Ok(None)`
/// if any segment is missing or not an object).
fn eval_single_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    path: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, KeyConvErr> {
    if path.is_empty() {
        return Ok(Some(val));
    }
    let mut cur = val;
    for seg in path.split('.') {
        if cur.is_string() && seg == "length" {
            let s = v8::Local::<v8::String>::try_from(cur).ok();
            let len = s.map_or(0, |st| st.length()) as f64;
            cur = v8::Number::new(scope, len).into();
            continue;
        }
        let Ok(obj) = v8::Local::<v8::Object>::try_from(cur) else {
            return Ok(None);
        };
        let next = try_get_prop(scope, obj, seg).map_err(|()| KeyConvErr::JsException)?;
        if next.is_undefined() {
            return Ok(None);
        }
        cur = next;
    }
    Ok(Some(cur))
}

/// Extract a key from a JS value using `key_path`. Returns:
/// - `Ok(Some(key))` when extraction succeeded and produced a valid key.
/// - `Ok(None)` when the path was missing (or invalid for non-throwing index extraction).
pub(crate) fn extract_key_from_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    key_path: &KeyPath,
    strict: bool,
) -> Result<Option<IdbKey>, KeyConvErr> {
    match key_path {
        KeyPath::Single(p) => {
            let Some(raw) = eval_single_path(scope, val, p)? else {
                return Ok(None);
            };
            match v8_to_idb_key(scope, raw) {
                Ok(k) => Ok(Some(k)),
                Err(KeyConvErr::JsException) => Err(KeyConvErr::JsException),
                Err(e) => {
                    if strict {
                        Err(e)
                    } else {
                        Ok(None)
                    }
                }
            }
        }
        KeyPath::Multi(paths) => {
            let mut keys = Vec::with_capacity(paths.len());
            for p in paths {
                let Some(raw) = eval_single_path(scope, val, p)? else {
                    return Ok(None);
                };
                match v8_to_idb_key(scope, raw) {
                    Ok(k) => keys.push(k),
                    Err(KeyConvErr::JsException) => return Err(KeyConvErr::JsException),
                    Err(e) => {
                        if strict {
                            return Err(e);
                        }
                        return Ok(None);
                    }
                }
            }
            Ok(Some(IdbKey::Array(keys)))
        }
    }
}

/// Extract index keys from a JS value, supporting `multiEntry: true` (where an
/// Array at the keyPath yields each distinct valid element as an index key).
pub(crate) fn extract_index_keys_from_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    key_path: &KeyPath,
    multi_entry: bool,
) -> Result<Vec<IdbKey>, KeyConvErr> {
    if multi_entry && let KeyPath::Single(p) = key_path {
        let Some(raw) = eval_single_path(scope, val, p)? else {
            return Ok(Vec::new());
        };
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(raw) {
            let len = (arr.length() as usize).min(MAX_KEY_ARRAY_LEN);
            let mut out = Vec::new();
            for i in 0..len {
                let Some(elem) = arr.get_index(scope, i as u32) else {
                    return Err(KeyConvErr::JsException);
                };
                if let Ok(k) = v8_to_idb_key(scope, elem)
                    && !out.contains(&k)
                {
                    out.push(k);
                }
            }
            return Ok(out);
        }
        return Ok(v8_to_idb_key(scope, raw).into_iter().collect());
    }
    Ok(extract_key_from_v8(scope, val, key_path, false)?
        .into_iter()
        .collect())
}

/// Inject an auto-generated key along a single dot-separated `keyPath` into a
/// cloned JS object, strictly refusing prototype-polluting segments.
pub(crate) fn inject_key_into_v8(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    key_path: &KeyPath,
    key: &IdbKey,
) -> bool {
    let KeyPath::Single(path) = key_path else {
        return false;
    };
    if path.is_empty() {
        return false;
    }
    let Ok(mut cur) = v8::Local::<v8::Object>::try_from(val) else {
        return false;
    };
    let parts: Vec<&str> = path.split('.').collect();
    for &seg in &parts[..parts.len() - 1] {
        if matches!(seg, "__proto__" | "constructor" | "prototype") {
            return false;
        }
        let Some(k) = v8_str(scope, seg) else {
            return false;
        };
        let next = cur.get(scope, k.into());
        match next {
            Some(v) if v.is_undefined() || v.is_null() => {
                let child = v8::Object::new(scope);
                let _ = cur.create_data_property(scope, k.into(), child.into());
                cur = child;
            }
            Some(v) => {
                let Ok(obj) = v8::Local::<v8::Object>::try_from(v) else {
                    return false;
                };
                cur = obj;
            }
            None => return false,
        }
    }
    let leaf = parts[parts.len() - 1];
    if matches!(leaf, "__proto__" | "constructor" | "prototype") {
        return false;
    }
    let Some(lk) = v8_str(scope, leaf) else {
        return false;
    };
    let existing = cur.get(scope, lk.into());
    if existing.is_some_and(|v| !v.is_undefined()) {
        return true;
    }
    let Some(kv) = idb_key_to_v8(scope, key) else {
        return false;
    };
    cur.create_data_property(scope, lk.into(), kv)
        .unwrap_or(false)
}
