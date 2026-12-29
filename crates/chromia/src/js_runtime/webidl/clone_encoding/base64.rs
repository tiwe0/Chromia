//! Native V8 implementation of WHATWG HTML §8.3 `atob` and `btoa`
//! (`[Exposed=(Window,Worker)]`) following WHATWG Infra §4.5 forgiving-base64.

use base64::Engine as _;
use deno_core::v8;

use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error};

/// Decode a UTF-16 code-unit slice per WHATWG Infra §4.5 forgiving-base64.
///
/// Strips only the five ASCII whitespace code points (`\t`, `\n`, `\f`, `\r`,
/// `' '`), tolerates omitted trailing `'='` padding when `len % 4` is 2 or 3,
/// rejects `len % 4 == 1`, extra/embedded `'='`, and any character outside
/// `[A-Za-z0-9+/]`, and ignores unused trailing padding bits.
pub(crate) fn forgiving_base64_decode(units: &[u16]) -> Option<Vec<u8>> {
    let mut cleaned: Vec<u16> = Vec::with_capacity(units.len());
    for &u in units {
        if matches!(u, 0x0009 | 0x000A | 0x000C | 0x000D | 0x0020) {
            continue;
        }
        cleaned.push(u);
    }

    if cleaned.len().is_multiple_of(4) && cleaned.last() == Some(&(b'=' as u16)) {
        cleaned.pop();
        if cleaned.last() == Some(&(b'=' as u16)) {
            cleaned.pop();
        }
    }

    if cleaned.len() % 4 == 1 {
        return None;
    }

    let mut out = Vec::with_capacity((cleaned.len() * 3) / 4);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;

    for &u in &cleaned {
        let sextet: u32 = match u {
            0x0041..=0x005A => (u - 0x0041) as u32,      // A-Z
            0x0061..=0x007A => (u - 0x0061 + 26) as u32, // a-z
            0x0030..=0x0039 => (u - 0x0030 + 52) as u32, // 0-9
            0x002B => 62,                                // +
            0x002F => 63,                                // /
            _ => return None,
        };
        acc = (acc << 6) | sextet;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }

    Some(out)
}

/// Encode a UTF-16 code-unit slice per WHATWG HTML §8.3 `btoa`: every code
/// unit must lie in the Latin-1 range (`<= 0xFF`).
pub(crate) fn latin1_base64_encode(units: &[u16]) -> Option<String> {
    let mut bytes = Vec::with_capacity(units.len());
    for &u in units {
        if u > 0x00FF {
            return None;
        }
        bytes.push(u as u8);
    }
    Some(base64::engine::general_purpose::STANDARD.encode(&bytes))
}

fn read_utf16_units(scope: &v8::PinScope, s: v8::Local<v8::String>) -> Vec<u16> {
    let len = s.length();
    if len == 0 {
        return Vec::new();
    }
    let mut units = vec![0u16; len];
    s.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
    units
}

/// Native V8 callback for `globalThis.atob(data)`.
pub(super) fn atob_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'atob' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(js_str) = args.get(0).to_string(scope) else {
        return;
    };
    let units = read_utf16_units(scope, js_str);
    let Some(bytes) = forgiving_base64_decode(&units) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.",
            "InvalidCharacterError",
        );
        return;
    };
    if let Some(out) = v8::String::new_from_one_byte(scope, &bytes, v8::NewStringType::Normal) {
        rv.set(out.into());
    }
}

/// Native V8 callback for `globalThis.btoa(data)`.
pub(super) fn btoa_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'btoa' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(js_str) = args.get(0).to_string(scope) else {
        return;
    };
    let units = read_utf16_units(scope, js_str);
    let Some(encoded) = latin1_base64_encode(&units) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.",
            "InvalidCharacterError",
        );
        return;
    };
    if let Some(out) =
        v8::String::new_from_one_byte(scope, encoded.as_bytes(), v8::NewStringType::Normal)
    {
        rv.set(out.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_u16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn forgiving_base64_handles_whitespace_unpadded_and_rejects_malformed() {
        assert_eq!(forgiving_base64_decode(&to_u16("")), Some(vec![]));
        assert_eq!(
            forgiving_base64_decode(&to_u16("  SGVs\t\n\x0C\r bG8= ")),
            Some(b"Hello".to_vec())
        );
        assert_eq!(
            forgiving_base64_decode(&to_u16("SGVsbG8")),
            Some(b"Hello".to_vec())
        );
        assert_eq!(forgiving_base64_decode(&to_u16("AB==")), Some(vec![0u8]));
        // Invalid cases: len % 4 == 1, vertical tab, NBSP, embedded '=', extra '=', bad chars
        assert_eq!(forgiving_base64_decode(&to_u16("A")), None);
        assert_eq!(forgiving_base64_decode(&to_u16("SGVs\x0BbG8=")), None);
        assert_eq!(forgiving_base64_decode(&to_u16("SGVs\u{00A0}bG8=")), None);
        assert_eq!(forgiving_base64_decode(&to_u16("SGVs=bG8=")), None);
        assert_eq!(forgiving_base64_decode(&to_u16("SGVsbG8===")), None);
        assert_eq!(forgiving_base64_decode(&to_u16("@@@@")), None);
    }

    #[test]
    fn latin1_encode_roundtrips_all_bytes_and_rejects_non_latin1() {
        let all_bytes: Vec<u16> = (0u16..=255).collect();
        let encoded = latin1_base64_encode(&all_bytes).expect("0..=255 valid");
        let decoded = forgiving_base64_decode(&to_u16(&encoded)).expect("valid base64");
        assert_eq!(decoded, (0u8..=255).collect::<Vec<u8>>());

        assert_eq!(latin1_base64_encode(&[0x0100]), None);
        assert_eq!(latin1_base64_encode(&[0xD800]), None);
    }
}
