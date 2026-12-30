//! Native V8 implementation of WHATWG `URL` (URL Standard §6).
//!
//! Backed by Rust's `url::Url` (Servo's WHATWG URL parser) wrapped in
//! `Rc<RefCell<url::Url>>` so `url.searchParams` shares live state with its
//! parent `URL` instance. The `[SameObject]` `URLSearchParams` wrapper is
//! cached in a `v8::Private` slot on the `URL` object so V8's GC traces it
//! natively with zero reference cycles and zero JS-visible properties.

mod accessors;

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;
use rand::RngExt;

use super::blob;
use super::builder::{
    InterfaceBuilder, get_prop, require_construct_call, throw_type_error, to_rust_string, v8_str,
};
use super::media_rtc;
use super::store::{InterfaceId, WebIdlStore};

/// Isolate-scoped handle to `Deno.core.ops.{op_blob_register, op_blob_revoke}`
/// captured during `install(scope)` BEFORE `cleanup_bootstrap.js` strips
/// `globalThis.Deno`. Works in both the main window and child iframe realms.
struct BlobOpsSlot {
    register: Option<v8::Global<v8::Function>>,
    revoke: Option<v8::Global<v8::Function>>,
}

/// Capture `Deno.core.ops.{op_blob_register, op_blob_revoke}` into the isolate
/// slot if not already captured.
fn capture_blob_ops(scope: &mut v8::PinScope) {
    if scope.get_slot::<BlobOpsSlot>().is_some() {
        return;
    }
    let global = scope.get_current_context().global(scope);
    let ops_obj = get_prop(scope, global, "Deno")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|deno| get_prop(scope, deno, "core"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|core| get_prop(scope, core, "ops"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());

    let (register, revoke) = match ops_obj {
        Some(ops) => {
            let reg = get_prop(scope, ops, "op_blob_register")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                .map(|f| v8::Global::new(scope, f));
            let rev = get_prop(scope, ops, "op_blob_revoke")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                .map(|f| v8::Global::new(scope, f));
            (reg, rev)
        }
        None => (None, None),
    };

    scope.set_slot(BlobOpsSlot { register, revoke });
}

/// Parse a URL string with an optional base URL per WHATWG URL Standard.
fn parse_whatwg_url(input: &str, base: Option<&str>) -> Result<url::Url, &'static str> {
    match base {
        Some(base_str) => {
            let base_url = url::Url::parse(base_str).map_err(|_| "Invalid base URL")?;
            base_url.join(input).map_err(|_| "Invalid URL")
        }
        None => url::Url::parse(input).map_err(|_| "Invalid URL"),
    }
}

/// Construct a native `URL` instance wrapping an already-parsed `url::Url`.
pub fn new_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parsed: url::Url,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(parsed));
    WebIdlStore::new_instance(scope, InterfaceId::Url, state)
}

/// Extract the serialized `href` string if `val` is a native `URL` instance.
pub fn extract_href(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    let rc = WebIdlStore::clone_rc::<url::Url>(scope, val, InterfaceId::Url)?;
    let href = rc.borrow().as_str().to_string();
    Some(href)
}

/// Private V8 property key caching the `[SameObject]` live-linked
/// `URLSearchParams` on each `URL` instance.
pub(super) fn search_params_private_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Private>> {
    let name = v8_str(scope, "__bo_url_search_params__")?;
    Some(v8::Private::for_api(scope, Some(name)))
}

/// Parse leading ASCII digits for WHATWG `URL.prototype.port` / `host` setters.
pub(super) fn parse_leading_port_digits(raw: &str) -> Option<u16> {
    let trimmed = raw.trim_matches(|c: char| (c as u32) <= 0x20);
    let digit_end = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    if digit_end == 0 {
        return None;
    }
    trimmed[..digit_end].parse::<u16>().ok()
}

/// Generate a random RFC 4122 version 4 UUID string for `URL.createObjectURL`.
fn random_uuid_v4() -> String {
    let mut b: [u8; 16] = rand::rng().random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Read `globalThis.location.origin` (defaulting to `"null"` when unavailable).
fn current_location_origin(scope: &mut v8::PinScope) -> String {
    let global = scope.get_current_context().global(scope);
    let origin = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_prop(scope, loc, "origin"))
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
        .filter(|s| !s.is_empty());
    origin.unwrap_or_else(|| "null".to_string())
}

// ============================================================================
// Constructor & static methods
// ============================================================================

fn url_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "URL") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'URL': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(input) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let base = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(b) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(b)
    } else {
        None
    };

    match parse_whatwg_url(&input, base.as_deref()) {
        Ok(parsed) => {
            let state = Rc::new(RefCell::new(parsed));
            WebIdlStore::wrap(scope, args.this(), InterfaceId::Url, state);
        }
        Err(msg) => {
            throw_type_error(scope, &format!("Failed to construct 'URL': {msg}"));
        }
    }
}

fn url_can_parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'canParse' on 'URL': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(input) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let base = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(b) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(b)
    } else {
        None
    };
    rv.set_bool(parse_whatwg_url(&input, base.as_deref()).is_ok());
}

fn url_parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'parse' on 'URL': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(input) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let base = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(b) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(b)
    } else {
        None
    };
    match parse_whatwg_url(&input, base.as_deref()) {
        Ok(parsed) => {
            if let Some(obj) = new_url(scope, parsed) {
                rv.set(obj.into());
            }
        }
        Err(_) => rv.set_null(),
    }
}

fn url_create_object_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createObjectURL' on 'URL': 1 argument required, but only 0 present.",
        );
        return;
    }
    let arg = args.get(0);

    // W3C Media Source Extensions: `URL.createObjectURL(MediaSource)`.
    if WebIdlStore::is_instance(scope, arg, InterfaceId::MediaSource)
        && let Ok(ms_obj) = v8::Local::<v8::Object>::try_from(arg)
    {
        let origin = current_location_origin(scope);
        let blob_url = format!("blob:{origin}/{}", random_uuid_v4());
        media_rtc::register_media_source_url(scope, &blob_url, ms_obj);
        if let Some(out) = v8_str(scope, &blob_url) {
            rv.set(out.into());
        }
        return;
    }

    // Primary path: native Wave 1 Blob / File read directly in Rust.
    let extracted = blob::blob_bytes_and_type(scope, arg).or_else(|| {
        // Fallback for any legacy JS Blob carrying `_data: Uint8Array`.
        let obj = v8::Local::<v8::Object>::try_from(arg).ok()?;
        let data_val = get_prop(scope, obj, "_data")?;
        let view = v8::Local::<v8::ArrayBufferView>::try_from(data_val).ok()?;
        let len = view.byte_length();
        let mut bytes = vec![0u8; len];
        if len > 0 {
            let copied = view.copy_contents(&mut bytes);
            bytes.truncate(copied);
        }
        let mime = get_prop(scope, obj, "type")
            .filter(|v| v.is_string())
            .map(|v| v.to_rust_string_lossy(scope))
            .unwrap_or_default();
        Some((bytes, mime))
    });

    let Some((bytes, content_type)) = extracted else {
        throw_type_error(
            scope,
            "Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.",
        );
        return;
    };

    let origin = current_location_origin(scope);
    let blob_url = format!("blob:{origin}/{}", random_uuid_v4());

    // Register bytes into the Rust BlobRegistry via the captured deno_core op.
    let reg_fn = scope
        .get_slot::<BlobOpsSlot>()
        .and_then(|s| s.register.as_ref())
        .map(|g| v8::Local::new(scope, g));
    if let Some(f) = reg_fn {
        let len = bytes.len();
        let backing = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
        let ab = v8::ArrayBuffer::with_backing_store(scope, &backing);
        if let (Some(u8arr), Some(u_js), Some(ct_js)) = (
            v8::Uint8Array::new(scope, ab, 0, len),
            v8_str(scope, &blob_url),
            v8_str(scope, &content_type),
        ) {
            let undef = v8::undefined(scope);
            let _ = f.call(
                scope,
                undef.into(),
                &[u_js.into(), u8arr.into(), ct_js.into()],
            );
        }
    }

    if let Some(out) = v8_str(scope, &blob_url) {
        rv.set(out.into());
    }
}

fn url_revoke_object_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'revokeObjectURL' on 'URL': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(url_str) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    media_rtc::revoke_media_source_url(scope, &url_str);
    let rev_fn = scope
        .get_slot::<BlobOpsSlot>()
        .and_then(|s| s.revoke.as_ref())
        .map(|g| v8::Local::new(scope, g));
    if let Some(f) = rev_fn
        && let Some(u_js) = v8_str(scope, &url_str)
    {
        let undef = v8::undefined(scope);
        let _ = f.call(scope, undef.into(), &[u_js.into()]);
    }
}

/// Install the native `URL` interface into the current context and capture the
/// isolate's blob registry ops before `cleanup_bootstrap.js` runs.
pub fn install(scope: &mut v8::PinScope) {
    capture_blob_ops(scope);

    InterfaceBuilder::new(scope, InterfaceId::Url, url_ctor, 1)
        .getter_setter("href", accessors::get_href, accessors::set_href)
        .getter("origin", accessors::get_origin)
        .getter_setter("protocol", accessors::get_protocol, accessors::set_protocol)
        .getter_setter("username", accessors::get_username, accessors::set_username)
        .getter_setter("password", accessors::get_password, accessors::set_password)
        .getter_setter("host", accessors::get_host, accessors::set_host)
        .getter_setter("hostname", accessors::get_hostname, accessors::set_hostname)
        .getter_setter("port", accessors::get_port, accessors::set_port)
        .getter_setter("pathname", accessors::get_pathname, accessors::set_pathname)
        .getter_setter("search", accessors::get_search, accessors::set_search)
        .getter("searchParams", accessors::get_search_params)
        .getter_setter("hash", accessors::get_hash, accessors::set_hash)
        .method("toString", accessors::get_href, 0)
        .method("toJSON", accessors::get_href, 0)
        .static_method("canParse", url_can_parse, 1)
        .static_method("parse", url_parse, 1)
        .static_method("createObjectURL", url_create_object_url, 1)
        .static_method("revokeObjectURL", url_revoke_object_url, 1)
        .finish();
}
