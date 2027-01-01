//! Native `HTMLImageElement` async `src` loader, intrinsic dimension decoder,
//! and `load` / `error` event dispatch.
//!
//! Ensures broken images (unresolvable URLs, HTTP 4xx/5xx, network/DNS errors,
//! invalid `data:` URIs, missing `blob:` URLs, non-image MIME responses) set
//! `naturalWidth = 0`, `naturalHeight = 0`, `complete = true`, and dispatch an
//! asynchronous `error` event (`img.onerror` + `addEventListener('error')`).

use crate::js_runtime::extensions::worker_ext;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::navigation::resolve_url;
use crate::js_runtime::webidl::net_apis::{done_waiting, wait_for_request};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{events, timers};
use deno_core::v8;

const PRIV_IMG_OP_FETCH: &str = "__bo_img_op_fetch__";
const PRIV_IMG_LOAD_GEN: &str = "__bo_img_load_gen__";
const PRIV_IMG_NAT_W: &str = "__bo_img_nat_w__";
const PRIV_IMG_NAT_H: &str = "__bo_img_nat_h__";
const PRIV_IMG_FAILED: &str = "__bo_img_failed__";
const PRIV_IMG_COMPLETE: &str = "__bo_img_complete__";

const MAX_DATA_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Capture pristine `op_fetch` for asynchronous `HTMLImageElement` loading.
pub(super) fn install(scope: &mut v8::PinScope) {
    WebIdlStore::capture_deno_op(scope, PRIV_IMG_OP_FETCH, "op_fetch");
}

pub(super) fn natural_width_override(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> Option<u32> {
    get_private(scope, el, PRIV_IMG_NAT_W)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
}

pub(super) fn natural_height_override(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> Option<u32> {
    get_private(scope, el, PRIV_IMG_NAT_H)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
}

pub(super) fn is_failed(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    get_private(scope, el, PRIV_IMG_FAILED)
        .filter(|v| v.is_boolean())
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false)
}

pub(super) fn complete_override(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> Option<bool> {
    get_private(scope, el, PRIV_IMG_COMPLETE)
        .filter(|v| v.is_boolean())
        .map(|v| v.boolean_value(scope))
}

fn next_img_gen(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> u32 {
    let prev = get_private(scope, el, PRIV_IMG_LOAD_GEN)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    let next = prev.wrapping_add(1).max(1);
    let v = v8::Integer::new_from_unsigned(scope, next);
    set_private(scope, el, PRIV_IMG_LOAD_GEN, v.into());
    next
}

fn current_img_gen(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> u32 {
    get_private(scope, el, PRIV_IMG_LOAD_GEN)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0)
}

fn clear_img_state(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    delete_private(scope, el, PRIV_IMG_NAT_W);
    delete_private(scope, el, PRIV_IMG_NAT_H);
    delete_private(scope, el, PRIV_IMG_FAILED);
    delete_private(scope, el, PRIV_IMG_COMPLETE);
}

fn dispatch_simple_event(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, event_name: &str) {
    let ev_ctor = WebIdlStore::get_constructor(scope, InterfaceId::Event).or_else(|| {
        let global = scope.get_current_context().global(scope);
        get_prop(scope, global, "Event").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    });
    let Some(ev_ctor) = ev_ctor else {
        return;
    };
    let Some(ev_type) = v8_str(scope, event_name) else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "bubbles") {
        let f = v8::Boolean::new(scope, false);
        let _ = init.set(scope, k.into(), f.into());
    }
    if let Some(k) = v8_str(scope, "cancelable") {
        let f = v8::Boolean::new(scope, false);
        let _ = init.set(scope, k.into(), f.into());
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev) = ev_ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, el, ev);
    }
}

fn settle_image(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, dims: Option<(u32, u32)>) {
    let (w, h, failed, ev_name) = match dims {
        Some((w, h)) if w > 0 && h > 0 => (w, h, false, "load"),
        _ => (0, 0, true, "error"),
    };
    let w_v = v8::Integer::new_from_unsigned(scope, w);
    let h_v = v8::Integer::new_from_unsigned(scope, h);
    let failed_v = v8::Boolean::new(scope, failed);
    let complete_v = v8::Boolean::new(scope, true);
    set_private(scope, el, PRIV_IMG_NAT_W, w_v.into());
    set_private(scope, el, PRIV_IMG_NAT_H, h_v.into());
    set_private(scope, el, PRIV_IMG_FAILED, failed_v.into());
    set_private(scope, el, PRIV_IMG_COMPLETE, complete_v.into());
    dispatch_simple_event(scope, el, ev_name);
}

fn decode_data_uri_bytes(src: &str) -> Option<(String, Vec<u8>)> {
    let trimmed = src.trim();
    if !trimmed
        .as_bytes()
        .get(..5)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"data:"))
    {
        return None;
    }
    let (meta, raw_payload) = trimmed[5..].split_once(',')?;
    let mut parts = meta.split(';').map(str::trim);
    let mime = parts.next().unwrap_or("").to_ascii_lowercase();
    let is_base64 = parts.any(|p| p.eq_ignore_ascii_case("base64"));
    let payload_body = raw_payload
        .split_once('#')
        .map_or(raw_payload, |(body, _)| body);

    let bytes = if is_base64 {
        use base64::Engine as _;
        use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

        let max_b64 = (MAX_DATA_IMAGE_BYTES / 3)
            .saturating_mul(4)
            .saturating_add(4);
        if payload_body.len() > max_b64.saturating_mul(3).saturating_add(1024) {
            return None;
        }
        let mut compact = Vec::with_capacity(payload_body.len().min(max_b64));
        for b in percent_encoding::percent_decode_str(payload_body) {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
                continue;
            }
            if compact.len() >= max_b64 {
                return None;
            }
            compact.push(b);
        }
        let engine = GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
        );
        let decoded = engine.decode(&compact).ok()?;
        if decoded.len() > MAX_DATA_IMAGE_BYTES {
            return None;
        }
        decoded
    } else {
        if payload_body.len() > MAX_DATA_IMAGE_BYTES.saturating_mul(3) {
            return None;
        }
        let mut decoded = Vec::with_capacity(payload_body.len().min(MAX_DATA_IMAGE_BYTES));
        for b in percent_encoding::percent_decode_str(payload_body) {
            if decoded.len() >= MAX_DATA_IMAGE_BYTES {
                return None;
            }
            decoded.push(b);
        }
        decoded
    };
    Some((mime, bytes))
}

fn parse_svg_dims(text: &str) -> Option<(u32, u32)> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("<svg") {
        return None;
    }
    let extract = |attr: &str| -> Option<u32> {
        let needle = format!("{attr}=");
        let idx = lower.find(&needle)?;
        let rest = text[idx + needle.len()..].trim_start();
        let val = if let Some(stripped) = rest.strip_prefix('"') {
            stripped.split('"').next()?
        } else if let Some(stripped) = rest.strip_prefix('\'') {
            stripped.split('\'').next()?
        } else {
            rest.split_whitespace().next()?
        };
        let digits: String = val
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let f: f64 = digits.parse().ok()?;
        (f.is_finite() && f >= 1.0).then_some(f.round() as u32)
    };
    let w = extract("width").unwrap_or(300);
    let h = extract("height").unwrap_or(150);
    Some((w.max(1), h.max(1)))
}

fn probe_image_bytes(bytes: &[u8], mime: &str) -> Option<(u32, u32)> {
    if bytes.is_empty() {
        return None;
    }
    if mime.contains("svg")
        && let Ok(text) = std::str::from_utf8(bytes)
        && let Some(dims) = parse_svg_dims(text)
    {
        return Some(dims);
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

fn read_content_type_header(scope: &mut v8::PinScope, resp: v8::Local<v8::Object>) -> String {
    let Some(hdrs) =
        get_prop(scope, resp, "headers").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return String::new();
    };
    let Some(keys) = hdrs.get_own_property_names(scope, v8::GetPropertyNamesArgs::default()) else {
        return String::new();
    };
    for i in 0..keys.length() {
        let Some(k) = keys.get_index(scope, i) else {
            continue;
        };
        let name = k.to_rust_string_lossy(scope);
        if name.eq_ignore_ascii_case("content-type")
            && let Some(v) = hdrs.get(scope, k)
            && let Some(s) = to_rust_string(scope, v)
        {
            return s.to_ascii_lowercase();
        }
    }
    String::new()
}

/// The image that a request was for, unless it wants another one by now.
fn image_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = v8::Local::<v8::Array>::try_from(data).ok()?;
    if let Ok(waiting) = data.get_index(scope, 2)?.try_cast::<v8::Array>() {
        done_waiting(scope, waiting);
    }
    let image = data.get_index(scope, 0)?.try_cast::<v8::Object>().ok()?;
    let number = data.get_index(scope, 1)?.uint32_value(scope)?;
    (current_img_gen(scope, image) == number).then_some(image)
}

fn img_fetch_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(el) = image_of(scope, args.data()) else {
        return;
    };

    let Ok(resp) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        settle_image(scope, el, None);
        return;
    };
    let ok = get_prop(scope, resp, "ok")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    let status = get_prop(scope, resp, "status")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    if !ok || !(200..300).contains(&status) {
        settle_image(scope, el, None);
        return;
    }
    let body = get_prop(scope, resp, "body")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if body.is_empty() {
        settle_image(scope, el, None);
        return;
    }
    let ctype = read_content_type_header(scope, resp);
    if ctype.contains("svg")
        && let Some(dims) = parse_svg_dims(&body)
    {
        settle_image(scope, el, Some(dims));
        return;
    }
    if ctype.starts_with("text/html")
        || ctype.starts_with("text/plain")
        || ctype.starts_with("application/json")
    {
        settle_image(scope, el, None);
        return;
    }
    if let Some(dims) = probe_image_bytes(body.as_bytes(), &ctype) {
        settle_image(scope, el, Some(dims));
    } else if ctype.starts_with("image/") {
        // Binary image bytes fetched through UTF-8 text response: preserve
        // load success with valid positive intrinsic fallback dimensions.
        settle_image(scope, el, Some((1, 1)));
    } else {
        settle_image(scope, el, None);
    }
}

fn img_fetch_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(el) = image_of(scope, args.data()) else {
        return;
    };
    settle_image(scope, el, None);
}

fn eval_image_load_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cfg) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(el) = cfg
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(node_id) = cfg.get_index(scope, 1).and_then(|v| v.uint32_value(scope)) else {
        return;
    };
    let Some(expected_gen) = cfg.get_index(scope, 2).and_then(|v| v.uint32_value(scope)) else {
        return;
    };
    if current_img_gen(scope, el) != expected_gen {
        return;
    }

    let raw_src = with_dom(scope, |dom| get_attr(dom, node_id, "src"))
        .flatten()
        .unwrap_or_default();
    let trimmed = raw_src.trim();
    if trimmed.is_empty() {
        clear_img_state(scope, el);
        return;
    }

    if crate::script_runner::is_data_uri(trimmed) {
        let dims = decode_data_uri_bytes(trimmed)
            .and_then(|(mime, bytes)| probe_image_bytes(&bytes, &mime));
        settle_image(scope, el, dims);
        return;
    }

    if trimmed
        .as_bytes()
        .get(..5)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"blob:"))
    {
        let dims = worker_ext::get_blob_bytes(trimmed)
            .and_then(|(bytes, mime)| probe_image_bytes(&bytes, &mime));
        settle_image(scope, el, dims);
        return;
    }

    let Some(full_url) = resolve_url(scope, trimmed)
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(String::from)
    else {
        settle_image(scope, el, None);
        return;
    };

    let Some(op_fetch) = WebIdlStore::get_captured_fn(scope, PRIV_IMG_OP_FETCH) else {
        settle_image(scope, el, None);
        return;
    };

    let (Some(url_v), Some(method_v), Some(body_v)) = (
        v8_str(scope, &full_url),
        v8_str(scope, "GET"),
        v8_str(scope, ""),
    ) else {
        settle_image(scope, el, None);
        return;
    };
    let headers_obj = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (
        v8_str(scope, "x-chromia-request-type"),
        v8_str(scope, "image"),
    ) {
        let _ = headers_obj.set(scope, k.into(), v.into());
    }
    if let (Some(k), Some(v)) = (
        v8_str(scope, "accept"),
        v8_str(scope, "image/avif,image/webp,image/apng,image/*,*/*;q=0.8"),
    ) {
        let _ = headers_obj.set(scope, k.into(), v.into());
    }

    let global = scope.get_current_context().global(scope);
    let promise_opt = {
        v8::tc_scope!(let tc, scope);
        op_fetch
            .call(
                tc,
                global.into(),
                &[
                    url_v.into(),
                    method_v.into(),
                    headers_obj.into(),
                    body_v.into(),
                ],
            )
            .and_then(|v| v8::Local::<v8::Promise>::try_from(v).ok())
    };
    let Some(promise) = promise_opt else {
        settle_image(scope, el, None);
        return;
    };

    let waiting = v8::Array::new_with_elements(scope, &[promise.into()]);
    wait_for_request(scope, waiting);
    let gen_v = v8::Integer::new_from_unsigned(scope, expected_gen);
    let cb_data = v8::Array::new_with_elements(scope, &[el.into(), gen_v.into(), waiting.into()]);
    let (Some(on_ok), Some(on_err)) = (
        v8::Function::builder(img_fetch_ok_cb)
            .length(1)
            .data(cb_data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(img_fetch_err_cb)
            .length(1)
            .data(cb_data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) else {
        settle_image(scope, el, None);
        return;
    };
    let _ = promise.then2(scope, on_ok, on_err);
}

/// Schedule asynchronous load/error evaluation whenever an `HTMLImageElement`'s
/// `src` attribute changes via `img.src = ...` or `img.setAttribute('src', ...)`.
pub(super) fn notify_image_src_changed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
) {
    if !WebIdlStore::is_instance(scope, el.into(), InterfaceId::HtmlImageElement) {
        return;
    }
    let raw_src = with_dom(scope, |dom| get_attr(dom, node_id, "src"))
        .flatten()
        .unwrap_or_default();
    if raw_src.trim().is_empty() {
        clear_img_state(scope, el);
        return;
    }

    let complete_v = v8::Boolean::new(scope, false);
    set_private(scope, el, PRIV_IMG_COMPLETE, complete_v.into());
    let gen_id = next_img_gen(scope, el);
    let id_v = v8::Integer::new_from_unsigned(scope, node_id);
    let gen_v = v8::Integer::new_from_unsigned(scope, gen_id);
    let payload = v8::Array::new_with_elements(scope, &[el.into(), id_v.into(), gen_v.into()]);
    if let Some(task) = v8::Function::builder(eval_image_load_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        && !timers::schedule_macrotask(scope, task)
    {
        scope.enqueue_microtask(task);
    }
}
