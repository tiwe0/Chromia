//! Native V8 implementation of WHATWG HTML §4.12.5.1.16 `ImageData`
//! (`InterfaceId::ImageData = 178`, `[Exposed=(Window,Worker)]`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global`.
//! - The backing `Uint8ClampedArray` lives in `v8::Private` (`PRIV_IMAGEDATA_DATA`)
//!   on the `ImageData` object itself so V8's GC traces ownership naturally.
//! - Allocation dimensions and total bytes are strictly capped by
//!   `MAX_CANVAS_DIM` (16,384) and `MAX_CANVAS_BYTES` (64 MiB).
//! - [`new_image_data`] and [`extract_image_data_for_clone`] execute zero JS,
//!   making them safe inside V8 `DisallowJavascriptExecutionScope` callbacks
//!   (`structuredClone` host-object serialization/deserialization).

use deno_core::v8;

use super::{MAX_CANVAS_BYTES, MAX_CANVAS_DIM};
use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_dom_exception, throw_range_error,
    throw_type_error, try_get_opt_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_IMAGEDATA_DATA: &str = "__bo_imagedata_data__";

#[derive(Debug, Clone)]
struct ImageDataState {
    width: u32,
    height: u32,
    color_space: String,
}

/// Pure-Rust snapshot of a native `ImageData` instance for `structuredClone`
/// and `createImageBitmap` without executing any JS.
#[derive(Debug, Clone)]
pub struct ImageDataParts {
    pub width: u32,
    pub height: u32,
    pub color_space: String,
    pub bytes: Vec<u8>,
}

/// Register and install the native `ImageData` interface in the current realm.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::ImageData, image_data_ctor, 2)
        .getter("width", id_get_width)
        .getter("height", id_get_height)
        .getter("data", id_get_data)
        .getter("colorSpace", id_get_color_space)
        .getter("pixelFormat", id_get_pixel_format)
        .finish();
}

/// Parse optional `ImageDataSettings` (`{ colorSpace?: "srgb" | "display-p3" }`).
pub(super) fn parse_color_space_settings(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    context: &str,
) -> Result<String, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok("srgb".to_string());
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!("{context}: The provided value is not of type 'ImageDataSettings'."),
        );
        return Err(());
    };
    let Some(cs) = try_get_opt_string(scope, obj, "colorSpace")? else {
        return Ok("srgb".to_string());
    };
    match cs.as_str() {
        "srgb" | "display-p3" => Ok(cs),
        other => {
            throw_type_error(
                scope,
                &format!(
                    "{context}: The provided value '{other}' is not a valid enum value of type PredefinedColorSpace."
                ),
            );
            Err(())
        }
    }
}

/// Construct a fresh native `ImageData` with copied RGBA bytes (zero JS
/// execution — safe inside V8 `DisallowJavascriptExecutionScope`).
pub fn new_image_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
    pixels: &[u8],
    color_space: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    if width == 0 || height == 0 || width > MAX_CANVAS_DIM || height > MAX_CANVAS_DIM {
        return None;
    }
    let byte_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if byte_len > MAX_CANVAS_BYTES {
        return None;
    }
    let mut backing = vec![0u8; byte_len];
    let copy_len = pixels.len().min(byte_len);
    backing[..copy_len].copy_from_slice(&pixels[..copy_len]);

    let store = v8::ArrayBuffer::new_backing_store_from_vec(backing).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
    let clamped = v8::Uint8ClampedArray::new(scope, ab, 0, byte_len)?;

    let state = ImageDataState {
        width,
        height,
        color_space: if color_space == "display-p3" {
            "display-p3".to_string()
        } else {
            "srgb".to_string()
        },
    };
    let obj = WebIdlStore::new_instance(scope, InterfaceId::ImageData, state)?;
    set_private(scope, obj, PRIV_IMAGEDATA_DATA, clamped.into());
    Some(obj)
}

/// Extract `(width, height, color_space, bytes)` directly from a native
/// `ImageData` without executing JS (safe inside `DisallowJavascriptExecutionScope`).
pub fn extract_image_data_for_clone(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
) -> Result<ImageDataParts, &'static str> {
    let Some(st) = WebIdlStore::with_state::<ImageDataState, _>(
        scope,
        obj.into(),
        InterfaceId::ImageData,
        Clone::clone,
    ) else {
        return Err("Invalid ImageData instance.");
    };
    let Some(data_val) = get_private(scope, obj, PRIV_IMAGEDATA_DATA) else {
        return Err("ImageData has no backing pixel buffer.");
    };
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(data_val) else {
        return Err("ImageData backing pixel buffer is invalid.");
    };
    if view.buffer(scope).is_some_and(|ab| ab.was_detached()) {
        return Err("An ImageData buffer is detached and could not be cloned.");
    }
    let expected = (st.width as usize)
        .saturating_mul(st.height as usize)
        .saturating_mul(4);
    if expected > MAX_CANVAS_BYTES || view.byte_length() < expected {
        return Err("ImageData pixel buffer dimensions are out of bounds.");
    }
    let mut bytes = vec![0u8; expected];
    let _ = view.copy_contents(&mut bytes);
    Ok(ImageDataParts {
        width: st.width,
        height: st.height,
        color_space: st.color_space,
        bytes,
    })
}

/// Extract `(width, height, color_space)` from a native `ImageData` if `val` is one.
pub(super) fn image_data_meta(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<(u32, u32, String)> {
    WebIdlStore::with_state::<ImageDataState, _>(scope, val, InterfaceId::ImageData, |st| {
        (st.width, st.height, st.color_space.clone())
    })
}

/// Extract `(width, height, bytes)` from a native `ImageData` for `putImageData`,
/// throwing `InvalidStateError` if its underlying `ArrayBuffer` was detached.
pub(super) fn extract_image_data_pixels(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    method: &str,
) -> Result<Option<(u32, u32, Vec<u8>)>, ()> {
    if !WebIdlStore::is_instance(scope, val, InterfaceId::ImageData) {
        return Ok(None);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Ok(None);
    };
    match extract_image_data_for_clone(scope, obj) {
        Ok(parts) => Ok(Some((parts.width, parts.height, parts.bytes))),
        Err(msg) => {
            throw_dom_exception(
                scope,
                &format!("Failed to execute '{method}' on 'CanvasRenderingContext2D': {msg}"),
                "InvalidStateError",
            );
            Err(())
        }
    }
}

fn parse_positive_dim(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    axis: &str,
) -> Result<u32, ()> {
    let n = val.uint32_value(scope).ok_or(())?;
    if n == 0 {
        throw_dom_exception(
            scope,
            &format!("Failed to construct 'ImageData': The source {axis} is zero or not a number."),
            "IndexSizeError",
        );
        return Err(());
    }
    Ok(n)
}

fn image_data_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ImageData") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'ImageData': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }

    let arg0 = args.get(0);
    // Overload 2: `new ImageData(data: Uint8ClampedArray, sw, sh?, settings?)`
    if arg0.is_uint8_clamped_array() {
        let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(arg0) else {
            return;
        };
        if view.buffer(scope).is_some_and(|ab| ab.was_detached()) {
            throw_dom_exception(
                scope,
                "Failed to construct 'ImageData': The input data buffer is detached.",
                "InvalidStateError",
            );
            return;
        }
        let byte_len = view.byte_length();
        if byte_len == 0 || !byte_len.is_multiple_of(4) {
            throw_dom_exception(
                scope,
                "Failed to construct 'ImageData': The input data byte length is not a multiple of 4.",
                "InvalidStateError",
            );
            return;
        }
        let Ok(sw) = parse_positive_dim(scope, args.get(1), "width") else {
            return;
        };
        let pixel_count = byte_len / 4;
        if !(pixel_count).is_multiple_of(sw as usize) {
            throw_dom_exception(
                scope,
                "Failed to construct 'ImageData': The input data byte length is not a multiple of (4 * width).",
                "IndexSizeError",
            );
            return;
        }
        let computed_sh = pixel_count / (sw as usize);
        let Ok(computed_sh_u32) = u32::try_from(computed_sh) else {
            throw_range_error(
                scope,
                "Failed to construct 'ImageData': The input dimensions exceed supported limits.",
            );
            return;
        };
        let sh = if args.length() >= 3 && !args.get(2).is_undefined() {
            let Ok(given_sh) = parse_positive_dim(scope, args.get(2), "height") else {
                return;
            };
            if given_sh != computed_sh_u32 {
                throw_dom_exception(
                    scope,
                    "Failed to construct 'ImageData': The input data byte length is not equal to (4 * width * height).",
                    "IndexSizeError",
                );
                return;
            }
            given_sh
        } else {
            computed_sh_u32
        };
        let settings_val = if args.length() >= 4 {
            args.get(3)
        } else {
            v8::undefined(scope).into()
        };
        let Ok(color_space) =
            parse_color_space_settings(scope, settings_val, "Failed to construct 'ImageData'")
        else {
            return;
        };
        let this = args.this();
        set_private(scope, this, PRIV_IMAGEDATA_DATA, arg0);
        WebIdlStore::wrap(
            scope,
            this,
            InterfaceId::ImageData,
            ImageDataState {
                width: sw,
                height: sh,
                color_space,
            },
        );
        return;
    }

    if arg0.is_array_buffer_view() || arg0.is_array_buffer() {
        throw_type_error(
            scope,
            "Failed to construct 'ImageData': parameter 1 is not of type 'Uint8ClampedArray'.",
        );
        return;
    }

    // Overload 1: `new ImageData(sw, sh, settings?)`
    let Ok(sw) = parse_positive_dim(scope, arg0, "width") else {
        return;
    };
    let Ok(sh) = parse_positive_dim(scope, args.get(1), "height") else {
        return;
    };
    let settings_val = if args.length() >= 3 {
        args.get(2)
    } else {
        v8::undefined(scope).into()
    };
    let Ok(color_space) =
        parse_color_space_settings(scope, settings_val, "Failed to construct 'ImageData'")
    else {
        return;
    };
    let Some(byte_len) = (sw as usize)
        .checked_mul(sh as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        throw_range_error(
            scope,
            "Failed to construct 'ImageData': Out of memory at ImageData creation.",
        );
        return;
    };
    if sw > MAX_CANVAS_DIM || sh > MAX_CANVAS_DIM || byte_len > MAX_CANVAS_BYTES {
        throw_range_error(
            scope,
            "Failed to construct 'ImageData': ImageData dimensions exceed supported limits.",
        );
        return;
    }

    let ab = v8::ArrayBuffer::new(scope, byte_len);
    let Some(clamped) = v8::Uint8ClampedArray::new(scope, ab, 0, byte_len) else {
        throw_range_error(
            scope,
            "Failed to construct 'ImageData': Out of memory at ImageData creation.",
        );
        return;
    };
    let this = args.this();
    set_private(scope, this, PRIV_IMAGEDATA_DATA, clamped.into());
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::ImageData,
        ImageDataState {
            width: sw,
            height: sh,
            color_space,
        },
    );
}

fn id_get_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(w) = WebIdlStore::with_state::<ImageDataState, _>(
        scope,
        args.this().into(),
        InterfaceId::ImageData,
        |st| st.width,
    ) {
        rv.set_uint32(w);
    }
}

fn id_get_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(h) = WebIdlStore::with_state::<ImageDataState, _>(
        scope,
        args.this().into(),
        InterfaceId::ImageData,
        |st| st.height,
    ) {
        rv.set_uint32(h);
    }
}

fn id_get_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_IMAGEDATA_DATA) {
        rv.set(val);
    }
}

fn id_get_color_space<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(cs) = WebIdlStore::with_state::<ImageDataState, _>(
        scope,
        args.this().into(),
        InterfaceId::ImageData,
        |st| st.color_space.clone(),
    ) {
        if let Some(s) = v8_str(scope, &cs) {
            rv.set(s.into());
        }
    }
}

fn id_get_pixel_format<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "rgba-unorm8") {
        rv.set(s.into());
    }
}
