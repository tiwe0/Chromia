//! Native V8 implementation of WHATWG HTML §2.7 `structuredClone(value, options)`
//! backed by `v8::ValueSerializer` / `v8::ValueDeserializer`, plus native wire
//! serialization helpers for cross-thread Worker messaging.
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Buffer copies for `options.transfer` use `v8::Uint8Array::copy_contents`
//!   (never raw `get_backing_store` slicing).
//! - Transfer detachment (`ArrayBuffer::detach` / `ImageBitmap::close`) happens
//!   strictly AFTER `ValueSerializer::write_value` succeeds, matching HTML §2.7.

use std::cell::RefCell;

use base64::Engine as _;
use deno_core::v8;
use v8::{ValueDeserializerHelper, ValueSerializerHelper};

use super::host_objects::{
    is_custom_host_object, read_custom_host_object, throw_data_clone_no_stack,
    write_custom_host_object,
};
use super::image_bitmap::{
    is_image_bitmap_detached, take_image_bitmap_for_transfer, ImageBitmapState,
};
use crate::js_runtime::webidl::builder::{
    get_prop, throw_dom_exception, throw_type_error, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const WIRE_ENVELOPE_KEY: &str = "__bo_v8s";
const MAX_TRANSFER_LIST: usize = 65_536;

struct CloneSerializerDelegate<'s> {
    transfer_bitmap_handles: Vec<u32>,
    non_cloneable_singletons: Vec<v8::Local<'s, v8::Value>>,
}

impl v8::ValueSerializerImpl for CloneSerializerDelegate<'_> {
    fn throw_data_clone_error<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        message: v8::Local<'s, v8::String>,
    ) {
        let raw = message.to_rust_string_lossy(scope);
        let msg = if raw.starts_with("Failed to execute") {
            raw
        } else {
            format!("Failed to execute 'structuredClone' on 'Window': {raw}")
        };
        throw_data_clone_no_stack(scope, &msg);
    }

    fn has_custom_host_object(&self, _isolate: &v8::Isolate) -> bool {
        true
    }

    fn is_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<bool> {
        Some(is_custom_host_object(
            scope,
            object,
            &self.non_cloneable_singletons,
        ))
    }

    fn write_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        serializer: &dyn ValueSerializerHelper,
    ) -> Option<bool> {
        write_custom_host_object(scope, object, serializer, &self.transfer_bitmap_handles)
    }
}

/// Capture non-cloneable JS-backed host singletons (`navigator`, `screen`)
/// BEFORE entering `ValueSerializer::write_value` so `is_host_object` never
/// invokes JS getters inside V8's `DisallowJavascriptExecutionScope`.
fn capture_non_cloneable_singletons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Vec<v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let mut out = Vec::with_capacity(2);
    for key in ["navigator", "screen"] {
        if let Some(val) = get_prop(scope, global, key) {
            if val.is_object() {
                out.push(val);
            }
        }
    }
    out
}

struct CloneDeserializerDelegate {
    transferred_bitmaps: RefCell<Vec<Option<ImageBitmapState>>>,
}

impl v8::ValueDeserializerImpl for CloneDeserializerDelegate {
    fn read_host_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        deserializer: &dyn ValueDeserializerHelper,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let mut bitmaps = self.transferred_bitmaps.borrow_mut();
        read_custom_host_object(scope, deserializer, &mut bitmaps)
    }
}

/// Collect a JS iterable (`Symbol.iterator`) into a `Vec<Local<Value>>`,
/// propagating any JS exceptions cleanly (`None` = exception already thrown).
fn collect_js_iterable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iterable: v8::Local<'s, v8::Value>,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(iterable) {
        let len = arr.length();
        // Fast path for standard dense arrays whose Symbol.iterator has not been
        // overridden — fall back to full iterator protocol for custom iterators.
        let sym_iter = v8::Symbol::get_iterator(scope);
        let obj: v8::Local<v8::Object> = arr.into();
        if obj.has_own_property(scope, sym_iter.into()) != Some(true) {
            let mut out = Vec::with_capacity((len as usize).min(MAX_TRANSFER_LIST));
            for i in 0..len {
                if out.len() >= MAX_TRANSFER_LIST {
                    throw_dom_exception(
                        scope,
                        "Failed to execute 'structuredClone' on 'Window': Transfer list exceeds maximum size.",
                        "DataCloneError",
                    );
                    return None;
                }
                let elem = arr.get_index(scope, i)?;
                out.push(elem);
            }
            return Some(out);
        }
    }

    let Ok(obj) = v8::Local::<v8::Object>::try_from(iterable) else {
        throw_type_error(
            scope,
            "Failed to execute 'structuredClone': The provided value cannot be converted to a sequence.",
        );
        return None;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_method_val = obj.get(scope, sym_iter.into())?;
    let Ok(iter_method) = v8::Local::<v8::Function>::try_from(iter_method_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'structuredClone': The provided value is not iterable.",
        );
        return None;
    };
    let iter_val = iter_method.call(scope, obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'structuredClone': Iterator result is not an object.",
        );
        return None;
    };
    let next_val = try_get_prop(scope, iter_obj, "next").ok()?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'structuredClone': Iterator does not have a callable next() method.",
        );
        return None;
    };

    let mut out = Vec::new();
    loop {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(
                scope,
                "Failed to execute 'structuredClone': Iterator step is not an object.",
            );
            return None;
        };
        let done = try_get_prop(scope, step_obj, "done")
            .ok()?
            .boolean_value(scope);
        if done {
            break;
        }
        if out.len() >= MAX_TRANSFER_LIST {
            throw_dom_exception(
                scope,
                "Failed to execute 'structuredClone' on 'Window': Transfer list exceeds maximum size.",
                "DataCloneError",
            );
            return None;
        }
        let val = try_get_prop(scope, step_obj, "value").ok()?;
        out.push(val);
    }
    Some(out)
}

/// Copy bytes out of an `ArrayBuffer`, detach it, and construct a replacement
/// `ArrayBuffer` (preserving `resizable` + `maxByteLength` when applicable).
fn transfer_and_detach_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ab: v8::Local<'s, v8::ArrayBuffer>,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    if ab.was_detached() || !ab.is_detachable() {
        throw_dom_exception(
            scope,
            "Failed to execute 'structuredClone' on 'Window': An ArrayBuffer is detached and could not be cloned.",
            "DataCloneError",
        );
        return None;
    }
    let byte_len = ab.byte_length();
    let resizable = ab.is_resizable_by_user_javascript();
    let max_len = if resizable {
        let ab_obj: v8::Local<v8::Object> = ab.into();
        let max_val = try_get_prop(scope, ab_obj, "maxByteLength").ok()?;
        max_val
            .number_value(scope)
            .map(|n| (n.max(0.0) as usize).max(byte_len))
            .unwrap_or(byte_len)
    } else {
        byte_len
    };

    let mut bytes = vec![0u8; byte_len];
    if byte_len > 0 {
        let u8_view = v8::Uint8Array::new(scope, ab, 0, byte_len)?;
        let copied = u8_view.copy_contents(&mut bytes);
        bytes.truncate(copied);
    }

    // Detach source buffer cleanly (requires V8 158 detach call).
    if ab.detach(None) != Some(true) {
        throw_dom_exception(
            scope,
            "Failed to execute 'structuredClone' on 'Window': An ArrayBuffer could not be detached.",
            "DataCloneError",
        );
        return None;
    }

    if resizable {
        let store =
            v8::ArrayBuffer::new_resizable_backing_store(bytes.len(), max_len).make_shared();
        let new_ab = v8::ArrayBuffer::with_backing_store(scope, &store);
        if !bytes.is_empty() {
            let tmp_store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
            let tmp_ab = v8::ArrayBuffer::with_backing_store(scope, &tmp_store);
            let src_u8 = v8::Uint8Array::new(scope, tmp_ab, 0, tmp_ab.byte_length())?;
            let dst_u8 = v8::Uint8Array::new(scope, new_ab, 0, new_ab.byte_length())?;
            let dst_obj: v8::Local<v8::Object> = dst_u8.into();
            let set_val = try_get_prop(scope, dst_obj, "set").ok()?;
            if let Ok(set_fn) = v8::Local::<v8::Function>::try_from(set_val) {
                set_fn.call(scope, dst_obj.into(), &[src_u8.into()])?;
            }
        }
        Some(new_ab)
    } else if bytes.is_empty() {
        Some(v8::ArrayBuffer::new(scope, 0))
    } else {
        let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
        Some(v8::ArrayBuffer::with_backing_store(scope, &store))
    }
}

/// Core structured clone algorithm callable both from `globalThis.structuredClone`
/// and from internal Rust WebIDL peers (e.g., `MessagePort`, `History`).
pub fn structured_clone_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    options: Option<v8::Local<'s, v8::Value>>,
) -> Option<v8::Local<'s, v8::Value>> {
    let mut transfer_buffers: Vec<(u32, v8::Local<'s, v8::ArrayBuffer>)> = Vec::new();
    let mut transfer_bitmaps: Vec<(u32, v8::Local<'s, v8::Object>)> = Vec::new();
    let mut transfer_bitmap_handles: Vec<u32> = Vec::new();

    if let Some(opts_val) = options {
        if !opts_val.is_undefined() && !opts_val.is_null() {
            let Ok(opts_obj) = v8::Local::<v8::Object>::try_from(opts_val) else {
                throw_type_error(
                    scope,
                    "Failed to execute 'structuredClone': The provided value is not of type 'StructuredSerializeOptions'.",
                );
                return None;
            };
            let transfer_val = try_get_prop(scope, opts_obj, "transfer").ok()?;
            if !transfer_val.is_undefined() {
                let items = collect_js_iterable(scope, transfer_val)?;
                for (idx, item) in items.into_iter().enumerate() {
                    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(item) {
                        if transfer_buffers
                            .iter()
                            .any(|(_, prev)| prev.same_value(ab.into()))
                        {
                            throw_dom_exception(
                                scope,
                                &format!(
                                    "Failed to execute 'structuredClone' on 'Window': ArrayBuffer at index {idx} is a duplicate of an earlier ArrayBuffer."
                                ),
                                "DataCloneError",
                            );
                            return None;
                        }
                        if ab.was_detached() || !ab.is_detachable() {
                            throw_dom_exception(
                                scope,
                                "Failed to execute 'structuredClone' on 'Window': An ArrayBuffer is detached and could not be cloned.",
                                "DataCloneError",
                            );
                            return None;
                        }
                        let tid = u32::try_from(transfer_buffers.len()).ok()?;
                        transfer_buffers.push((tid, ab));
                    } else if let Some((_, handle_id)) =
                        WebIdlStore::unwrap_handle(scope, item, InterfaceId::ImageBitmap)
                    {
                        if transfer_bitmap_handles.contains(&handle_id) {
                            throw_dom_exception(
                                scope,
                                &format!(
                                    "Failed to execute 'structuredClone' on 'Window': ImageBitmap at index {idx} is a duplicate of an earlier ImageBitmap."
                                ),
                                "DataCloneError",
                            );
                            return None;
                        }
                        if is_image_bitmap_detached(scope, item) {
                            throw_dom_exception(
                                scope,
                                "Failed to execute 'structuredClone' on 'Window': An ImageBitmap is detached and could not be cloned.",
                                "DataCloneError",
                            );
                            return None;
                        }
                        let obj = v8::Local::<v8::Object>::try_from(item).ok()?;
                        transfer_bitmap_handles.push(handle_id);
                        transfer_bitmaps.push((handle_id, obj));
                    } else {
                        throw_dom_exception(
                            scope,
                            &format!(
                                "Failed to execute 'structuredClone' on 'Window': Value at index {idx} does not have a transferable type."
                            ),
                            "DataCloneError",
                        );
                        return None;
                    }
                }
            }
        }
    }

    let non_cloneable_singletons = capture_non_cloneable_singletons(scope);
    let context = scope.get_current_context();
    let serializer = v8::ValueSerializer::new(
        scope,
        Box::new(CloneSerializerDelegate {
            transfer_bitmap_handles,
            non_cloneable_singletons,
        }),
    );
    serializer.write_header();
    for (tid, ab) in &transfer_buffers {
        serializer.transfer_array_buffer(*tid, *ab);
    }
    if serializer.write_value(context, value) != Some(true) {
        return None;
    }
    let bytes = serializer.release();

    // Re-verify transferables before committing in case a getter invoked during
    // serialization detached an ArrayBuffer or closed an ImageBitmap.
    for (_, ab) in &transfer_buffers {
        if ab.was_detached() || !ab.is_detachable() {
            throw_dom_exception(
                scope,
                "Failed to execute 'structuredClone' on 'Window': An ArrayBuffer is detached and could not be cloned.",
                "DataCloneError",
            );
            return None;
        }
    }
    for (_, bm_obj) in &transfer_bitmaps {
        if is_image_bitmap_detached(scope, (*bm_obj).into()) {
            throw_dom_exception(
                scope,
                "Failed to execute 'structuredClone' on 'Window': An ImageBitmap is detached and could not be cloned.",
                "DataCloneError",
            );
            return None;
        }
    }

    // Commit transfers strictly after serialization succeeded.
    let mut new_buffers: Vec<(u32, v8::Local<'s, v8::ArrayBuffer>)> =
        Vec::with_capacity(transfer_buffers.len());
    for (tid, ab) in transfer_buffers {
        let new_ab = transfer_and_detach_array_buffer(scope, ab)?;
        new_buffers.push((tid, new_ab));
    }
    let mut moved_bitmaps: Vec<Option<ImageBitmapState>> =
        Vec::with_capacity(transfer_bitmaps.len());
    for (_, bm_obj) in transfer_bitmaps {
        let Some(state) = take_image_bitmap_for_transfer(scope, bm_obj.into()) else {
            throw_dom_exception(
                scope,
                "Failed to execute 'structuredClone' on 'Window': An ImageBitmap is detached and could not be cloned.",
                "DataCloneError",
            );
            return None;
        };
        moved_bitmaps.push(Some(state));
    }

    let deserializer = v8::ValueDeserializer::new(
        scope,
        Box::new(CloneDeserializerDelegate {
            transferred_bitmaps: RefCell::new(moved_bitmaps),
        }),
        &bytes,
    );
    for (tid, new_ab) in &new_buffers {
        deserializer.transfer_array_buffer(*tid, *new_ab);
    }
    if deserializer.read_header(context) != Some(true) {
        throw_dom_exception(
            scope,
            "Failed to execute 'structuredClone' on 'Window': Unable to deserialize cloned data.",
            "DataCloneError",
        );
        return None;
    }
    deserializer.read_value(context)
}

/// Serialize a JS value into raw V8 ValueSerializer bytes (suitable for
/// cross-isolate Worker thread hops).
pub fn serialize_to_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<Vec<u8>> {
    let non_cloneable_singletons = capture_non_cloneable_singletons(scope);
    let context = scope.get_current_context();
    let serializer = v8::ValueSerializer::new(
        scope,
        Box::new(CloneSerializerDelegate {
            transfer_bitmap_handles: Vec::new(),
            non_cloneable_singletons,
        }),
    );
    serializer.write_header();
    if serializer.write_value(context, value) != Some(true) {
        return None;
    }
    Some(serializer.release())
}

/// Reconstruct a JS value from raw bytes produced by [`serialize_to_bytes`].
pub fn deserialize_from_bytes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
) -> Option<v8::Local<'s, v8::Value>> {
    let context = scope.get_current_context();
    let deserializer = v8::ValueDeserializer::new(
        scope,
        Box::new(CloneDeserializerDelegate {
            transferred_bitmaps: RefCell::new(Vec::new()),
        }),
        bytes,
    );
    if deserializer.read_header(context) != Some(true) {
        return None;
    }
    deserializer.read_value(context)
}

/// Native V8 callback for `globalThis.structuredClone(value, options?)`.
pub(super) fn structured_clone_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'structuredClone' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let opts = if args.length() >= 2 {
        Some(args.get(1))
    } else {
        None
    };
    if let Some(cloned) = structured_clone_value(scope, args.get(0), opts) {
        rv.set(cloned);
    }
}

/// Native V8 callback backing cross-thread Worker wire serialization
/// (`serializeForWire`): returns a JSON-safe `{ __bo_v8s: "<base64>" }`
/// envelope so `JSON.stringify({ data: wire })` preserves full V8 structured
/// clone fidelity across isolates.
pub(super) fn wire_serialize_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = args.get(0);
    let Some(bytes) = serialize_to_bytes(scope, val) else {
        return;
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let env = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (
        v8_str(scope, WIRE_ENVELOPE_KEY),
        v8::String::new_from_one_byte(scope, encoded.as_bytes(), v8::NewStringType::Normal),
    ) {
        let _ = env.set(scope, k.into(), v.into());
    }
    rv.set(env.into());
}

/// Native V8 callback backing cross-thread Worker wire deserialization
/// (`deserializeFromWire`): unwraps `{ __bo_v8s: "<base64>" }` back into the
/// exact V8 value in the receiving isolate, falling back to pass-through for
/// plain JSON values.
pub(super) fn wire_deserialize_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        v8::tc_scope!(let tc, scope);
        let b64_opt = get_prop(tc, obj, WIRE_ENVELOPE_KEY)
            .filter(|_| !tc.has_caught())
            .and_then(|v| v8::Local::<v8::String>::try_from(v).ok())
            .map(|s| s.to_rust_string_lossy(tc));
        if let Some(b64) = b64_opt {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
                if let Some(restored) = deserialize_from_bytes(tc, &bytes) {
                    if !tc.has_caught() {
                        rv.set(restored);
                        return;
                    }
                }
            }
        }
    }
    rv.set(val);
}
