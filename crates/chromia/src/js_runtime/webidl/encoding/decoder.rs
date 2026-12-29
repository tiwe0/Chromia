//! Native V8 implementation of WHATWG `TextDecoder` (Encoding Standard §7.2).

use std::cell::Cell;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    get_opt_bool, require_construct_call, throw_range_error, throw_type_error, to_rust_string,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Supported canonical encodings per the WHATWG Encoding Standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EncodingKind {
    Utf8,
    Windows1252,
    Utf16Le,
    Utf16Be,
}

impl EncodingKind {
    /// Canonical lowercase encoding name exposed via `decoder.encoding`.
    const fn canonical_name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Windows1252 => "windows-1252",
            Self::Utf16Le => "utf-16le",
            Self::Utf16Be => "utf-16be",
        }
    }

    /// Resolve a WHATWG Encoding Standard label (ASCII whitespace trimmed,
    /// ASCII case-insensitive).
    fn from_label(raw: &str) -> Option<Self> {
        let trimmed = raw
            .trim_matches(|c: char| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' '))
            .to_ascii_lowercase();
        match trimmed.as_str() {
            "utf-8" | "utf8" | "unicode-1-1-utf-8" | "unicode11utf8" | "unicode20utf8"
            | "x-unicode20utf8" => Some(Self::Utf8),
            "windows-1252" | "latin1" | "iso-8859-1" | "iso_8859-1" | "iso_8859-1:1987"
            | "iso-ir-100" | "iso8859-1" | "iso88591" | "l1" | "cp819" | "ibm819"
            | "csisolatin1" | "ascii" | "us-ascii" | "ansi_x3.4-1968" | "cp1252" | "x-cp1252" => {
                Some(Self::Windows1252)
            }
            "utf-16le" | "utf-16" | "ucs-2" | "unicode" | "unicodefeff" | "csunicode"
            | "iso-10646-ucs-2" => Some(Self::Utf16Le),
            "utf-16be" | "unicodefffe" => Some(Self::Utf16Be),
            _ => None,
        }
    }
}

/// Rust state attached to every native `TextDecoder` instance.
struct TextDecoderState {
    kind: EncodingKind,
    fatal: bool,
    ignore_bom: bool,
    /// Trailing incomplete multi-byte sequence retained across `{ stream: true }` calls.
    pending: Vec<u8>,
    /// Tracks whether the leading BOM check has already completed in a stream.
    bom_seen: bool,
}

/// WHATWG Windows-1252 code points for bytes `0x80..=0x9F`.
const WINDOWS_1252_80_9F: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

fn text_decoder_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "TextDecoder") {
        return;
    }

    let label = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        s
    } else {
        "utf-8".to_string()
    };

    let Some(kind) = EncodingKind::from_label(&label) else {
        throw_range_error(
            scope,
            &format!(
                "Failed to construct 'TextDecoder': The encoding label provided ('{label}') is invalid."
            ),
        );
        return;
    };

    let mut fatal = false;
    let mut ignore_bom = false;
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'TextDecoder': The provided value is not of type 'TextDecoderOptions'.",
            );
            return;
        };
        if let Some(f) = get_opt_bool(scope, opts, "fatal") {
            fatal = f;
        }
        if let Some(ib) = get_opt_bool(scope, opts, "ignoreBOM") {
            ignore_bom = ib;
        }
    }

    let state = TextDecoderState {
        kind,
        fatal,
        ignore_bom,
        pending: Vec::new(),
        bom_seen: false,
    };
    WebIdlStore::wrap(scope, args.this(), InterfaceId::TextDecoder, state);
}

fn text_decoder_get_encoding<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let name = WebIdlStore::with_state::<TextDecoderState, _>(
        scope,
        args.this().into(),
        InterfaceId::TextDecoder,
        |s| s.kind.canonical_name(),
    );
    if let Some(enc) = name {
        if let Some(s) = v8_str(scope, enc) {
            rv.set(s.into());
        }
    }
}

fn text_decoder_get_fatal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(fatal) = WebIdlStore::with_state::<TextDecoderState, _>(
        scope,
        args.this().into(),
        InterfaceId::TextDecoder,
        |s| s.fatal,
    ) {
        rv.set_bool(fatal);
    }
}

fn text_decoder_get_ignore_bom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(ignore_bom) = WebIdlStore::with_state::<TextDecoderState, _>(
        scope,
        args.this().into(),
        InterfaceId::TextDecoder,
        |s| s.ignore_bom,
    ) {
        rv.set_bool(ignore_bom);
    }
}

/// Extract raw bytes from an `ArrayBuffer` or `ArrayBufferView` (`Uint8Array`,
/// `DataView`, subarray views with `byteOffset`/`byteLength`, etc.).
fn extract_buffer_source(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<Vec<u8>> {
    if val.is_undefined() {
        return Some(Vec::new());
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        let len = view.byte_length();
        let mut out = vec![0u8; len];
        if len > 0 {
            let copied = view.copy_contents(&mut out);
            out.truncate(copied);
        }
        return Some(out);
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        let len = ab.byte_length();
        let mut out = vec![0u8; len];
        if len > 0 {
            if let Some(u8view) = v8::Uint8Array::new(scope, ab, 0, len) {
                let copied = u8view.copy_contents(&mut out);
                out.truncate(copied);
            }
        }
        return Some(out);
    }
    if let Ok(sab) = v8::Local::<v8::SharedArrayBuffer>::try_from(val) {
        let backing = sab.get_backing_store();
        let len = sab.byte_length().min(backing.len());
        let bytes: Vec<u8> = backing[..len].iter().map(Cell::get).collect();
        return Some(bytes);
    }
    throw_type_error(
        scope,
        "Failed to execute 'decode' on 'TextDecoder': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
    );
    None
}

/// Decode UTF-8 bytes following WHATWG maximal-subpart replacement / `fatal`
/// error semantics and `{ stream: true }` trailing-byte preservation.
fn decode_utf8(
    input: &[u8],
    fatal: bool,
    stream: bool,
    pending_out: &mut Vec<u8>,
) -> Result<String, &'static str> {
    let mut out = String::with_capacity(input.len());
    let mut slice = input;
    while !slice.is_empty() {
        match std::str::from_utf8(slice) {
            Ok(valid) => {
                out.push_str(valid);
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    // `from_utf8` guarantees `slice[..valid_up_to]` is valid UTF-8.
                    if let Ok(prefix) = std::str::from_utf8(&slice[..valid_up_to]) {
                        out.push_str(prefix);
                    }
                }
                match err.error_len() {
                    Some(bad_len) => {
                        if fatal {
                            return Err("The encoded data was not valid for encoding utf-8");
                        }
                        out.push('\u{FFFD}');
                        slice = &slice[valid_up_to + bad_len..];
                    }
                    None => {
                        // Incomplete trailing UTF-8 sequence at end of chunk.
                        if stream {
                            pending_out.extend_from_slice(&slice[valid_up_to..]);
                        } else if fatal {
                            return Err("The encoded data was not valid for encoding utf-8");
                        } else {
                            out.push('\u{FFFD}');
                        }
                        break;
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Decode WHATWG `windows-1252` (also covers `latin1`, `iso-8859-1`, `ascii`).
pub fn decode_windows_1252(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input {
        if (0x80..=0x9F).contains(&b) {
            out.push(WINDOWS_1252_80_9F[(b - 0x80) as usize]);
        } else {
            out.push(char::from(b));
        }
    }
    out
}

/// Decode UTF-16LE or UTF-16BE bytes with `fatal` and `{ stream: true }` support.
fn decode_utf16(
    input: &[u8],
    big_endian: bool,
    fatal: bool,
    stream: bool,
    pending_out: &mut Vec<u8>,
) -> Result<String, &'static str> {
    let err_msg = if big_endian {
        "The encoded data was not valid for encoding utf-16be"
    } else {
        "The encoded data was not valid for encoding utf-16le"
    };

    let pair_bytes = input.len() & !1;
    let mut units = Vec::with_capacity(pair_bytes / 2);
    for chunk in input[..pair_bytes].chunks_exact(2) {
        let u = if big_endian {
            u16::from_be_bytes([chunk[0], chunk[1]])
        } else {
            u16::from_le_bytes([chunk[0], chunk[1]])
        };
        units.push(u);
    }

    // If streaming and the last complete u16 is a dangling lead surrogate, defer
    // its 2 bytes PLUS any trailing odd byte so it can pair cleanly across chunks.
    let mut deferred_tail_start: Option<usize> = None;
    if stream {
        if let Some(&last) = units.last() {
            if (0xD800..=0xDBFF).contains(&last) {
                units.pop();
                deferred_tail_start = Some(pair_bytes - 2);
            }
        }
    }

    let mut out = String::with_capacity(units.len());
    for decoded in char::decode_utf16(units) {
        match decoded {
            Ok(ch) => out.push(ch),
            Err(_) => {
                if fatal {
                    return Err(err_msg);
                }
                out.push('\u{FFFD}');
            }
        }
    }

    if let Some(tail_start) = deferred_tail_start {
        pending_out.extend_from_slice(&input[tail_start..]);
    } else if pair_bytes < input.len() {
        if stream {
            pending_out.push(input[pair_bytes]);
        } else if fatal {
            return Err(err_msg);
        } else {
            out.push('\u{FFFD}');
        }
    }

    Ok(out)
}

fn text_decoder_decode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let input_val = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(chunk) = extract_buffer_source(scope, input_val) else {
        return;
    };

    let mut stream = false;
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to execute 'decode' on 'TextDecoder': The provided value is not of type 'TextDecodeOptions'.",
            );
            return;
        };
        if let Some(s) = get_opt_bool(scope, opts, "stream") {
            stream = s;
        }
    }

    let result = WebIdlStore::with_state_mut::<TextDecoderState, _>(
        scope,
        args.this().into(),
        InterfaceId::TextDecoder,
        |state| {
            let mut combined = std::mem::take(&mut state.pending);
            combined.extend_from_slice(&chunk);

            // Check & strip leading BOM once per decode sequence unless `ignoreBOM`.
            let mut start = 0usize;
            if !state.ignore_bom && !state.bom_seen {
                match state.kind {
                    EncodingKind::Utf8 => {
                        if combined.len() >= 3 {
                            if combined[..3] == [0xEF, 0xBB, 0xBF] {
                                start = 3;
                            }
                            state.bom_seen = true;
                        } else if stream
                            && !combined.is_empty()
                            && [0xEF, 0xBB, 0xBF].starts_with(&combined)
                        {
                            // Wait for more bytes to decide whether this is a BOM.
                            state.pending = combined;
                            return Ok(String::new());
                        } else if !combined.is_empty() {
                            state.bom_seen = true;
                        }
                    }
                    EncodingKind::Utf16Le => {
                        if combined.len() >= 2 {
                            if combined[..2] == [0xFF, 0xFE] {
                                start = 2;
                            }
                            state.bom_seen = true;
                        } else if stream && combined == [0xFF] {
                            state.pending = combined;
                            return Ok(String::new());
                        } else if !combined.is_empty() {
                            state.bom_seen = true;
                        }
                    }
                    EncodingKind::Utf16Be => {
                        if combined.len() >= 2 {
                            if combined[..2] == [0xFE, 0xFF] {
                                start = 2;
                            }
                            state.bom_seen = true;
                        } else if stream && combined == [0xFE] {
                            state.pending = combined;
                            return Ok(String::new());
                        } else if !combined.is_empty() {
                            state.bom_seen = true;
                        }
                    }
                    EncodingKind::Windows1252 => {
                        state.bom_seen = true;
                    }
                }
            }

            let mut next_pending = Vec::new();
            let decoded = match state.kind {
                EncodingKind::Utf8 => {
                    decode_utf8(&combined[start..], state.fatal, stream, &mut next_pending)
                }
                EncodingKind::Windows1252 => Ok(decode_windows_1252(&combined[start..])),
                EncodingKind::Utf16Le => decode_utf16(
                    &combined[start..],
                    false,
                    state.fatal,
                    stream,
                    &mut next_pending,
                ),
                EncodingKind::Utf16Be => decode_utf16(
                    &combined[start..],
                    true,
                    state.fatal,
                    stream,
                    &mut next_pending,
                ),
            };

            if stream {
                state.pending = next_pending;
            } else {
                state.pending.clear();
                state.bom_seen = false;
            }
            decoded
        },
    );

    match result {
        Some(Ok(text)) => {
            if let Some(s) = v8_str(scope, &text) {
                rv.set(s.into());
            }
        }
        Some(Err(msg)) => {
            throw_type_error(
                scope,
                &format!("Failed to execute 'decode' on 'TextDecoder': {msg}"),
            );
        }
        None => {}
    }
}

/// Install the native `TextDecoder` interface into the current context.
pub(super) fn install_text_decoder(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::TextDecoder, text_decoder_ctor, 0)
        .getter("encoding", text_decoder_get_encoding)
        .getter("fatal", text_decoder_get_fatal)
        .getter("ignoreBOM", text_decoder_get_ignore_bom)
        .method("decode", text_decoder_decode, 0)
        .finish();
}
