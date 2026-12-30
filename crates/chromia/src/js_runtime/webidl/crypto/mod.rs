//! Native V8 W3C Web Cryptography API (`Crypto`, `SubtleCrypto`, `CryptoKey`)
//! backed by BoringSSL (`boring2`), `sha1`, `sha2`, `rand`, and `base64`
//! (Wave 4, `[Exposed=(Window,Worker)]`, `[SecureContext]`-gated).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - All V8 `BufferSource` reads use `copy_contents` (never raw
//!   `get_backing_store` slicing on resizable `ArrayBuffer`s).
//! - All `SubtleCrypto` methods return Promises and reject asynchronously on
//!   errors (including `Illegal invocation` on invalid `this`, matching Chrome 148).

mod asymmetric;
mod crypto_obj;
mod derive_jwk;
mod import_key;
mod key;
mod subtle;
mod subtle_ops;
mod symmetric;

use crate::js_runtime::webidl::builder::{
    make_rejected_promise, make_resolved_promise, to_rust_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use boring2::hash::MessageDigest;
use boring2::nid::Nid;
use deno_core::v8;

pub use crypto_obj::{apply_secure_context, install, reset_for_reuse};
pub(crate) use key::{deserialize_crypto_key, serialize_crypto_key};

/// Upper bound (1 MiB = 8,388,608 bits) on single-call derived/generated key
/// output (`PBKDF2` `deriveBits`, `HMAC` `generateKey`/`deriveKey`) to prevent
/// single-call OOM/CPU DoS.
pub(super) const MAX_DERIVE_OR_KEY_BITS: usize = 8 * 1024 * 1024;

/// Supported W3C WebCrypto digest / HMAC / KDF / signature hash algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HashAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    pub(super) fn from_name(raw: &str) -> Result<Self, CryptoErr> {
        match raw.to_ascii_uppercase().as_str() {
            "SHA-1" => Ok(Self::Sha1),
            "SHA-256" => Ok(Self::Sha256),
            "SHA-384" => Ok(Self::Sha384),
            "SHA-512" => Ok(Self::Sha512),
            _ => Err(CryptoErr::dom(
                "NotSupportedError",
                format!("Unrecognized hash algorithm: {raw}"),
            )),
        }
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    pub(super) const fn byte_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }

    pub(super) const fn block_len(self) -> usize {
        match self {
            Self::Sha1 | Self::Sha256 => 64,
            Self::Sha384 | Self::Sha512 => 128,
        }
    }

    pub(super) fn to_boring_md(self) -> MessageDigest {
        match self {
            Self::Sha1 => MessageDigest::sha1(),
            Self::Sha256 => MessageDigest::sha256(),
            Self::Sha384 => MessageDigest::sha384(),
            Self::Sha512 => MessageDigest::sha512(),
        }
    }
}

/// Supported NIST elliptic curves for ECDSA & ECDH.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NamedCurve {
    P256,
    P384,
    P521,
}

impl NamedCurve {
    pub(super) fn from_name(raw: &str) -> Result<Self, CryptoErr> {
        match raw {
            "P-256" => Ok(Self::P256),
            "P-384" => Ok(Self::P384),
            "P-521" => Ok(Self::P521),
            _ => Err(CryptoErr::dom(
                "NotSupportedError",
                format!("Unsupported namedCurve: {raw}"),
            )),
        }
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::P256 => "P-256",
            Self::P384 => "P-384",
            Self::P521 => "P-521",
        }
    }

    pub(super) const fn coord_len(self) -> usize {
        match self {
            Self::P256 => 32,
            Self::P384 => 48,
            Self::P521 => 66,
        }
    }

    pub(super) const fn nid(self) -> Nid {
        match self {
            Self::P256 => Nid::X9_62_PRIME256V1,
            Self::P384 => Nid::SECP384R1,
            Self::P521 => Nid::SECP521R1,
        }
    }
}

/// Structured error mapped to a rejected Promise in `SubtleCrypto`.
#[derive(Debug, Clone)]
pub(super) enum CryptoErr {
    TypeError(String),
    Dom(&'static str, String),
    /// A JS exception was already thrown on the active `TryCatch` scope.
    JsThrown,
}

impl CryptoErr {
    pub(super) fn type_err(msg: impl Into<String>) -> Self {
        Self::TypeError(msg.into())
    }

    pub(super) fn dom(name: &'static str, msg: impl Into<String>) -> Self {
        Self::Dom(name, msg.into())
    }

    pub(super) fn op_err(msg: impl Into<String>) -> Self {
        Self::Dom("OperationError", msg.into())
    }

    pub(super) fn data_err(msg: impl Into<String>) -> Self {
        Self::Dom("DataError", msg.into())
    }

    pub(super) fn not_supported(msg: impl Into<String>) -> Self {
        Self::Dom("NotSupportedError", msg.into())
    }

    pub(super) fn invalid_access(msg: impl Into<String>) -> Self {
        Self::Dom("InvalidAccessError", msg.into())
    }

    pub(super) fn to_v8_value<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        match self {
            Self::TypeError(msg) => {
                let s = v8_str(scope, msg)?;
                Some(v8::Exception::type_error(scope, s))
            }
            Self::Dom(name, msg) => {
                if let Some(ex) = new_dom_exception(scope, msg, name) {
                    Some(ex.into())
                } else {
                    let s = v8_str(scope, &format!("{name}: {msg}"))?;
                    Some(v8::Exception::error(scope, s))
                }
            }
            Self::JsThrown => {
                let s = v8_str(scope, "Crypto operation aborted by JS exception")?;
                Some(v8::Exception::error(scope, s))
            }
        }
    }
}

/// Fill `out` with cryptographically strong random bytes via BoringSSL CSPRNG.
pub(super) fn fill_csprng(out: &mut [u8]) {
    if out.is_empty() {
        return;
    }
    if boring2::rand::rand_bytes(out).is_err() {
        use rand::Rng;
        rand::rng().fill_bytes(out);
    }
}

/// Copy bytes safely out of any WebIDL `BufferSource` (`ArrayBuffer` or
/// `ArrayBufferView`) without raw `get_backing_store` slicing (safe for V8 158
/// resizable `ArrayBuffer`s).
pub(super) fn read_buffer_source(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<Vec<u8>, CryptoErr> {
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        if let Some(ab) = view.buffer(scope)
            && ab.was_detached()
        {
            return Ok(Vec::new());
        }
        let len = view.byte_length();
        let mut out = Vec::with_capacity(len);
        out.resize_with(len, u8::default);
        if len > 0 {
            let copied = view.copy_contents(&mut out);
            out.truncate(copied);
        }
        return Ok(out);
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        if ab.was_detached() {
            return Ok(Vec::new());
        }
        let len = ab.byte_length();
        if len == 0 {
            return Ok(Vec::new());
        }
        let Some(u8_view) = v8::Uint8Array::new(scope, ab, 0, len) else {
            return Err(CryptoErr::op_err("Failed to read ArrayBuffer contents"));
        };
        let mut out = Vec::with_capacity(len);
        out.resize_with(len, u8::default);
        let copied = u8_view.copy_contents(&mut out);
        out.truncate(copied);
        return Ok(out);
    }
    Err(CryptoErr::type_err(
        "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
    ))
}

/// Allocate a fresh V8 `ArrayBuffer` owning `bytes` (zero unsafe).
pub(super) fn new_array_buffer_from_vec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    if bytes.is_empty() {
        return Some(v8::ArrayBuffer::new(scope, 0));
    }
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    Some(v8::ArrayBuffer::with_backing_store(scope, &store))
}

/// Resolve a `SubtleCrypto` return value with `val`.
pub(super) fn resolve_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mut rv: v8::ReturnValue,
    val: v8::Local<'s, v8::Value>,
) {
    if let Some(p) = make_resolved_promise(scope, val) {
        rv.set(p.into());
    }
}

/// Reject a `SubtleCrypto` return value with `err`.
pub(super) fn reject_promise(scope: &mut v8::PinScope, mut rv: v8::ReturnValue, err: CryptoErr) {
    if let Some(reason) = err.to_v8_value(scope)
        && let Some(p) = make_rejected_promise(scope, reason)
    {
        rv.set(p.into());
    }
}

/// Normalize a W3C WebCrypto `AlgorithmIdentifier` (`DOMString` or `{ name }`)
/// to its canonical uppercase-insensitive name while preserving the object if
/// one was passed.
pub(super) fn extract_alg_name<'s>(
    scope: &mut v8::PinScope,
    val: v8::Local<'s, v8::Value>,
) -> Result<(String, Option<v8::Local<'s, v8::Object>>), CryptoErr> {
    if val.is_string() {
        let Some(s) = to_rust_string(scope, val) else {
            return Err(CryptoErr::JsThrown);
        };
        return Ok((s, None));
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let Ok(name_val) = try_get_prop(scope, obj, "name") else {
            return Err(CryptoErr::JsThrown);
        };
        if name_val.is_undefined() {
            return Err(CryptoErr::type_err(
                "Algorithm: required member name is undefined.",
            ));
        }
        let Some(s) = to_rust_string(scope, name_val) else {
            return Err(CryptoErr::JsThrown);
        };
        return Ok((s, Some(obj)));
    }
    Err(CryptoErr::type_err(
        "Algorithm must be a string or an object with a 'name' property.",
    ))
}

/// Canonicalize a WebCrypto algorithm name to W3C's exact casing.
pub(super) fn canonical_alg_name(raw: &str) -> Option<&'static str> {
    match raw.to_ascii_uppercase().as_str() {
        "SHA-1" => Some("SHA-1"),
        "SHA-256" => Some("SHA-256"),
        "SHA-384" => Some("SHA-384"),
        "SHA-512" => Some("SHA-512"),
        "HMAC" => Some("HMAC"),
        "AES-GCM" => Some("AES-GCM"),
        "AES-CBC" => Some("AES-CBC"),
        "AES-CTR" => Some("AES-CTR"),
        "AES-KW" => Some("AES-KW"),
        "PBKDF2" => Some("PBKDF2"),
        "HKDF" => Some("HKDF"),
        "ECDSA" => Some("ECDSA"),
        "ECDH" => Some("ECDH"),
        "ED25519" => Some("Ed25519"),
        "RSA-OAEP" => Some("RSA-OAEP"),
        "RSASSA-PKCS1-V1_5" => Some("RSASSA-PKCS1-v1_5"),
        "RSA-PSS" => Some("RSA-PSS"),
        _ => None,
    }
}

/// Extract a required `hash` member (`HashAlgorithmIdentifier`) from `obj`.
pub(super) fn extract_hash_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
) -> Result<HashAlg, CryptoErr> {
    let Ok(val) = try_get_prop(scope, obj, "hash") else {
        return Err(CryptoErr::JsThrown);
    };
    if val.is_undefined() {
        return Err(CryptoErr::type_err(
            "Algorithm: required member hash is undefined.",
        ));
    }
    let (name, _) = extract_alg_name(scope, val)?;
    HashAlg::from_name(&name)
}

/// Convert a JS value using WebIDL `[EnforceRange] unsigned long` semantics
/// (`0..=u32::MAX`), rejecting NaN, ±Infinity, negative numbers, or values
/// exceeding `u32::MAX` with `TypeError`.
pub(super) fn enforce_range_u32(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    label: &str,
) -> Result<u32, CryptoErr> {
    let Some(n) = val.number_value(scope) else {
        return Err(CryptoErr::JsThrown);
    };
    if !n.is_finite() {
        return Err(CryptoErr::type_err(format!(
            "{label}: value is outside the 'unsigned long' value range."
        )));
    }
    let t = n.trunc();
    if t < 0.0 || t > f64::from(u32::MAX) {
        return Err(CryptoErr::type_err(format!(
            "{label}: value is outside the 'unsigned long' value range."
        )));
    }
    Ok(t as u32)
}

/// Read an optional `[EnforceRange] unsigned long` dictionary member from `obj`.
pub(super) fn try_get_opt_enforced_u32(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    label: &str,
) -> Result<Option<u32>, CryptoErr> {
    let Ok(val) = try_get_prop(scope, obj, key) else {
        return Err(CryptoErr::JsThrown);
    };
    if val.is_undefined() {
        return Ok(None);
    }
    enforce_range_u32(scope, val, label).map(Some)
}
