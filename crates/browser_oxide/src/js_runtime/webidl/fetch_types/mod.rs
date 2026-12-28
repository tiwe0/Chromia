//! Native V8 WHATWG Fetch `Request` and `Response` interfaces plus shared body
//! extraction, `v8::Private` wrapper slots (zero `v8::Global` roots),
//! `ReadableStream` boxing, and URL resolution helpers.

mod body_consume;
mod request;
mod response;
mod response_statics;

pub(crate) use body_consume::{consume_body_as, ConsumeKind, PreparedBody};

use super::blob::blob_bytes_and_type;
use super::builder::{
    get_opt_bool, get_opt_string, get_prop, throw_type_error, to_rust_string, v8_str,
};
use super::form_data::{is_blob_value, serialize_multipart, FormDataData};
use super::headers::{new_headers_object, HeadersData};
use super::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) const HEADERS_PRIVATE_KEY: &str = "__bo_fetch_headers__";
pub(crate) const SIGNAL_PRIVATE_KEY: &str = "__bo_fetch_signal__";
pub(crate) const STREAM_PRIVATE_KEY: &str = "__bo_fetch_stream__";

/// Shared POD body state owned by both native `Request` and `Response`
/// instances. Any associated `ReadableStream` lives in the JS wrapper's
/// `STREAM_PRIVATE_KEY` `v8::Private` slot so V8 GC can collect reference
/// cycles without leaking.
#[derive(Default)]
pub(crate) struct BodyState {
    /// `None` represents either a null body or a stream-only body (indicated
    /// by `has_stream == true`). `Some(bytes)` holds buffered payload bytes.
    pub bytes: Option<Vec<u8>>,
    /// `true` when this body is backed by a caller-supplied `ReadableStream`
    /// stored in the wrapper's `STREAM_PRIVATE_KEY` slot.
    pub has_stream: bool,
    /// Set to `true` once any body consumer (`text`, `json`, `arrayBuffer`,
    /// `bytes`, `blob`, `formData`) disturbs/consumes this body.
    pub used: bool,
}

/// Result of extracting a WHATWG Fetch `BodyInit` value.
pub(crate) struct ExtractedBody<'s> {
    pub bytes: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub stream: Option<v8::Local<'s, v8::Object>>,
}

/// Register both native `Request` and `Response` interfaces on the isolate and
/// current context.
pub fn install(scope: &mut v8::PinScope) {
    request::install(scope);
    response::install(scope);
}

/// Store a JS object in an unforgeable `v8::Private` slot on `wrapper` (zero
/// `v8::Global` root; traced natively by V8 GC).
pub(crate) fn set_private_obj(
    scope: &mut v8::PinScope,
    wrapper: v8::Local<v8::Object>,
    key_name: &str,
    val: v8::Local<v8::Object>,
) {
    if let Some(name) = v8_str(scope, key_name) {
        let key = v8::Private::for_api(scope, Some(name));
        let _ = wrapper.set_private(scope, key, val.into());
    }
}

/// Read a JS object from a `v8::Private` slot on `wrapper`.
pub(crate) fn get_private_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<v8::Object>,
    key_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let name = v8_str(scope, key_name)?;
    let key = v8::Private::for_api(scope, Some(name));
    let val = wrapper.get_private(scope, key)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

/// Look up `Symbol.for(key)` in the JS global symbol registry via V8 API
/// (no JS eval; guaranteed to match JS `Symbol.for(key)`).
pub(crate) fn js_symbol_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: &str,
) -> Option<v8::Local<'s, v8::Symbol>> {
    let global = scope.get_current_context().global(scope);
    let sym_ctor_val = get_prop(scope, global, "Symbol")?;
    let sym_ctor = v8::Local::<v8::Object>::try_from(sym_ctor_val).ok()?;
    let for_fn_val = get_prop(scope, sym_ctor, "for")?;
    let for_fn = v8::Local::<v8::Function>::try_from(for_fn_val).ok()?;
    let key_str = v8_str(scope, key)?;
    let res = for_fn.call(scope, sym_ctor.into(), &[key_str.into()])?;
    v8::Local::<v8::Symbol>::try_from(res).ok()
}

/// Allocate a `Uint8Array` backed by a fresh `ArrayBuffer` containing `bytes`
/// (zero `unsafe`).
pub(crate) fn make_u8_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
) -> Option<v8::Local<'s, v8::Uint8Array>> {
    let len = bytes.len();
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes.to_vec()).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
    v8::Uint8Array::new(scope, ab, 0, len)
}

/// Copy bytes out of a `v8::ArrayBuffer` safely (zero `unsafe`).
pub(crate) fn read_array_buffer_bytes(
    scope: &mut v8::PinScope,
    ab: v8::Local<v8::ArrayBuffer>,
) -> Vec<u8> {
    let len = ab.byte_length();
    if len == 0 {
        return Vec::new();
    }
    if let Some(u8a) = v8::Uint8Array::new(scope, ab, 0, len) {
        let mut buf = vec![0u8; len];
        u8a.copy_contents(&mut buf);
        return buf;
    }
    Vec::new()
}

/// Copy bytes out of any `v8::ArrayBufferView` respecting `byteOffset` and
/// `byteLength` safely (zero `unsafe`).
pub(crate) fn read_view_bytes(view: v8::Local<v8::ArrayBufferView>) -> Vec<u8> {
    let len = view.byte_length();
    if len == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; len];
    view.copy_contents(&mut buf);
    buf
}

/// Read raw bytes and MIME `type` directly from a native `Blob`/`File` object.
pub(crate) fn read_blob_bytes_and_type(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<(Vec<u8>, String)> {
    blob_bytes_and_type(scope, val)
}

fn is_instance_of_global(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    ctor_name: &str,
) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(ctor_val) = get_prop(scope, global, ctor_name) else {
        return false;
    };
    let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
        return false;
    };
    val.instance_of(scope, ctor_obj).unwrap_or(false)
}

/// Extract a WHATWG Fetch `BodyInit` value into an [`ExtractedBody`].
pub(crate) fn extract_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Result<ExtractedBody<'s>, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(ExtractedBody {
            bytes: None,
            content_type: None,
            stream: None,
        });
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        return Ok(ExtractedBody {
            bytes: Some(read_array_buffer_bytes(scope, ab)),
            content_type: None,
            stream: None,
        });
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        return Ok(ExtractedBody {
            bytes: Some(read_view_bytes(view)),
            content_type: None,
            stream: None,
        });
    }
    if let Some(fd_rc) = WebIdlStore::clone_rc::<FormDataData>(scope, val, InterfaceId::FormData) {
        let fd_obj = v8::Local::<v8::Object>::try_from(val).map_err(|_| ())?;
        // Clone entries and drop the RefCell borrow BEFORE calling
        // `serialize_multipart` (which reads V8 properties on entries).
        let entries = fd_rc.borrow().entries.clone();
        let (bytes, ct) = serialize_multipart(scope, fd_obj, &entries, read_blob_bytes_and_type);
        return Ok(ExtractedBody {
            bytes: Some(bytes),
            content_type: Some(ct),
            stream: None,
        });
    }
    if is_blob_value(scope, val) {
        let (bytes, mime) = read_blob_bytes_and_type(scope, val).unwrap_or_default();
        let ct = if mime.is_empty() { None } else { Some(mime) };
        return Ok(ExtractedBody {
            bytes: Some(bytes),
            content_type: ct,
            stream: None,
        });
    }
    if WebIdlStore::is_instance(scope, val, InterfaceId::UrlSearchParams)
        || is_instance_of_global(scope, val, "URLSearchParams")
    {
        let s = to_rust_string(scope, val).ok_or(())?;
        return Ok(ExtractedBody {
            bytes: Some(s.into_bytes()),
            content_type: Some("application/x-www-form-urlencoded;charset=UTF-8".to_string()),
            stream: None,
        });
    }
    if WebIdlStore::is_instance(scope, val, InterfaceId::ReadableStream)
        || is_instance_of_global(scope, val, "ReadableStream")
    {
        let obj = v8::Local::<v8::Object>::try_from(val).map_err(|_| ())?;
        if crate::js_runtime::webidl::streams::readable_is_locked(scope, obj)
            || get_opt_bool(scope, obj, "locked").unwrap_or(false)
        {
            throw_type_error(scope, "ReadableStream is locked");
            return Err(());
        }
        return Ok(ExtractedBody {
            bytes: None,
            content_type: None,
            stream: Some(obj),
        });
    }
    let s = to_rust_string(scope, val).ok_or(())?;
    Ok(ExtractedBody {
        bytes: Some(s.into_bytes()),
        content_type: Some("text/plain;charset=UTF-8".to_string()),
        stream: None,
    })
}

/// Returns `true` if `wrapper`'s exposed `ReadableStream` is currently locked.
///
/// Callers MUST drop any `RefCell` borrow on the wrapper's Rust state before
/// invoking this helper because reading `.locked` can execute user JS getters.
pub(crate) fn is_stream_locked(scope: &mut v8::PinScope, wrapper: v8::Local<v8::Object>) -> bool {
    get_private_obj(scope, wrapper, STREAM_PRIVATE_KEY).is_some_and(|stream_obj| {
        crate::js_runtime::webidl::streams::readable_is_locked(scope, stream_obj)
            || get_opt_bool(scope, stream_obj, "locked").unwrap_or(false)
    })
}

/// Native `start(controller)` callback for lazily constructed `ReadableStream`s.
fn body_stream_start_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let data = args.data();
    if let Ok(u8a) = v8::Local::<v8::Uint8Array>::try_from(data) {
        if u8a.byte_length() > 0 {
            if let Some(enq_val) = get_prop(scope, controller, "enqueue") {
                if let Ok(enq_fn) = v8::Local::<v8::Function>::try_from(enq_val) {
                    let _ = enq_fn.call(scope, controller.into(), &[u8a.into()]);
                }
            }
        }
    }
    if let Some(close_val) = get_prop(scope, controller, "close") {
        if let Ok(close_fn) = v8::Local::<v8::Function>::try_from(close_val) {
            let _ = close_fn.call(scope, controller.into(), &[]);
        }
    }
}

/// Construct and cache a `ReadableStream` for owned `bytes` when non-null
/// (returns `null` for null bodies). Callers must check `STREAM_PRIVATE_KEY`
/// and drop any `RefCell` borrow before invoking `ReadableStream`.
pub(crate) fn create_and_cache_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<v8::Object>,
    bytes: Option<Vec<u8>>,
) -> v8::Local<'s, v8::Value> {
    if let Some(existing) = get_private_obj(scope, wrapper, STREAM_PRIVATE_KEY) {
        return existing.into();
    }
    let Some(bytes) = bytes else {
        return v8::null(scope).into();
    };
    let global = scope.get_current_context().global(scope);
    let Some(rs_val) = get_prop(scope, global, "ReadableStream") else {
        return v8::null(scope).into();
    };
    let Ok(rs_ctor) = v8::Local::<v8::Function>::try_from(rs_val) else {
        return v8::null(scope).into();
    };
    let Some(u8a) = make_u8_array(scope, &bytes) else {
        return v8::null(scope).into();
    };
    let Some(start_fn) = v8::Function::builder(body_stream_start_cb)
        .data(u8a.into())
        .build(scope)
    else {
        return v8::null(scope).into();
    };
    let source = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "start") {
        source.set(scope, k.into(), start_fn.into());
    }
    let Some(stream_obj) = rs_ctor.new_instance(scope, &[source.into()]) else {
        return v8::null(scope).into();
    };
    set_private_obj(scope, wrapper, STREAM_PRIVATE_KEY, stream_obj);
    stream_obj.into()
}

/// Tee a stream-only `ReadableStream` into `(branch1, branch2)` for `clone()`.
pub(crate) fn tee_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let stream = get_private_obj(scope, wrapper, STREAM_PRIVATE_KEY)?;
    let tee_val = get_prop(scope, stream, "tee")?;
    let tee_fn = v8::Local::<v8::Function>::try_from(tee_val).ok()?;
    let res = tee_fn.call(scope, stream.into(), &[])?;
    let arr = v8::Local::<v8::Array>::try_from(res).ok()?;
    let b1 = v8::Local::<v8::Object>::try_from(arr.get_index(scope, 0)?).ok()?;
    let b2 = v8::Local::<v8::Object>::try_from(arr.get_index(scope, 1)?).ok()?;
    Some((b1, b2))
}

/// Read the `content-type` header from `wrapper`'s cached native `Headers`.
pub(crate) fn content_type_from_wrapper(
    scope: &mut v8::PinScope,
    wrapper: v8::Local<v8::Object>,
) -> String {
    let Some(obj) = get_private_obj(scope, wrapper, HEADERS_PRIVATE_KEY) else {
        return String::new();
    };
    WebIdlStore::clone_rc::<HeadersData>(scope, obj.into(), InterfaceId::Headers)
        .and_then(|rc| rc.borrow().get("content-type").ok().flatten())
        .unwrap_or_default()
}

/// Clone `wrapper`'s cached `Headers` object into a fresh independent native
/// `Headers` instance.
pub(crate) fn clone_wrapper_headers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let cloned = get_private_obj(scope, wrapper, HEADERS_PRIVATE_KEY)
        .and_then(|obj| {
            WebIdlStore::clone_rc::<HeadersData>(scope, obj.into(), InterfaceId::Headers)
        })
        .map(|rc| rc.borrow().clone())
        .unwrap_or_default();
    new_headers_object(scope, cloned)
}

/// Resolve `raw` against the current document's `location.href` when present
/// (matching WHATWG Fetch URL resolution for `new Request(url)` and
/// `Response.redirect(url)`).
pub(crate) fn resolve_url_against_location(
    scope: &mut v8::PinScope,
    raw: &str,
) -> Result<url::Url, String> {
    let global = scope.get_current_context().global(scope);
    let base_href = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_opt_string(scope, loc, "href"));
    if let Some(base_str) = base_href {
        if !base_str.is_empty() && base_str != "about:blank" {
            if let Ok(base) = url::Url::parse(&base_str) {
                if raw.is_empty() {
                    return Ok(base);
                }
                return base
                    .join(raw)
                    .map_err(|e| format!("Failed to parse URL from {raw}: {e}"));
            }
        }
    }
    url::Url::parse(raw).map_err(|e| format!("Failed to parse URL from {raw}: {e}"))
}

/// Helper to read `Rc<RefCell<T>>` with standard `Illegal invocation` throw.
pub(crate) fn require_rc<T: 'static>(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    id: InterfaceId,
) -> Option<Rc<RefCell<T>>> {
    match WebIdlStore::clone_rc::<T>(scope, this.into(), id) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}
