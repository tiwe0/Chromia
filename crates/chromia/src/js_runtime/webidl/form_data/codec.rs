//! Backing data model, `Blob` -> `File` entry normalization, `<form>` element
//! extraction, `v8::Private` blob slot storage (zero `v8::Global` roots), and
//! Chrome-compatible `multipart/form-data` serialization for native `FormData`.

use crate::js_runtime::webidl::blob::{blob_bytes_and_type, file_list_items, file_name, new_file};
use crate::js_runtime::webidl::builder::{
    get_opt_string, get_prop, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use rand::RngExt;
use std::cell::RefCell;
use std::rc::Rc;

const FD_BLOBS_PRIVATE_KEY: &str = "__bo_fd_blobs__";
const BASE62_ALPHABET: &[u8; 62] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Value stored inside a [`FormDataEntry`].
///
/// `Blob`/`File` references are stored by `u32` slot index inside a `v8::Private`
/// backing object attached directly to the `FormData` JS wrapper (no strong
/// `v8::Global` roots, so cyclic JS references like `fd.get('f')._fd = fd` are
/// cleanly collected by V8 GC).
#[derive(Clone)]
pub enum FormDataValue {
    String(String),
    BlobSlot(u32),
}

/// Single `(name, value)` pair in a [`FormDataData`] entry list.
#[derive(Clone)]
pub struct FormDataEntry {
    pub name: String,
    pub value: FormDataValue,
}

/// Internal Rust backing state for a native `FormData` object (POD-only; zero
/// strong V8 handles).
#[derive(Default)]
pub struct FormDataData {
    pub entries: Vec<FormDataEntry>,
    next_blob_slot: u32,
}

impl FormDataData {
    /// Allocate a unique non-zero blob slot index.
    pub(crate) fn alloc_blob_slot(&mut self) -> u32 {
        self.next_blob_slot = self.next_blob_slot.wrapping_add(1);
        if self.next_blob_slot == 0 {
            self.next_blob_slot = 1;
        }
        self.next_blob_slot
    }

    /// Convert an entry value back into a local V8 value using the wrapper's
    /// private blob table.
    pub(super) fn value_to_v8<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<v8::Object>,
        val: &FormDataValue,
    ) -> Option<v8::Local<'s, v8::Value>> {
        match val {
            FormDataValue::String(s) => v8_str(scope, s).map(Into::into),
            FormDataValue::BlobSlot(slot) => get_blob_slot(scope, wrapper, *slot).map(Into::into),
        }
    }
}

fn fd_blobs_key<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Private>> {
    let name = v8_str(scope, FD_BLOBS_PRIVATE_KEY)?;
    Some(v8::Private::for_api(scope, Some(name)))
}

fn get_or_create_blobs_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = fd_blobs_key(scope)?;
    if let Some(existing) = wrapper.get_private(scope, key)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let null_proto = v8::null(scope).into();
    let map = v8::Object::with_prototype_and_properties(scope, null_proto, &[], &[]);
    let _ = wrapper.set_private(scope, key, map.into());
    Some(map)
}

/// Store a `Blob`/`File` object at `slot` inside `wrapper`'s private blob table.
pub(crate) fn set_blob_slot(
    scope: &mut v8::PinScope,
    wrapper: v8::Local<v8::Object>,
    slot: u32,
    blob: v8::Local<v8::Object>,
) {
    if let Some(map) = get_or_create_blobs_map(scope, wrapper) {
        let _ = map.set_index(scope, slot, blob.into());
    }
}

/// Look up a `Blob`/`File` object at `slot` inside `wrapper`'s private blob table.
pub(crate) fn get_blob_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<v8::Object>,
    slot: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = fd_blobs_key(scope)?;
    let map_val = wrapper.get_private(scope, key)?;
    let map = v8::Local::<v8::Object>::try_from(map_val).ok()?;
    let val = map.get_index(scope, slot)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

/// Remove a `Blob`/`File` reference at `slot` so replaced/deleted entries can
/// be collected immediately by V8 GC.
pub(super) fn delete_blob_slot(
    scope: &mut v8::PinScope,
    wrapper: v8::Local<v8::Object>,
    slot: u32,
) {
    let Some(key) = fd_blobs_key(scope) else {
        return;
    };
    let Some(map_val) = wrapper.get_private(scope, key) else {
        return;
    };
    if let Ok(map) = v8::Local::<v8::Object>::try_from(map_val) {
        let _ = map.delete_index(scope, slot);
    }
}

/// Construct a fresh native `FormData` instance populated with `entries` (each
/// string or local `Blob`/`File` object stored in the wrapper's private table).
pub(crate) fn new_form_data_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entries: Vec<(String, ParsedFormValue<'s>)>,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = Rc::new(RefCell::new(FormDataData::default()));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::FormData, Rc::clone(&data))?;
    for (name, val) in entries {
        let entry_val = match val {
            ParsedFormValue::String(s) => FormDataValue::String(s),
            ParsedFormValue::Blob(blob_obj) => {
                let slot = data.borrow_mut().alloc_blob_slot();
                set_blob_slot(scope, obj, slot, blob_obj);
                FormDataValue::BlobSlot(slot)
            }
        };
        data.borrow_mut().entries.push(FormDataEntry {
            name,
            value: entry_val,
        });
    }
    Some(obj)
}

/// Temporary local value used while constructing a [`FormData`] object from
/// parsed multipart/urlencoded payloads.
pub(crate) enum ParsedFormValue<'s> {
    String(String),
    Blob(v8::Local<'s, v8::Object>),
}

/// Returns `true` if `val` is a `Blob` (native WebIDL `Blob`/`File`, or an
/// instance of `globalThis.Blob`).
pub(crate) fn is_blob_value(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    if WebIdlStore::is_instance(scope, val, InterfaceId::Blob) {
        return true;
    }
    let global = scope.get_current_context().global(scope);
    let Some(ctor_val) = get_prop(scope, global, "Blob") else {
        return false;
    };
    let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
        return false;
    };
    val.instance_of(scope, ctor_obj).unwrap_or(false)
}

/// Returns `true` if `val` is a `File` (native WebIDL `File`, or an instance
/// of `globalThis.File`).
fn is_file_value(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    if WebIdlStore::is_instance(scope, val, InterfaceId::File) {
        return true;
    }
    let global = scope.get_current_context().global(scope);
    let Some(ctor_val) = get_prop(scope, global, "File") else {
        return false;
    };
    let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
        return false;
    };
    val.instance_of(scope, ctor_obj).unwrap_or(false)
}

/// Per WHATWG XHR §5.1 ("create an entry"), normalize a `Blob`/`File` entry:
/// - If `val` is already a `File` and `filename` is `None`, return it as-is.
/// - Otherwise construct a native `File` carrying the blob's bytes & MIME type
///   with `filename.unwrap_or("blob")`.
fn normalize_blob_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Object>,
    filename: Option<&str>,
) -> v8::Local<'s, v8::Object> {
    if filename.is_none() && is_file_value(scope, val.into()) {
        return val;
    }
    let effective_name = filename.unwrap_or("blob").to_string();
    if let Some((bytes, mime)) = blob_bytes_and_type(scope, val.into()) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as f64)
            .unwrap_or(0.0);
        if let Some(file_obj) = new_file(scope, bytes, effective_name, mime, now_ms) {
            return file_obj;
        }
    }
    val
}

/// Parse `(name, value, filename?)` arguments for `append` / `set` BEFORE
/// borrowing `FormDataData`, so re-entrant JS `toString()` / `valueOf()`
/// callbacks on user arguments never observe an active `RefCell` borrow.
pub(super) fn parse_entry_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &str,
) -> Option<(String, ParsedFormValue<'s>)> {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'FormData': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return None;
    }
    let name = to_rust_string(scope, args.get(0))?;
    let val = args.get(1);
    let has_filename = args.length() >= 3 && !args.get(2).is_undefined();

    if is_blob_value(scope, val) {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
            return None;
        };
        let filename = if has_filename {
            Some(to_rust_string(scope, args.get(2))?)
        } else {
            None
        };
        let normalized = normalize_blob_entry(scope, obj, filename.as_deref());
        Some((name, ParsedFormValue::Blob(normalized)))
    } else {
        if has_filename {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute '{method}' on 'FormData': parameter 2 is not of type 'Blob'."
                ),
            );
            return None;
        }
        let s = to_rust_string(scope, val)?;
        Some((name, ParsedFormValue::String(s)))
    }
}

/// Populate `FormDataData` from an optional DOM `<form>`-like element by
/// reading named controls from `form.elements` (best-effort tolerance).
pub(super) fn populate_from_form_element(
    scope: &mut v8::PinScope,
    wrapper: v8::Local<v8::Object>,
    data: &mut FormDataData,
    form_obj: v8::Local<v8::Object>,
) {
    let Some(elements_val) = get_prop(scope, form_obj, "elements") else {
        return;
    };
    let Ok(elements_obj) = v8::Local::<v8::Object>::try_from(elements_val) else {
        return;
    };
    let len = get_prop(scope, elements_obj, "length")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    for i in 0..len {
        let Some(ctrl_val) = elements_obj.get_index(scope, i) else {
            continue;
        };
        let Ok(ctrl) = v8::Local::<v8::Object>::try_from(ctrl_val) else {
            continue;
        };
        let disabled = get_prop(scope, ctrl, "disabled").is_some_and(|v| v.boolean_value(scope));
        if disabled {
            continue;
        }
        let Some(name) = get_opt_string(scope, ctrl, "name") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let ctrl_type = get_opt_string(scope, ctrl, "type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(ctrl_type.as_str(), "checkbox" | "radio") {
            let checked = get_prop(scope, ctrl, "checked").is_some_and(|v| v.boolean_value(scope));
            if !checked {
                continue;
            }
        }
        if matches!(ctrl_type.as_str(), "submit" | "button" | "reset") {
            continue;
        }
        if ctrl_type == "file" {
            let mut appended = 0usize;
            if let Some(files_val) = get_prop(scope, ctrl, "files") {
                if let Some(files) = file_list_items(scope, files_val) {
                    for file_obj in files {
                        if is_blob_value(scope, file_obj.into()) {
                            let normalized = normalize_blob_entry(scope, file_obj, None);
                            let slot = data.alloc_blob_slot();
                            set_blob_slot(scope, wrapper, slot, normalized);
                            data.entries.push(FormDataEntry {
                                name: name.clone(),
                                value: FormDataValue::BlobSlot(slot),
                            });
                            appended += 1;
                        }
                    }
                } else if let Ok(files_obj) = v8::Local::<v8::Object>::try_from(files_val) {
                    let flen = get_prop(scope, files_obj, "length")
                        .and_then(|v| v.uint32_value(scope))
                        .unwrap_or(0);
                    for j in 0..flen {
                        if let Some(item) = files_obj.get_index(scope, j)
                            && is_blob_value(scope, item)
                            && let Ok(file_obj) = v8::Local::<v8::Object>::try_from(item)
                        {
                            let normalized = normalize_blob_entry(scope, file_obj, None);
                            let slot = data.alloc_blob_slot();
                            set_blob_slot(scope, wrapper, slot, normalized);
                            data.entries.push(FormDataEntry {
                                name: name.clone(),
                                value: FormDataValue::BlobSlot(slot),
                            });
                            appended += 1;
                        }
                    }
                }
            }
            if appended == 0 {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as f64)
                    .unwrap_or(0.0);
                if let Some(empty_file) = new_file(
                    scope,
                    Vec::new(),
                    String::new(),
                    "application/octet-stream".to_string(),
                    now_ms,
                ) {
                    let slot = data.alloc_blob_slot();
                    set_blob_slot(scope, wrapper, slot, empty_file);
                    data.entries.push(FormDataEntry {
                        name,
                        value: FormDataValue::BlobSlot(slot),
                    });
                }
            }
            continue;
        }
        let value = get_opt_string(scope, ctrl, "value").unwrap_or_default();
        data.entries.push(FormDataEntry {
            name,
            value: FormDataValue::String(value),
        });
    }
}

/// Generate a Chrome-authentic multipart boundary:
/// `----WebKitFormBoundary<16 base62 chars>`.
fn generate_webkit_boundary() -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(38);
    out.push_str("----WebKitFormBoundary");
    for _ in 0..16 {
        let idx = (rng.random::<u8>() as usize) % BASE62_ALPHABET.len();
        out.push(BASE62_ALPHABET[idx] as char);
    }
    out
}

/// Serialize cloned `FormData` entries to `multipart/form-data` bytes and
/// return `(body_bytes, content_type_header)` for Fetch `Request` / `Response`
/// bodies (accepts a cloned slice so callers hold zero `RefCell` borrows
/// across V8 property reads).
pub(crate) fn serialize_multipart(
    scope: &mut v8::PinScope,
    wrapper: v8::Local<v8::Object>,
    entries: &[FormDataEntry],
    read_blob: impl Fn(&mut v8::PinScope, v8::Local<v8::Value>) -> Option<(Vec<u8>, String)>,
) -> (Vec<u8>, String) {
    let boundary = generate_webkit_boundary();
    let mut out = Vec::new();
    for entry in entries {
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"\r\n");
        let escaped_name = escape_disposition_param(&entry.name);
        match &entry.value {
            FormDataValue::String(s) => {
                out.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{escaped_name}\"\r\n\r\n")
                        .as_bytes(),
                );
                out.extend_from_slice(s.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            FormDataValue::BlobSlot(slot) => {
                let Some(obj) = get_blob_slot(scope, wrapper, *slot) else {
                    continue;
                };
                let filename = file_name(scope, obj.into())
                    .or_else(|| get_opt_string(scope, obj, "name").filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| "blob".to_string());
                let escaped_fn = escape_disposition_param(&filename);
                let (bytes, ct) = read_blob(scope, obj.into()).unwrap_or_else(|| {
                    let ct = get_opt_string(scope, obj, "type").unwrap_or_default();
                    (Vec::new(), ct)
                });
                let content_type = if ct.is_empty() {
                    "application/octet-stream"
                } else {
                    &ct
                };
                out.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{escaped_name}\"; filename=\"{escaped_fn}\"\r\n\
                         Content-Type: {content_type}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                out.extend_from_slice(&bytes);
                out.extend_from_slice(b"\r\n");
            }
        }
    }
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(b"--\r\n");
    let content_type = format!("multipart/form-data; boundary={boundary}");
    (out, content_type)
}

fn escape_disposition_param(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            '"' => out.push_str("%22"),
            other => out.push(other),
        }
    }
    out
}
