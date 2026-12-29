//! Promise-based Fetch `Body` mixin consumers (`text`, `json`, `arrayBuffer`,
//! `bytes`, `blob`, `formData`) shared by native `Request` and `Response`,
//! supporting both buffered byte bodies and live async `ReadableStream` bodies.

use super::{
    get_private_obj, make_u8_array, read_array_buffer_bytes, read_view_bytes, STREAM_PRIVATE_KEY,
};
use crate::js_runtime::webidl::blob::{new_blob, new_file};
use crate::js_runtime::webidl::builder::{get_prop, make_rejected_promise, v8_str};
use crate::js_runtime::webidl::form_data::{new_form_data_object, ParsedFormValue};
use deno_core::v8;

/// Owned body payload snapshot extracted from `RequestData`/`ResponseData`
/// BEFORE invoking any JS callback so zero `RefCell` borrows are held across
/// re-entrant user code (e.g. `ReadableStream.pull()` reading `r.bodyUsed`).
pub(crate) enum PreparedBody {
    AlreadyUsed,
    Stream,
    Bytes(Vec<u8>),
}

/// Target representation requested by a Fetch `Body` consumer method.
#[repr(i32)]
#[derive(Clone, Copy)]
pub(crate) enum ConsumeKind {
    Text = 0,
    Json = 1,
    ArrayBuffer = 2,
    Bytes = 3,
    Blob = 4,
    FormData = 5,
}

impl ConsumeKind {
    fn from_i32(v: i32) -> Self {
        match v {
            0 => Self::Text,
            1 => Self::Json,
            2 => Self::ArrayBuffer,
            3 => Self::Bytes,
            4 => Self::Blob,
            _ => Self::FormData,
        }
    }
}

/// Consume `prepared` (already detached from any `RefCell` borrow) and
/// resolve/reject a native `Promise`.
pub(crate) fn consume_body_as<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<v8::Object>,
    prepared: PreparedBody,
    kind: ConsumeKind,
    content_type: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let bytes = match prepared {
        PreparedBody::AlreadyUsed => {
            let msg = v8_str(scope, "Body has already been consumed.")?;
            return make_rejected_promise(scope, v8::Exception::type_error(scope, msg));
        }
        PreparedBody::Stream => {
            if let Some(stream) = get_private_obj(scope, wrapper, STREAM_PRIVATE_KEY) {
                return drain_stream_to_promise(scope, stream, kind, content_type);
            }
            Vec::new()
        }
        PreparedBody::Bytes(b) => b,
    };

    let resolver = v8::PromiseResolver::new(scope)?;
    let promise = resolver.get_promise(scope);
    {
        v8::tc_scope!(let tc, scope);
        match decode_body_value(tc, bytes, kind, content_type) {
            Some(val) => {
                resolver.resolve(tc, val);
            }
            None => {
                let err = tc.exception().unwrap_or_else(|| {
                    let m = v8_str(tc, "Failed to decode body.").unwrap();
                    v8::Exception::type_error(tc, m)
                });
                resolver.reject(tc, err);
            }
        }
    }
    Some(promise)
}

/// Drain a `ReadableStream` asynchronously using `stream.getReader()` and
/// native V8 `Promise.prototype.then` chaining with GC-collectable
/// `v8::Function` callbacks (no `v8::Global` roots).
fn drain_stream_to_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
    kind: ConsumeKind,
    content_type: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reader_obj = {
        v8::tc_scope!(let tc, scope);
        let reader_val = get_prop(tc, stream, "getReader")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
            .and_then(|f| f.call(tc, stream.into(), &[]));
        match reader_val.and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()) {
            Some(r) => r,
            None => {
                let err = tc.exception().unwrap_or_else(|| {
                    let m = v8_str(tc, "Failed to acquire ReadableStream reader.").unwrap();
                    v8::Exception::type_error(tc, m)
                });
                return make_rejected_promise(tc, err);
            }
        }
    };

    // Mark `reader.closed` as handled so an errored stream rejects only the
    // returned body-consumer Promise without firing a spurious unhandled
    // rejection on the internal reader's `closed` Promise (WHATWG Fetch).
    if let Some(closed_val) = get_prop(scope, reader_obj, "closed") {
        if let Ok(closed_promise) = v8::Local::<v8::Promise>::try_from(closed_val) {
            closed_promise.mark_as_handled();
        }
    }

    let chunks = v8::Array::new(scope, 0);
    let kind_val = v8::Integer::new(scope, kind as i32);
    let ct_val = v8_str(scope, content_type)?;
    // State tuple: [0]=reader, [1]=chunks_array, [2]=kind, [3]=content_type
    let state = v8::Array::new_with_elements(
        scope,
        &[
            reader_obj.into(),
            chunks.into(),
            kind_val.into(),
            ct_val.into(),
        ],
    );
    pump_reader_step(scope, state)
}

fn pump_reader_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<v8::Array>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reader_val = state.get_index(scope, 0)?;
    let reader = v8::Local::<v8::Object>::try_from(reader_val).ok()?;

    let read_promise = {
        v8::tc_scope!(let tc, scope);
        let p_val = get_prop(tc, reader, "read")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
            .and_then(|f| f.call(tc, reader.into(), &[]));
        match p_val.and_then(|v| v8::Local::<v8::Promise>::try_from(v).ok()) {
            Some(p) => p,
            None => {
                let err = tc.exception().unwrap_or_else(|| {
                    let m = v8_str(tc, "ReadableStreamDefaultReader.read() failed.").unwrap();
                    v8::Exception::type_error(tc, m)
                });
                return make_rejected_promise(tc, err);
            }
        }
    };

    let on_chunk = v8::Function::builder(stream_on_chunk_cb)
        .length(1)
        .data(state.into())
        .build(scope)?;
    // Omitting `on_rejected` forwards stream read rejections automatically.
    read_promise.then(scope, on_chunk)
}

fn stream_on_chunk_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(state) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(chunks)) = state
        .get_index(scope, 1)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };

    let Ok(result) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        if let Some(m) = v8_str(scope, "Invalid ReadableStream read result.") {
            let err = v8::Exception::type_error(scope, m);
            scope.throw_exception(err);
        }
        return;
    };
    let done = get_prop(scope, result, "done").is_some_and(|v| v.boolean_value(scope));
    if !done {
        let Some(val) = get_prop(scope, result, "value") else {
            return;
        };
        let chunk_bytes: Option<Vec<u8>> =
            if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
                Some(read_view_bytes(view))
            } else if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
                Some(read_array_buffer_bytes(scope, ab))
            } else if val.is_string() {
                Some(val.to_rust_string_lossy(scope).into_bytes())
            } else {
                None
            };
        let Some(bytes) = chunk_bytes else {
            if let Some(m) = v8_str(
                scope,
                "Failed to read body stream: chunk is not a Uint8Array/ArrayBufferView.",
            ) {
                let err = v8::Exception::type_error(scope, m);
                scope.throw_exception(err);
            }
            return;
        };
        if let Some(u8a) = make_u8_array(scope, &bytes) {
            let idx = chunks.length();
            let _ = chunks.set_index(scope, idx, u8a.into());
        }
        if let Some(next_promise) = pump_reader_step(scope, state) {
            rv.set(next_promise.into());
        }
        return;
    }

    // Stream closed: concatenate all buffered Uint8Array chunks.
    let mut total = Vec::new();
    for i in 0..chunks.length() {
        if let Some(item) = chunks.get_index(scope, i) {
            if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(item) {
                total.extend_from_slice(&read_view_bytes(view));
            }
        }
    }
    let kind_raw = state
        .get_index(scope, 2)
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    let content_type = state
        .get_index(scope, 3)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(val) =
        decode_body_value(scope, total, ConsumeKind::from_i32(kind_raw), &content_type)
    {
        rv.set(val);
    }
}

fn utf8_decode_strip_bom(bytes: &[u8]) -> String {
    let slice = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(slice).into_owned()
}

/// Decode raw body bytes into the target JS value, throwing a JS exception on
/// `scope` (and returning `None`) if decoding fails.
fn decode_body_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
    kind: ConsumeKind,
    content_type: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    match kind {
        ConsumeKind::Text => {
            let text = utf8_decode_strip_bom(&bytes);
            v8_str(scope, &text).map(Into::into)
        }
        ConsumeKind::Json => {
            let text = utf8_decode_strip_bom(&bytes);
            let s = v8_str(scope, &text)?;
            // `v8::json::parse` throws a SyntaxError directly onto `scope` on failure.
            v8::json::parse(scope, s)
        }
        ConsumeKind::ArrayBuffer => {
            let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
            let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
            Some(ab.into())
        }
        ConsumeKind::Bytes => make_u8_array(scope, &bytes).map(Into::into),
        ConsumeKind::Blob => {
            let mime = content_type.trim().to_ascii_lowercase();
            match new_blob(scope, bytes, mime) {
                Some(blob_obj) => Some(blob_obj.into()),
                None => {
                    if let Some(m) = v8_str(scope, "Failed to construct Blob from body") {
                        let err = v8::Exception::type_error(scope, m);
                        scope.throw_exception(err);
                    }
                    None
                }
            }
        }
        ConsumeKind::FormData => {
            let lower_ct = content_type.to_ascii_lowercase();
            let parsed = if lower_ct.starts_with("application/x-www-form-urlencoded") {
                let entries = url::form_urlencoded::parse(&bytes)
                    .map(|(k, v)| (k.into_owned(), ParsedFormValue::String(v.into_owned())))
                    .collect();
                Ok(entries)
            } else if lower_ct.starts_with("multipart/form-data") {
                parse_multipart_form_data(scope, &bytes, content_type)
            } else {
                Err("Body could not be parsed as FormData (unsupported Content-Type).")
            };
            match parsed {
                Ok(entries) => new_form_data_object(scope, entries).map(Into::into),
                Err(msg) => {
                    if let Some(m) = v8_str(scope, msg) {
                        let err = v8::Exception::type_error(scope, m);
                        scope.throw_exception(err);
                    }
                    None
                }
            }
        }
    }
}

fn parse_multipart_form_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
    content_type: &str,
) -> Result<Vec<(String, ParsedFormValue<'s>)>, &'static str> {
    let boundary = content_type
        .split(';')
        .skip(1)
        .find_map(|param| {
            let (k, v) = param.split_once('=')?;
            if k.trim().eq_ignore_ascii_case("boundary") {
                Some(v.trim().trim_matches('"').to_string())
            } else {
                None
            }
        })
        .filter(|b| !b.is_empty())
        .ok_or("Missing multipart/form-data boundary.")?;

    let delimiter = format!("--{boundary}").into_bytes();
    let mut entries = Vec::new();
    let mut cursor = 0usize;
    let mut parts: Vec<&[u8]> = Vec::new();
    while let Some(pos) = find_subslice(&bytes[cursor..], &delimiter) {
        if cursor > 0 {
            parts.push(&bytes[cursor..cursor + pos]);
        }
        cursor += pos + delimiter.len();
    }
    for part in parts {
        if part.starts_with(b"--") {
            break;
        }
        let part = part
            .strip_prefix(b"\r\n")
            .or_else(|| part.strip_prefix(b"\n"))
            .unwrap_or(part);
        let (hdr_bytes, body_bytes) = if let Some(p) = find_subslice(part, b"\r\n\r\n") {
            (&part[..p], &part[p + 4..])
        } else if let Some(p) = find_subslice(part, b"\n\n") {
            (&part[..p], &part[p + 2..])
        } else {
            continue;
        };
        let body_bytes = body_bytes
            .strip_suffix(b"\r\n")
            .or_else(|| body_bytes.strip_suffix(b"\n"))
            .unwrap_or(body_bytes);
        let hdrs = String::from_utf8_lossy(hdr_bytes);
        let mut name: Option<String> = None;
        let mut filename: Option<String> = None;
        let mut part_ct = String::from("text/plain");
        for line in hdrs.lines() {
            let Some((hk, hv)) = line.split_once(':') else {
                continue;
            };
            if hk.trim().eq_ignore_ascii_case("content-disposition") {
                for p in hv.split(';') {
                    if let Some((pk, pv)) = p.split_once('=') {
                        let key = pk.trim();
                        let val = pv.trim().trim_matches('"').to_string();
                        if key.eq_ignore_ascii_case("name") {
                            name = Some(val);
                        } else if key.eq_ignore_ascii_case("filename") {
                            filename = Some(val);
                        }
                    }
                }
            } else if hk.trim().eq_ignore_ascii_case("content-type") {
                part_ct = hv.trim().to_ascii_lowercase();
            }
        }
        let Some(name) = name else {
            continue;
        };
        if let Some(fname) = filename {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as f64)
                .unwrap_or(0.0);
            if let Some(file_obj) = new_file(scope, body_bytes.to_vec(), fname, part_ct, now_ms) {
                entries.push((name, ParsedFormValue::Blob(file_obj)));
            }
        } else {
            entries.push((
                name,
                ParsedFormValue::String(String::from_utf8_lossy(body_bytes).into_owned()),
            ));
        }
    }
    Ok(entries)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
