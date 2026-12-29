//! Local-scheme fast paths for native `fetch()`:
//! - `blob:` via captured `op_blob_fetch_bytes` (zero HTTP round-trip, exact bytes)
//! - `data:` RFC 2397 byte-exact inline decoding with CSP `connect-src` enforcement
//!
//! Zero `unsafe`, zero `#[allow(`, zero `v8::Global` cycles.

use super::{reject_type_error, MAX_DATA_URI_BYTES, MAX_FETCH_BODY_BYTES, PRIV_OP_BLOB_FETCH};
use crate::js_runtime::extensions::fetch_ext::check_csp;
use crate::js_runtime::webidl::builder::{
    get_opt_string, get_prop, make_resolved_promise, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{NativeResponseSpec, WebIdlStore};
use base64::Engine as _;
use deno_core::v8;

// ---------------------------------------------------------------------------
// `blob:` URL fast path
// ---------------------------------------------------------------------------

pub(super) fn dispatch_blob_fetch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: &str,
    method: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    // WHATWG Fetch §4.6: blob scheme fetch only succeeds for GET.
    if method != "GET" {
        return reject_type_error(scope, "Failed to fetch");
    }
    let Some(blob_op) = WebIdlStore::get_captured_fn(scope, PRIV_OP_BLOB_FETCH) else {
        return reject_type_error(scope, "Failed to fetch: blob registry unavailable");
    };
    let global = scope.get_current_context().global(scope);
    let url_v8 = v8_str(scope, url)?;
    let resp_val = {
        v8::tc_scope!(let tc, scope);
        match blob_op.call(tc, global.into(), &[url_v8.into()]) {
            Some(v) => v,
            None => {
                let msg = tc
                    .exception()
                    .and_then(|e| to_rust_string(tc, e))
                    .unwrap_or_else(|| "blob fetch failed".to_string());
                return reject_type_error(tc, &format!("Failed to fetch: {msg}"));
            }
        }
    };
    let Ok(resp_obj) = v8::Local::<v8::Object>::try_from(resp_val) else {
        return reject_type_error(scope, "Failed to fetch: unknown blob URL");
    };
    let found = get_prop(scope, resp_obj, "found").is_some_and(|v| v.boolean_value(scope));
    if !found {
        return reject_type_error(scope, "Failed to fetch: unknown blob URL");
    }

    let bytes = match extract_blob_op_bytes(scope, resp_obj) {
        Ok(b) => b,
        Err(msg) => return reject_type_error(scope, &msg),
    };
    let ct = get_opt_string(scope, resp_obj, "content_type")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());

    let Some(response) = WebIdlStore::new_native_response(
        scope,
        NativeResponseSpec {
            resp_type: "basic".to_string(),
            url: url.to_string(),
            redirected: false,
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("content-type".to_string(), ct)],
            body: Some(bytes),
        },
    ) else {
        return reject_type_error(scope, "Failed to fetch: Response construction failed");
    };
    make_resolved_promise(scope, response.into())
}

fn extract_blob_op_bytes(
    scope: &mut v8::PinScope,
    resp_obj: v8::Local<v8::Object>,
) -> Result<Vec<u8>, String> {
    let Some(bytes_val) = get_prop(scope, resp_obj, "bytes") else {
        return Ok(Vec::new());
    };
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(bytes_val) {
        let len = view.byte_length();
        if len > MAX_FETCH_BODY_BYTES {
            return Err("Failed to fetch: blob payload exceeds size limit".to_string());
        }
        let mut out = vec![0u8; len];
        if len > 0 {
            let copied = view.copy_contents(&mut out);
            out.truncate(copied);
        }
        return Ok(out);
    }
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(bytes_val) {
        let len = arr.length() as usize;
        if len > MAX_FETCH_BODY_BYTES {
            return Err("Failed to fetch: blob payload exceeds size limit".to_string());
        }
        let mut out = Vec::with_capacity(len);
        for i in 0..arr.length() {
            let b = arr
                .get_index(scope, i)
                .and_then(|v| v.uint32_value(scope))
                .unwrap_or(0) as u8;
            out.push(b);
        }
        return Ok(out);
    }
    Ok(Vec::new())
}

// ---------------------------------------------------------------------------
// `data:` URL byte-exact inline decoding (with CSP `connect-src`)
// ---------------------------------------------------------------------------

pub(super) fn dispatch_data_fetch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    if let Ok(csp_url) = url::Url::parse("data:,") {
        if check_csp(
            crate::net::csp::Directive::ConnectSrc,
            &csp_url,
            None,
            false,
        )
        .is_err()
        {
            let response = WebIdlStore::new_native_response(
                scope,
                NativeResponseSpec {
                    resp_type: "opaque".to_string(),
                    url: url.to_string(),
                    redirected: false,
                    status: 0,
                    status_text: String::new(),
                    headers: Vec::new(),
                    body: None,
                },
            )?;
            return make_resolved_promise(scope, response.into());
        }
    }

    let Some((mime, bytes)) = decode_data_url_bytes(url) else {
        return reject_type_error(
            scope,
            &format!("Failed to fetch: invalid data: URL '{url}'"),
        );
    };

    let response = WebIdlStore::new_native_response(
        scope,
        NativeResponseSpec {
            resp_type: "basic".to_string(),
            url: url.to_string(),
            redirected: false,
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("content-type".to_string(), mime)],
            body: Some(bytes),
        },
    )?;
    make_resolved_promise(scope, response.into())
}

fn decode_data_url_bytes(raw: &str) -> Option<(String, Vec<u8>)> {
    let rest = raw
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("data:"))
        .map(|_| &raw[5..])?;
    let (meta_raw, payload_raw) = rest.split_once(',')?;
    // Strip fragment per WHATWG Fetch data: URL processor.
    let payload = payload_raw.split('#').next().unwrap_or(payload_raw);

    let mut is_base64 = false;
    let mut mime = meta_raw.trim();
    if let Some((prefix, last)) = mime.rsplit_once(';') {
        if last.trim().eq_ignore_ascii_case("base64") {
            is_base64 = true;
            mime = prefix.trim();
        }
    }
    let content_type = if mime.is_empty() {
        "text/plain;charset=US-ASCII".to_string()
    } else if mime.starts_with(';') {
        format!("text/plain{mime}")
    } else {
        mime.to_string()
    };

    if is_base64 {
        let pct_decoded = percent_decode_bytes(payload.as_bytes());
        let cleaned: Vec<u8> = pct_decoded
            .into_iter()
            .filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C))
            .collect();
        if (cleaned.len() / 4).saturating_mul(3) > MAX_DATA_URI_BYTES {
            return None;
        }
        let trimmed = cleaned
            .strip_suffix(b"==")
            .or_else(|| cleaned.strip_suffix(b"="))
            .unwrap_or(&cleaned);
        let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(trimmed)
            .ok()?;
        if decoded.len() > MAX_DATA_URI_BYTES {
            return None;
        }
        Some((content_type, decoded))
    } else {
        if payload.len() > MAX_DATA_URI_BYTES {
            return None;
        }
        let decoded = percent_decode_bytes(payload.as_bytes());
        if decoded.len() > MAX_DATA_URI_BYTES {
            return None;
        }
        Some((content_type, decoded))
    }
}

fn percent_decode_bytes(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%' && i + 2 < input.len() {
            if let (Some(h), Some(l)) = (hex_nibble(input[i + 1]), hex_nibble(input[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
