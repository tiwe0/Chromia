//! Custom host-object binary serializer/deserializer for `v8::ValueSerializer`
//! / `v8::ValueDeserializer` supporting Wave 1–5 native `[Serializable]`
//! WebIDL interfaces (`DOMException`, `DOMRect*`, `DOMPoint*`, `DOMQuad`,
//! `DOMMatrix*`, `Blob`, `File`, `ImageBitmap`, `CryptoKey`) and rejecting
//! non-serializable WebIDL host objects with genuine `DataCloneError`.

use deno_core::v8;

use super::image_bitmap::{
    clone_image_bitmap_state, is_image_bitmap_detached, new_image_bitmap, ImageBitmapState,
    MAX_BITMAP_BYTES, MAX_BITMAP_DIM,
};
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::get_private;
use crate::js_runtime::webidl::canvas;
use crate::js_runtime::webidl::crypto;
use crate::js_runtime::webidl::dom_exception;
use crate::js_runtime::webidl::geometry::{
    new_dom_matrix, new_dom_matrix_readonly, new_dom_point, new_dom_point_readonly, new_dom_quad,
    new_dom_rect, new_dom_rect_readonly, DomPointState, DomRectState, Matrix4,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const HOST_FORMAT_VERSION: u32 = 1;
const MAX_SERIALIZED_BYTES: usize = 128 * 1024 * 1024;

const TAG_DOM_EXCEPTION: u32 = 1;
const TAG_DOM_RECT_READONLY: u32 = 2;
const TAG_DOM_RECT: u32 = 3;
const TAG_DOM_POINT_READONLY: u32 = 4;
const TAG_DOM_POINT: u32 = 5;
const TAG_DOM_QUAD: u32 = 6;
const TAG_DOM_MATRIX_READONLY: u32 = 7;
const TAG_DOM_MATRIX: u32 = 8;
const TAG_BLOB: u32 = 9;
const TAG_FILE: u32 = 10;
const TAG_IMAGE_BITMAP: u32 = 11;
const TAG_IMAGE_BITMAP_TRANSFER: u32 = 12;
const TAG_CRYPTO_KEY: u32 = 13;
const TAG_IMAGE_DATA: u32 = 14;

/// Throw a `DataCloneError` `DOMException` without calling JS
/// (`Error.captureStackTrace`), safe inside V8's `DisallowJavascriptExecutionScope`.
pub(super) fn throw_data_clone_no_stack(scope: &mut v8::PinScope, msg: &str) {
    if let Some(ex) = dom_exception::new_dom_exception_no_stack(scope, msg, "DataCloneError") {
        scope.throw_exception(ex.into());
    } else if let Some(s) = v8::String::new(scope, &format!("DataCloneError: {msg}")) {
        let err = v8::Exception::error(scope, s);
        scope.throw_exception(err);
    }
}

fn write_len_bytes(ser: &dyn v8::ValueSerializerHelper, bytes: &[u8]) -> Option<()> {
    let len = u32::try_from(bytes.len()).ok()?;
    ser.write_uint32(len);
    if !bytes.is_empty() {
        ser.write_raw_bytes(bytes);
    }
    Some(())
}

fn write_str(ser: &dyn v8::ValueSerializerHelper, s: &str) -> Option<()> {
    write_len_bytes(ser, s.as_bytes())
}

fn read_len_bytes(de: &dyn v8::ValueDeserializerHelper, max_len: usize) -> Option<Vec<u8>> {
    let mut len = 0u32;
    if !de.read_uint32(&mut len) {
        return None;
    }
    let len = len as usize;
    if len > max_len {
        return None;
    }
    if len == 0 {
        return Some(Vec::new());
    }
    Some(de.read_raw_bytes(len)?.to_vec())
}

fn read_str(de: &dyn v8::ValueDeserializerHelper, max_len: usize) -> Option<String> {
    let bytes = read_len_bytes(de, max_len)?;
    String::from_utf8(bytes).ok()
}

/// Returns `true` when `object` is a host object that our custom
/// `ValueSerializerImpl` must intercept (either to serialize a `[Serializable]`
/// native WebIDL interface or to reject a non-serializable host object with
/// `DataCloneError`). Performs zero JS execution (safe inside V8's
/// `DisallowJavascriptExecutionScope`).
pub(super) fn is_custom_host_object(
    scope: &mut v8::PinScope,
    object: v8::Local<v8::Object>,
    non_cloneable_singletons: &[v8::Local<v8::Value>],
) -> bool {
    if WebIdlStore::interface_of(scope, object.into()).is_some() {
        return true;
    }
    let global = scope.get_current_context().global(scope);
    if object.same_value(global.into()) {
        return true;
    }
    if let Some(creation_ctx) = object.get_creation_context(scope) {
        if creation_ctx.global(scope).same_value(object.into()) {
            return true;
        }
    }
    if WebIdlStore::is_host_event_target(scope, object) {
        return true;
    }
    for &singleton in non_cloneable_singletons {
        if object.same_value(singleton) {
            return true;
        }
    }
    false
}

/// Serialize a custom host object intercepted by [`is_custom_host_object`],
/// throwing `DataCloneError` for non-serializable host objects. Performs zero
/// JS execution (safe inside V8's `DisallowJavascriptExecutionScope`).
pub(super) fn write_custom_host_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    ser: &dyn v8::ValueSerializerHelper,
    transfer_bitmap_handles: &[u32],
) -> Option<bool> {
    let Some(iface) = WebIdlStore::interface_of(scope, object.into()) else {
        let global = scope.get_current_context().global(scope);
        let label = if object.same_value(global.into()) {
            "Window"
        } else {
            "Host"
        };
        throw_data_clone_no_stack(
            scope,
            &format!(
                "Failed to execute 'structuredClone' on 'Window': {label} object could not be cloned."
            ),
        );
        return None;
    };

    match iface {
        InterfaceId::DomException => {
            let (name, message) = dom_exception::dom_exception_parts(scope, object.into())
                .unwrap_or_else(|| ("Error".to_string(), String::new()));
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(TAG_DOM_EXCEPTION);
            write_str(ser, &name)?;
            write_str(ser, &message)?;
            Some(true)
        }
        InterfaceId::DomRectReadOnly | InterfaceId::DomRect => {
            let rc = WebIdlStore::clone_rc::<DomRectState>(
                scope,
                object.into(),
                InterfaceId::DomRectReadOnly,
            )?;
            let st = *rc.borrow();
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(if iface == InterfaceId::DomRect {
                TAG_DOM_RECT
            } else {
                TAG_DOM_RECT_READONLY
            });
            ser.write_double(st.x);
            ser.write_double(st.y);
            ser.write_double(st.width);
            ser.write_double(st.height);
            Some(true)
        }
        InterfaceId::DomPointReadOnly | InterfaceId::DomPoint => {
            let rc = WebIdlStore::clone_rc::<DomPointState>(
                scope,
                object.into(),
                InterfaceId::DomPointReadOnly,
            )?;
            let st = *rc.borrow();
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(if iface == InterfaceId::DomPoint {
                TAG_DOM_POINT
            } else {
                TAG_DOM_POINT_READONLY
            });
            ser.write_double(st.x);
            ser.write_double(st.y);
            ser.write_double(st.z);
            ser.write_double(st.w);
            Some(true)
        }
        InterfaceId::DomQuad => {
            let keys = [
                "__bo_quad_p1__",
                "__bo_quad_p2__",
                "__bo_quad_p3__",
                "__bo_quad_p4__",
            ];
            let mut pts = [DomPointState {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 1.0,
            }; 4];
            for (slot, key) in pts.iter_mut().zip(keys.iter()) {
                let pval = get_private(scope, object, key)?;
                let rc = WebIdlStore::clone_rc::<DomPointState>(
                    scope,
                    pval,
                    InterfaceId::DomPointReadOnly,
                )?;
                *slot = *rc.borrow();
            }
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(TAG_DOM_QUAD);
            for pt in &pts {
                ser.write_double(pt.x);
                ser.write_double(pt.y);
                ser.write_double(pt.z);
                ser.write_double(pt.w);
            }
            Some(true)
        }
        InterfaceId::DomMatrixReadOnly | InterfaceId::DomMatrix => {
            let rc = WebIdlStore::clone_rc::<Matrix4>(
                scope,
                object.into(),
                InterfaceId::DomMatrixReadOnly,
            )?;
            let mat = *rc.borrow();
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(if iface == InterfaceId::DomMatrix {
                TAG_DOM_MATRIX
            } else {
                TAG_DOM_MATRIX_READONLY
            });
            ser.write_uint32(u32::from(mat.is_2d));
            for entry in &mat.m {
                ser.write_double(*entry);
            }
            Some(true)
        }
        InterfaceId::Blob => {
            let (bytes, mime) = blob::blob_bytes_and_type(scope, object.into())?;
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(TAG_BLOB);
            write_str(ser, &mime)?;
            write_len_bytes(ser, &bytes)?;
            Some(true)
        }
        InterfaceId::File => {
            let (bytes, mime) = blob::blob_bytes_and_type(scope, object.into())?;
            let name = blob::file_name(scope, object.into()).unwrap_or_default();
            let last_modified = blob::file_last_modified(scope, object.into()).unwrap_or(0.0);
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(TAG_FILE);
            write_str(ser, &name)?;
            write_str(ser, &mime)?;
            ser.write_double(last_modified);
            write_len_bytes(ser, &bytes)?;
            Some(true)
        }
        InterfaceId::ImageBitmap => {
            if is_image_bitmap_detached(scope, object.into()) {
                throw_data_clone_no_stack(
                    scope,
                    "Failed to execute 'structuredClone' on 'Window': An ImageBitmap is detached and could not be cloned.",
                );
                return None;
            }
            if let Some((_, handle_id)) =
                WebIdlStore::unwrap_handle(scope, object.into(), InterfaceId::ImageBitmap)
            {
                if let Some(pos) = transfer_bitmap_handles.iter().position(|&h| h == handle_id) {
                    ser.write_uint32(HOST_FORMAT_VERSION);
                    ser.write_uint32(TAG_IMAGE_BITMAP_TRANSFER);
                    ser.write_uint32(u32::try_from(pos).ok()?);
                    return Some(true);
                }
            }
            match clone_image_bitmap_state(scope, object.into()) {
                Ok(Some(st)) => {
                    ser.write_uint32(HOST_FORMAT_VERSION);
                    ser.write_uint32(TAG_IMAGE_BITMAP);
                    ser.write_uint32(st.width);
                    ser.write_uint32(st.height);
                    write_len_bytes(ser, &st.pixels)?;
                    Some(true)
                }
                _ => {
                    throw_data_clone_no_stack(
                        scope,
                        "Failed to execute 'structuredClone' on 'Window': An ImageBitmap is detached and could not be cloned.",
                    );
                    None
                }
            }
        }
        InterfaceId::CryptoKey => {
            let Some(bytes) = crypto::serialize_crypto_key(scope, object.into()) else {
                throw_data_clone_no_stack(
                    scope,
                    "Failed to execute 'structuredClone' on 'Window': CryptoKey object could not be cloned.",
                );
                return None;
            };
            ser.write_uint32(HOST_FORMAT_VERSION);
            ser.write_uint32(TAG_CRYPTO_KEY);
            write_len_bytes(ser, &bytes)?;
            Some(true)
        }
        InterfaceId::ImageData => match canvas::extract_image_data_for_clone(scope, object) {
            Ok(parts) => {
                ser.write_uint32(HOST_FORMAT_VERSION);
                ser.write_uint32(TAG_IMAGE_DATA);
                ser.write_uint32(parts.width);
                ser.write_uint32(parts.height);
                write_str(ser, &parts.color_space)?;
                write_len_bytes(ser, &parts.bytes)?;
                Some(true)
            }
            Err(msg) => {
                throw_data_clone_no_stack(
                    scope,
                    &format!("Failed to execute 'structuredClone' on 'Window': {msg}"),
                );
                None
            }
        },
        other => {
            throw_data_clone_no_stack(
                scope,
                &format!(
                    "Failed to execute 'structuredClone' on 'Window': {} object could not be cloned.",
                    other.name()
                ),
            );
            None
        }
    }
}

/// Reconstruct a custom host object previously written by
/// [`write_custom_host_object`].
pub(super) fn read_custom_host_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    de: &dyn v8::ValueDeserializerHelper,
    transferred_bitmaps: &mut [Option<ImageBitmapState>],
) -> Option<v8::Local<'s, v8::Object>> {
    let mut version = 0u32;
    let mut tag = 0u32;
    if !de.read_uint32(&mut version) || version != HOST_FORMAT_VERSION {
        return None;
    }
    if !de.read_uint32(&mut tag) {
        return None;
    }

    match tag {
        TAG_DOM_EXCEPTION => {
            let name = read_str(de, 4096)?;
            let message = read_str(de, 1024 * 1024)?;
            dom_exception::new_dom_exception_no_stack(scope, &message, &name)
        }
        TAG_DOM_RECT_READONLY | TAG_DOM_RECT => {
            let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
            if !de.read_double(&mut x)
                || !de.read_double(&mut y)
                || !de.read_double(&mut w)
                || !de.read_double(&mut h)
            {
                return None;
            }
            if tag == TAG_DOM_RECT {
                new_dom_rect(scope, x, y, w, h)
            } else {
                new_dom_rect_readonly(scope, x, y, w, h)
            }
        }
        TAG_DOM_POINT_READONLY | TAG_DOM_POINT => {
            let (mut x, mut y, mut z, mut w) = (0.0, 0.0, 0.0, 1.0);
            if !de.read_double(&mut x)
                || !de.read_double(&mut y)
                || !de.read_double(&mut z)
                || !de.read_double(&mut w)
            {
                return None;
            }
            if tag == TAG_DOM_POINT {
                new_dom_point(scope, x, y, z, w)
            } else {
                new_dom_point_readonly(scope, x, y, z, w)
            }
        }
        TAG_DOM_QUAD => {
            let mut pts = [DomPointState {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 1.0,
            }; 4];
            for pt in &mut pts {
                if !de.read_double(&mut pt.x)
                    || !de.read_double(&mut pt.y)
                    || !de.read_double(&mut pt.z)
                    || !de.read_double(&mut pt.w)
                {
                    return None;
                }
            }
            new_dom_quad(scope, pts)
        }
        TAG_DOM_MATRIX_READONLY | TAG_DOM_MATRIX => {
            let mut is_2d_raw = 0u32;
            if !de.read_uint32(&mut is_2d_raw) {
                return None;
            }
            let mut m = [0.0f64; 16];
            for entry in &mut m {
                if !de.read_double(entry) {
                    return None;
                }
            }
            let mat = Matrix4 {
                m,
                is_2d: is_2d_raw != 0,
            };
            if tag == TAG_DOM_MATRIX {
                new_dom_matrix(scope, mat)
            } else {
                new_dom_matrix_readonly(scope, mat)
            }
        }
        TAG_BLOB => {
            let mime = read_str(de, 4096)?;
            let bytes = read_len_bytes(de, MAX_SERIALIZED_BYTES)?;
            blob::new_blob(scope, bytes, mime)
        }
        TAG_FILE => {
            let name = read_str(de, 65536)?;
            let mime = read_str(de, 4096)?;
            let mut last_modified = 0.0;
            if !de.read_double(&mut last_modified) {
                return None;
            }
            let bytes = read_len_bytes(de, MAX_SERIALIZED_BYTES)?;
            blob::new_file(scope, bytes, name, mime, last_modified)
        }
        TAG_IMAGE_BITMAP => {
            let (mut width, mut height) = (0u32, 0u32);
            if !de.read_uint32(&mut width) || !de.read_uint32(&mut height) {
                return None;
            }
            if width > MAX_BITMAP_DIM || height > MAX_BITMAP_DIM {
                return None;
            }
            let pixels = read_len_bytes(de, MAX_BITMAP_BYTES)?;
            new_image_bitmap(
                scope,
                ImageBitmapState {
                    width,
                    height,
                    pixels,
                    closed: false,
                },
            )
        }
        TAG_IMAGE_BITMAP_TRANSFER => {
            let mut idx = 0u32;
            if !de.read_uint32(&mut idx) {
                return None;
            }
            let state = transferred_bitmaps.get_mut(idx as usize)?.take()?;
            new_image_bitmap(scope, state)
        }
        TAG_CRYPTO_KEY => {
            let bytes = read_len_bytes(de, 128 * 1024)?;
            crypto::deserialize_crypto_key(scope, &bytes)
        }
        TAG_IMAGE_DATA => {
            let (mut width, mut height) = (0u32, 0u32);
            if !de.read_uint32(&mut width) || !de.read_uint32(&mut height) {
                return None;
            }
            if width == 0 || height == 0 || width > MAX_BITMAP_DIM || height > MAX_BITMAP_DIM {
                return None;
            }
            let color_space = read_str(de, 64)?;
            let bytes = read_len_bytes(de, MAX_BITMAP_BYTES)?;
            canvas::new_image_data(scope, width, height, &bytes, &color_space)
        }
        _ => None,
    }
}
