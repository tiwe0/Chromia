//! Native V8 W3C File API: `Blob`, `File`, and `FileReader`.
//!
//! All constructors, prototype methods, and accessors are genuine
//! `v8::FunctionTemplate` API functions with `v8::Signature` brand checks and
//! zero `unsafe`. Both `Blob` and `File` store `Rc<RefCell<BlobState>>` in
//! [`WebIdlStore`] so `File` inherits `Blob`'s methods seamlessly and peer
//! Rust modules (`URL.createObjectURL`, `Response`, `FormData`) can read raw
//! bytes directly via [`blob_bytes_and_type`].

mod file;
mod file_reader;

use super::builder::{
    get_opt_string, get_prop, make_resolved_promise, require_construct_call, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use super::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub(super) struct FileMeta {
    pub(super) name: String,
    pub(super) last_modified: f64,
    pub(super) webkit_relative_path: String,
}

/// Shared Rust backing state for native `Blob` and `File` instances.
pub(crate) struct BlobState {
    pub(super) bytes: Vec<u8>,
    pub(super) mime_type: String,
    pub(super) file_meta: Option<FileMeta>,
}

// ============================================================================
// Public Rust helpers for peer Wave 1 modules (URL, FormData, Request/Response)
// ============================================================================

/// Read the raw bytes and normalized MIME type from any native `Blob` or
/// `File` instance without JS glue.
pub fn blob_bytes_and_type(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<(Vec<u8>, String)> {
    let rc = WebIdlStore::clone_rc::<BlobState>(scope, val, InterfaceId::Blob)?;
    let st = rc.borrow();
    Some((st.bytes.clone(), st.mime_type.clone()))
}

/// Read the file name from a native `File` instance (`None` for plain `Blob`
/// or non-File values).
pub fn file_name(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    let rc = WebIdlStore::clone_rc::<BlobState>(scope, val, InterfaceId::File)?;
    let st = rc.borrow();
    st.file_meta.as_ref().map(|m| m.name.clone())
}

/// Read the `lastModified` timestamp directly from a native `File`'s internal
/// Rust state without invoking JS property getters.
pub(crate) fn file_last_modified(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<f64> {
    let rc = WebIdlStore::clone_rc::<BlobState>(scope, val, InterfaceId::File)?;
    let st = rc.borrow();
    st.file_meta.as_ref().map(|m| m.last_modified)
}

/// Construct a native `Blob` instance directly from Rust bytes and MIME type.
pub fn new_blob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
    mime_type: String,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(BlobState {
        bytes,
        mime_type: normalize_mime_type(&mime_type),
        file_meta: None,
    }));
    WebIdlStore::new_instance(scope, InterfaceId::Blob, state)
}

/// Construct a native `File` instance directly from Rust bytes and metadata.
pub fn new_file<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
    name: String,
    mime_type: String,
    last_modified: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(BlobState {
        bytes,
        mime_type: normalize_mime_type(&mime_type),
        file_meta: Some(FileMeta {
            name,
            last_modified,
            webkit_relative_path: String::new(),
        }),
    }));
    WebIdlStore::new_instance(scope, InterfaceId::File, state)
}

// ============================================================================
// Pure-Rust W3C File API helpers
// ============================================================================

/// W3C File API §3.1 MIME type normalization: if any character falls outside
/// ASCII 0x20..=0x7E, return `""`; otherwise ASCII-lowercase.
fn normalize_mime_type(raw: &str) -> String {
    if raw.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        raw.to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// Convert `\r\n`, `\r`, and `\n` to platform native line endings.
fn convert_line_endings_native(input: &str) -> String {
    #[cfg(windows)]
    const NATIVE_EOL: &str = "\r\n";
    #[cfg(not(windows))]
    const NATIVE_EOL: &str = "\n";

    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push_str(NATIVE_EOL);
        } else if ch == '\n' {
            out.push_str(NATIVE_EOL);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Allocate a fresh V8 `ArrayBuffer` initialized with a copy of `bytes`.
pub(super) fn vec_to_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> v8::Local<'s, v8::ArrayBuffer> {
    if bytes.is_empty() {
        return v8::ArrayBuffer::new(scope, 0);
    }
    let backing = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    v8::ArrayBuffer::with_backing_store(scope, &backing)
}

/// Allocate a fresh V8 `Uint8Array` backed by a copy of `bytes`.
fn vec_to_uint8_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> Option<v8::Local<'s, v8::Uint8Array>> {
    let len = bytes.len();
    let ab = vec_to_array_buffer(scope, bytes);
    v8::Uint8Array::new(scope, ab, 0, len)
}

/// Decode `bytes` as UTF-8, stripping a leading UTF-8 BOM (`EF BB BF`) per
/// WHATWG Encoding "UTF-8 decode" used by `Blob.prototype.text()` and
/// `FileReader.prototype.readAsText()`.
pub(super) fn decode_utf8_strip_bom(bytes: &[u8]) -> String {
    let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(stripped).into_owned()
}

/// Collect a WebIDL `sequence<BlobPart>` into flattened bytes.
pub(super) fn collect_blob_parts(
    scope: &mut v8::PinScope,
    parts_val: v8::Local<v8::Value>,
    native_endings: bool,
    ctor_name: &str,
) -> Option<Vec<u8>> {
    let Ok(parts_obj) = v8::Local::<v8::Object>::try_from(parts_val) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{ctor_name}': The provided value cannot be converted to a sequence."
            ),
        );
        return None;
    };

    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_method_val = parts_obj.get(scope, sym_iter.into())?;
    let Ok(iter_method) = v8::Local::<v8::Function>::try_from(iter_method_val) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{ctor_name}': The object must have a callable @@iterator property."
            ),
        );
        return None;
    };
    let iter_val = iter_method.call(scope, parts_obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            &format!("Failed to construct '{ctor_name}': Iterator result is not an object."),
        );
        return None;
    };
    let next_val = get_prop(scope, iter_obj, "next")?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(
            scope,
            &format!("Failed to construct '{ctor_name}': Iterator next is not callable."),
        );
        return None;
    };

    let mut out = Vec::new();
    loop {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(
                scope,
                &format!("Failed to construct '{ctor_name}': Iterator result is not an object."),
            );
            return None;
        };
        let done = get_prop(scope, step_obj, "done")
            .map(|v| v.boolean_value(scope))
            .unwrap_or(true);
        if done {
            break;
        }
        let item =
            get_prop(scope, step_obj, "value").unwrap_or_else(|| v8::undefined(scope).into());
        append_blob_part(scope, item, native_endings, &mut out)?;
    }
    Some(out)
}

/// Append a single `BlobPart` (`Blob`/`File`, `ArrayBufferView`, `ArrayBuffer`,
/// or `USVString`) into `out`.
fn append_blob_part(
    scope: &mut v8::PinScope,
    part: v8::Local<v8::Value>,
    native_endings: bool,
    out: &mut Vec<u8>,
) -> Option<()> {
    if let Some((bytes, _)) = blob_bytes_and_type(scope, part) {
        out.extend_from_slice(&bytes);
        return Some(());
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(part) {
        let len = view.byte_length();
        if len > 0 {
            let mut buf = vec![0u8; len];
            let copied = view.copy_contents(&mut buf);
            out.extend_from_slice(&buf[..copied]);
        }
        return Some(());
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(part) {
        let len = ab.byte_length();
        if len > 0 {
            if let Some(u8view) = v8::Uint8Array::new(scope, ab, 0, len) {
                let mut buf = vec![0u8; len];
                let copied = u8view.copy_contents(&mut buf);
                out.extend_from_slice(&buf[..copied]);
            }
        }
        return Some(());
    }
    let text = to_rust_string(scope, part)?;
    if native_endings {
        out.extend_from_slice(convert_line_endings_native(&text).as_bytes());
    } else {
        out.extend_from_slice(text.as_bytes());
    }
    Some(())
}

/// Parse `BlobPropertyBag` / `FilePropertyBag` options (`type`, `endings`).
pub(super) fn parse_blob_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opt_val: v8::Local<'s, v8::Value>,
    ctor_name: &str,
) -> Option<(String, bool, Option<v8::Local<'s, v8::Object>>)> {
    if opt_val.is_undefined() || opt_val.is_null() {
        return Some((String::new(), false, None));
    }
    let Ok(opts) = v8::Local::<v8::Object>::try_from(opt_val) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{ctor_name}': The provided value is not of type '{ctor_name}PropertyBag'."
            ),
        );
        return None;
    };
    let mime = get_opt_string(scope, opts, "type")
        .map(|s| normalize_mime_type(&s))
        .unwrap_or_default();
    let native_endings = match get_opt_string(scope, opts, "endings").as_deref() {
        None | Some("transparent") => false,
        Some("native") => true,
        Some(other) => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to construct '{ctor_name}': Failed to read the 'endings' property from 'BlobPropertyBag': The provided value '{other}' is not a valid enum value of type EndingType."
                ),
            );
            return None;
        }
    };
    Some((mime, native_endings, Some(opts)))
}

// ============================================================================
// Blob callbacks
// ============================================================================

fn blob_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Blob") {
        return;
    }
    let Some((mime_type, native_endings, _)) = parse_blob_options(scope, args.get(1), "Blob")
    else {
        return;
    };
    let bytes = if args.length() == 0 || args.get(0).is_undefined() {
        Vec::new()
    } else {
        match collect_blob_parts(scope, args.get(0), native_endings, "Blob") {
            Some(b) => b,
            None => return,
        }
    };
    let state = Rc::new(RefCell::new(BlobState {
        bytes,
        mime_type,
        file_meta: None,
    }));
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::Blob, state).is_some() {
        rv.set(this.into());
    }
}

fn blob_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::Blob)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let size = rc.borrow().bytes.len() as f64;
    rv.set(v8::Number::new(scope, size).into());
}

fn blob_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::Blob)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let mime = rc.borrow().mime_type.clone();
    if let Some(s) = v8_str(scope, &mime) {
        rv.set(s.into());
    }
}

/// Convert a JS argument to a WebIDL clamped integer index (`i64`).
fn to_slice_index(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    default: i64,
) -> Option<i64> {
    if val.is_undefined() {
        return Some(default);
    }
    let n = val.number_value(scope)?;
    if n.is_nan() {
        return Some(0);
    }
    if n.is_infinite() {
        return Some(if n.is_sign_negative() {
            i64::MIN / 2
        } else {
            i64::MAX / 2
        });
    }
    Some(n.trunc() as i64)
}

fn blob_slice<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::Blob)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let len = rc.borrow().bytes.len() as i64;
    let Some(raw_start) = to_slice_index(scope, args.get(0), 0) else {
        return;
    };
    let Some(raw_end) = to_slice_index(scope, args.get(1), len) else {
        return;
    };
    let rel_start = if raw_start < 0 {
        len.saturating_add(raw_start).max(0)
    } else {
        raw_start.min(len)
    };
    let rel_end = if raw_end < 0 {
        len.saturating_add(raw_end).max(0)
    } else {
        raw_end.min(len)
    };
    let span = (rel_end - rel_start).max(0) as usize;
    let start_idx = rel_start as usize;
    let sliced = rc.borrow().bytes[start_idx..start_idx + span].to_vec();

    let content_type = if args.length() < 3 || args.get(2).is_undefined() {
        String::new()
    } else {
        match to_rust_string(scope, args.get(2)) {
            Some(s) => normalize_mime_type(&s),
            None => return,
        }
    };
    if let Some(obj) = new_blob(scope, sliced, content_type) {
        rv.set(obj.into());
    }
}

fn blob_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::Blob)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let decoded = decode_utf8_strip_bom(&rc.borrow().bytes);
    if let Some(s) = v8_str(scope, &decoded) {
        if let Some(p) = make_resolved_promise(scope, s.into()) {
            rv.set(p.into());
        }
    }
}

fn blob_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::Blob)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let bytes = rc.borrow().bytes.clone();
    let ab = vec_to_array_buffer(scope, bytes);
    if let Some(p) = make_resolved_promise(scope, ab.into()) {
        rv.set(p.into());
    }
}

fn blob_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::Blob)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let bytes = rc.borrow().bytes.clone();
    if let Some(u8arr) = vec_to_uint8_array(scope, bytes) {
        if let Some(p) = make_resolved_promise(scope, u8arr.into()) {
            rv.set(p.into());
        }
    }
}

/// Native `start(controller)` callback for `Blob.prototype.stream()`.
fn blob_stream_start_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(ctrl) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let chunk = args.data();
    let non_empty = v8::Local::<v8::Uint8Array>::try_from(chunk)
        .map(|u| u.byte_length() > 0)
        .unwrap_or(false);
    if non_empty {
        if let Some(enq_val) = get_prop(scope, ctrl, "enqueue") {
            if let Ok(enq_fn) = v8::Local::<v8::Function>::try_from(enq_val) {
                let _ = enq_fn.call(scope, ctrl.into(), &[chunk]);
            }
        }
    }
    if let Some(close_val) = get_prop(scope, ctrl, "close") {
        if let Ok(close_fn) = v8::Local::<v8::Function>::try_from(close_val) {
            let _ = close_fn.call(scope, ctrl.into(), &[]);
        }
    }
}

fn blob_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::Blob)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let bytes = rc.borrow().bytes.clone();
    let Some(u8arr) = vec_to_uint8_array(scope, bytes) else {
        return;
    };
    let Some(start_fn) = v8::Function::builder(blob_stream_start_cb)
        .length(1)
        .data(u8arr.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let source = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "start") {
        source.set(scope, k.into(), start_fn.into());
    }
    let global = scope.get_current_context().global(scope);
    if let Some(rs_val) = get_prop(scope, global, "ReadableStream") {
        if let Ok(rs_ctor) = v8::Local::<v8::Function>::try_from(rs_val) {
            if let Some(stream) = rs_ctor.new_instance(scope, &[source.into()]) {
                rv.set(stream.into());
                return;
            }
        }
    }
    throw_type_error(scope, "ReadableStream is not available in this realm");
}

// ============================================================================
// Registration entry point
// ============================================================================

/// Install native `Blob`, `File`, and `FileReader` interfaces into the isolate
/// and current context. Requires `EventTarget` to be installed first so
/// `FileReader` inherits `EventTarget`.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Blob, blob_ctor, 0)
        .getter("size", blob_get_size)
        .getter("type", blob_get_type)
        .method("slice", blob_slice, 0)
        .method("text", blob_text, 0)
        .method("arrayBuffer", blob_array_buffer, 0)
        .method("bytes", blob_bytes, 0)
        .method("stream", blob_stream, 0)
        .finish();

    file::install(scope);
    file_reader::install(scope);
}
