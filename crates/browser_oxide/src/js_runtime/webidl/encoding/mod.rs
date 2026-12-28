//! Native V8 implementation of WHATWG `TextEncoder` and `TextDecoder`
//! (Encoding Standard §7).
//!
//! Zero `unsafe`, zero JS string eval: UTF-16 code units are read directly via
//! `v8::String::write_v2` (preserving lone surrogates so they map cleanly to
//! U+FFFD per WHATWG USVString rules), `Uint8Array` backing stores are written
//! via V8's safe `[Cell<u8>]` view, and `TextDecoder` handles UTF-8,
//! windows-1252 / latin1 / ascii, UTF-16LE, and UTF-16BE with full `fatal`,
//! `ignoreBOM`, `stream`, and `ArrayBufferView` `byteOffset`/`byteLength`
//! semantics.

mod decoder;

pub use decoder::decode_windows_1252;

use deno_core::v8;

use super::builder::{require_construct_call, throw_type_error, v8_str, InterfaceBuilder};
use super::store::{InterfaceId, WebIdlStore};

/// Marker state stored on native `TextEncoder` instances (always UTF-8).
struct TextEncoderState;

/// Read exact UTF-16 code units from a `v8::String` without collapsing lone surrogates.
fn v8_string_to_utf16(scope: &mut v8::PinScope, s: v8::Local<v8::String>) -> Vec<u16> {
    let len = s.length();
    let mut units = vec![0u16; len];
    if len > 0 {
        s.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
    }
    units
}

/// Decode one Unicode scalar value starting at `units[idx]`, mapping lone
/// surrogates to U+FFFD (`'\u{FFFD}'`) per WHATWG USVString conversion.
/// Returns `(scalar, utf16_units_consumed)`.
#[inline]
fn next_usv(units: &[u16], idx: usize) -> (char, usize) {
    let unit = units[idx];
    if (0xD800..=0xDBFF).contains(&unit) {
        if let Some(&low) = units.get(idx + 1) {
            if (0xDC00..=0xDFFF).contains(&low) {
                let cp = 0x10000 + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                return (char::from_u32(cp).unwrap_or('\u{FFFD}'), 2);
            }
        }
        return ('\u{FFFD}', 1);
    }
    if (0xDC00..=0xDFFF).contains(&unit) {
        return ('\u{FFFD}', 1);
    }
    (char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}'), 1)
}

/// Allocate a fresh JS `Uint8Array` backed directly by `bytes` with zero extra copy.
fn vec_to_uint8_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> Option<v8::Local<'s, v8::Uint8Array>> {
    let len = bytes.len();
    let backing = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &backing);
    v8::Uint8Array::new(scope, ab, 0, len)
}

fn text_encoder_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "TextEncoder") {
        return;
    }
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::TextEncoder,
        TextEncoderState,
    );
}

fn text_encoder_get_encoding<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "utf-8") {
        rv.set(s.into());
    }
}

fn text_encoder_encode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let bytes = if args.length() < 1 || args.get(0).is_undefined() {
        Vec::new()
    } else {
        let Some(v8_s) = args.get(0).to_string(scope) else {
            return;
        };
        let units = v8_string_to_utf16(scope, v8_s);
        let mut out = Vec::with_capacity(units.len());
        let mut i = 0;
        let mut tmp = [0u8; 4];
        while i < units.len() {
            let (ch, step) = next_usv(&units, i);
            out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
            i += step;
        }
        out
    };

    if let Some(arr) = vec_to_uint8_array(scope, bytes) {
        rv.set(arr.into());
    }
}

fn text_encoder_encode_into<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'encodeInto' on 'TextEncoder': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }

    // Per WHATWG Encoding §7.1, `source` is a required `USVString` (so even
    // `undefined` converts via ToString to `"undefined"` in Chrome).
    let Some(v8_s) = args.get(0).to_string(scope) else {
        return;
    };
    let source_units = v8_string_to_utf16(scope, v8_s);

    let Ok(dest_u8) = v8::Local::<v8::Uint8Array>::try_from(args.get(1)) else {
        throw_type_error(
            scope,
            "Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'.",
        );
        return;
    };

    let byte_offset = dest_u8.byte_offset();
    let byte_len = dest_u8.byte_length();
    let mut read: usize = 0;
    let mut written: usize = 0;

    if byte_len > 0 && !source_units.is_empty() {
        let fast_written = dest_u8.get_backing_store().and_then(|backing| {
            let dest_slice = byte_offset
                .checked_add(byte_len)
                .and_then(|end| backing.get(byte_offset..end))?;
            let mut i = 0;
            let mut tmp = [0u8; 4];
            while i < source_units.len() {
                let (ch, step) = next_usv(&source_units, i);
                let encoded = ch.encode_utf8(&mut tmp).as_bytes();
                if written + encoded.len() > byte_len {
                    break;
                }
                for (j, &b) in encoded.iter().enumerate() {
                    dest_slice[written + j].set(b);
                }
                written += encoded.len();
                read += step;
                i += step;
            }
            Some(())
        });

        // In V8 158+, `BackingStore::deref()` returns `&[]` for non-shared
        // resizable ArrayBuffers. Fall back to `Uint8Array` indexed writes
        // (zero `unsafe`, integer-indexed exotic `[[Set]]` never walks the
        // prototype chain) while respecting the active `byte_len`.
        if fast_written.is_none() {
            let mut i = 0;
            let mut tmp = [0u8; 4];
            while i < source_units.len() {
                let (ch, step) = next_usv(&source_units, i);
                let encoded = ch.encode_utf8(&mut tmp).as_bytes();
                if written + encoded.len() > byte_len {
                    break;
                }
                for (j, &b) in encoded.iter().enumerate() {
                    let idx = match u32::try_from(written + j) {
                        Ok(idx) => idx,
                        Err(_) => break,
                    };
                    let val = v8::Integer::new(scope, i32::from(b));
                    dest_u8.set_index(scope, idx, val.into());
                }
                written += encoded.len();
                read += step;
                i += step;
            }
        }
    }

    let result = v8::Object::new(scope);
    if let Some(k_read) = v8_str(scope, "read") {
        let v_read = v8::Number::new(scope, read as f64);
        result.set(scope, k_read.into(), v_read.into());
    }
    if let Some(k_written) = v8_str(scope, "written") {
        let v_written = v8::Number::new(scope, written as f64);
        result.set(scope, k_written.into(), v_written.into());
    }
    rv.set(result.into());
}

/// Install the native `TextEncoder` and `TextDecoder` interfaces into the
/// current context.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::TextEncoder, text_encoder_ctor, 0)
        .getter("encoding", text_encoder_get_encoding)
        .method("encode", text_encoder_encode, 0)
        .method("encodeInto", text_encoder_encode_into, 2)
        .finish();

    decoder::install_text_decoder(scope);
}
