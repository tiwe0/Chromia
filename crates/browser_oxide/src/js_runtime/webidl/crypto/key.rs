//! Native V8 W3C `CryptoKey` interface (`[Exposed=(Window,Worker)]`,
//! `[SecureContext]`, illegal constructor) + Rust key state & usage validation.
//!
//! Zero `v8::Global` cycles: cached `.algorithm` objects and frozen `.usages`
//! arrays live in `v8::Private` slots on each `CryptoKey` wrapper.

use super::{CryptoErr, HashAlg, NamedCurve};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_KEY_ALGORITHM: &str = "__bo_ck_algorithm__";
const PRIV_KEY_USAGES: &str = "__bo_ck_usages__";

/// Canonical W3C WebCrypto usage order (matches Chrome 148).
const CANONICAL_USAGES: &[&str] = &[
    "encrypt",
    "decrypt",
    "sign",
    "verify",
    "deriveKey",
    "deriveBits",
    "wrapKey",
    "unwrapKey",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyType {
    Secret,
    Public,
    Private,
}

impl KeyType {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

/// Structured algorithm metadata exposed by `CryptoKey.prototype.algorithm`.
#[derive(Debug, Clone)]
pub(super) enum KeyAlgorithm {
    Aes {
        name: &'static str,
        length: u32,
    },
    Hmac {
        hash: HashAlg,
        length: u32,
    },
    Pbkdf2,
    Hkdf,
    Ec {
        name: &'static str,
        named_curve: NamedCurve,
    },
    Rsa {
        name: &'static str,
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlg,
    },
    Ed25519,
}

impl KeyAlgorithm {
    pub(super) const fn name(&self) -> &'static str {
        match self {
            Self::Aes { name, .. } | Self::Ec { name, .. } | Self::Rsa { name, .. } => name,
            Self::Hmac { .. } => "HMAC",
            Self::Pbkdf2 => "PBKDF2",
            Self::Hkdf => "HKDF",
            Self::Ed25519 => "Ed25519",
        }
    }
}

/// Pure-Rust key bytes (DER/raw) stored inside `WebIdlStore` (thread-safe,
/// cloneable, zero `RefCell` borrows held across JS execution).
#[derive(Debug, Clone)]
pub(super) enum KeyMaterial {
    Raw(Vec<u8>),
    EcPrivateDer(Vec<u8>),
    EcPublicDer { curve: NamedCurve, der: Vec<u8> },
    RsaPrivateDer(Vec<u8>),
    RsaPublicDer(Vec<u8>),
    Ed25519PrivateSeed(Vec<u8>),
    Ed25519PublicRaw(Vec<u8>),
}

/// Complete backing state for a native `CryptoKey`.
#[derive(Debug, Clone)]
pub(super) struct CryptoKeyState {
    pub(super) key_type: KeyType,
    pub(super) extractable: bool,
    pub(super) algorithm: KeyAlgorithm,
    pub(super) usages: Vec<String>,
    pub(super) material: KeyMaterial,
}

impl CryptoKeyState {
    pub(super) fn has_usage(&self, usage: &str) -> bool {
        self.usages.iter().any(|u| u == usage)
    }

    pub(super) fn require_usage(&self, usage: &str) -> Result<(), CryptoErr> {
        if self.has_usage(usage) {
            Ok(())
        } else {
            Err(CryptoErr::invalid_access(format!(
                "CryptoKey does not support the '{usage}' usage."
            )))
        }
    }

    pub(super) fn require_type(&self, want: KeyType) -> Result<(), CryptoErr> {
        if self.key_type == want {
            Ok(())
        } else {
            Err(CryptoErr::invalid_access(format!(
                "Expected a '{}' CryptoKey, got '{}'.",
                want.as_str(),
                self.key_type.as_str()
            )))
        }
    }
}

/// Clone a native `CryptoKey`'s Rust state, rejecting non-`CryptoKey` values
/// with `TypeError`.
pub(super) fn extract_key_state(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    WebIdlStore::with_state::<CryptoKeyState, _>(scope, val, InterfaceId::CryptoKey, Clone::clone)
        .ok_or_else(|| CryptoErr::type_err("Parameter is not of type 'CryptoKey'."))
}

/// Parse & validate a JS `sequence<KeyUsage>` into canonical unique usages.
pub(super) fn parse_usages(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    allowed: &[&str],
    allow_empty: bool,
) -> Result<Vec<String>, CryptoErr> {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(val) else {
        return Err(CryptoErr::type_err(
            "Failed to convert keyUsages: expected an iterable/Array.",
        ));
    };
    let mut raw_set = Vec::new();
    for i in 0..arr.length() {
        let Some(item) = arr.get_index(scope, i) else {
            return Err(CryptoErr::JsThrown);
        };
        let Some(u) = to_rust_string(scope, item) else {
            return Err(CryptoErr::JsThrown);
        };
        if !CANONICAL_USAGES.contains(&u.as_str()) {
            return Err(CryptoErr::type_err(format!("Invalid key usage '{u}'.")));
        }
        if !allowed.contains(&u.as_str()) {
            return Err(CryptoErr::dom(
                "SyntaxError",
                format!("Cannot create a key using the specified key usages ('{u}')."),
            ));
        }
        if !raw_set.contains(&u) {
            raw_set.push(u);
        }
    }
    if !allow_empty && raw_set.is_empty() {
        return Err(CryptoErr::dom(
            "SyntaxError",
            "Usages cannot be empty when creating a key.",
        ));
    }
    let ordered: Vec<String> = CANONICAL_USAGES
        .iter()
        .filter(|&&u| raw_set.iter().any(|r| r == u))
        .map(|&u| u.to_string())
        .collect();
    Ok(ordered)
}

/// Allocate a native `CryptoKey` wrapper from `state`.
pub(super) fn new_crypto_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: CryptoKeyState,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::CryptoKey, state)
}

/// Allocate a `{ publicKey, privateKey }` JS `CryptoKeyPair` dictionary.
pub(super) fn new_crypto_key_pair<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pub_state: CryptoKeyState,
    priv_state: CryptoKeyState,
) -> Option<v8::Local<'s, v8::Object>> {
    let pub_key = new_crypto_key(scope, pub_state)?;
    let priv_key = new_crypto_key(scope, priv_state)?;
    let pair = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "publicKey") {
        let _ = pair.set(scope, k.into(), pub_key.into());
    }
    if let Some(k) = v8_str(scope, "privateKey") {
        let _ = pair.set(scope, k.into(), priv_key.into());
    }
    Some(pair)
}

fn set_str_prop(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, key: &str, val: &str) {
    if let (Some(k), Some(v)) = (v8_str(scope, key), v8_str(scope, val)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
}

fn build_algorithm_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    alg: &KeyAlgorithm,
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    set_str_prop(scope, obj, "name", alg.name());
    match alg {
        KeyAlgorithm::Aes { length, .. } => {
            if let Some(k) = v8_str(scope, "length") {
                let v = v8::Integer::new_from_unsigned(scope, *length);
                let _ = obj.set(scope, k.into(), v.into());
            }
        }
        KeyAlgorithm::Hmac { hash, length } => {
            let hash_obj = v8::Object::new(scope);
            set_str_prop(scope, hash_obj, "name", hash.as_str());
            if let Some(k) = v8_str(scope, "hash") {
                let _ = obj.set(scope, k.into(), hash_obj.into());
            }
            if let Some(k) = v8_str(scope, "length") {
                let v = v8::Integer::new_from_unsigned(scope, *length);
                let _ = obj.set(scope, k.into(), v.into());
            }
        }
        KeyAlgorithm::Ec { named_curve, .. } => {
            set_str_prop(scope, obj, "namedCurve", named_curve.as_str());
        }
        KeyAlgorithm::Rsa {
            modulus_length,
            public_exponent,
            hash,
            ..
        } => {
            if let Some(k) = v8_str(scope, "modulusLength") {
                let v = v8::Integer::new_from_unsigned(scope, *modulus_length);
                let _ = obj.set(scope, k.into(), v.into());
            }
            if let Some(ab) = super::new_array_buffer_from_vec(scope, public_exponent.clone()) {
                if let Some(u8a) = v8::Uint8Array::new(scope, ab, 0, public_exponent.len()) {
                    if let Some(k) = v8_str(scope, "publicExponent") {
                        let _ = obj.set(scope, k.into(), u8a.into());
                    }
                }
            }
            let hash_obj = v8::Object::new(scope);
            set_str_prop(scope, hash_obj, "name", hash.as_str());
            if let Some(k) = v8_str(scope, "hash") {
                let _ = obj.set(scope, k.into(), hash_obj.into());
            }
        }
        KeyAlgorithm::Pbkdf2 | KeyAlgorithm::Hkdf | KeyAlgorithm::Ed25519 => {}
    }
    obj
}

// ---------------------------------------------------------------------------
// CryptoKey.prototype getters
// ---------------------------------------------------------------------------

fn ck_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kt) = WebIdlStore::with_state::<CryptoKeyState, _>(
        scope,
        args.this().into(),
        InterfaceId::CryptoKey,
        |s| s.key_type,
    ) else {
        return;
    };
    if let Some(s) = v8_str(scope, kt.as_str()) {
        rv.set(s.into());
    }
}

fn ck_get_extractable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(ext) = WebIdlStore::with_state::<CryptoKeyState, _>(
        scope,
        args.this().into(),
        InterfaceId::CryptoKey,
        |s| s.extractable,
    ) else {
        return;
    };
    rv.set_bool(ext);
}

fn ck_get_algorithm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(cached) = get_private(scope, this, PRIV_KEY_ALGORITHM) {
        if cached.is_object() {
            rv.set(cached);
            return;
        }
    }
    let Some(alg) = WebIdlStore::with_state::<CryptoKeyState, _>(
        scope,
        this.into(),
        InterfaceId::CryptoKey,
        |s| s.algorithm.clone(),
    ) else {
        return;
    };
    let obj = build_algorithm_object(scope, &alg);
    set_private(scope, this, PRIV_KEY_ALGORITHM, obj.into());
    rv.set(obj.into());
}

fn ck_get_usages<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(cached) = get_private(scope, this, PRIV_KEY_USAGES) {
        if cached.is_array() {
            rv.set(cached);
            return;
        }
    }
    let Some(usages) = WebIdlStore::with_state::<CryptoKeyState, _>(
        scope,
        this.into(),
        InterfaceId::CryptoKey,
        |s| s.usages.clone(),
    ) else {
        return;
    };
    let arr = v8::Array::new(scope, usages.len() as i32);
    for (i, u) in usages.iter().enumerate() {
        if let Some(s) = v8_str(scope, u) {
            let _ = arr.set_index(scope, i as u32, s.into());
        }
    }
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    set_private(scope, this, PRIV_KEY_USAGES, arr.into());
    rv.set(arr.into());
}

/// Install `CryptoKey` into the current context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CryptoKey)
        .getter("type", ck_get_type)
        .getter("extractable", ck_get_extractable)
        .getter("algorithm", ck_get_algorithm)
        .getter("usages", ck_get_usages)
        .finish();
}

// ---------------------------------------------------------------------------
// Binary serialization / deserialization for `structuredClone(cryptoKey)`
// ---------------------------------------------------------------------------

const MAX_KEY_BLOB_LEN: usize = 64 * 1024;
const MAX_KEY_USAGES: usize = 16;

fn encode_hash(h: HashAlg) -> u8 {
    match h {
        HashAlg::Sha1 => 1,
        HashAlg::Sha256 => 2,
        HashAlg::Sha384 => 3,
        HashAlg::Sha512 => 4,
    }
}

fn decode_hash(tag: u8) -> Option<HashAlg> {
    match tag {
        1 => Some(HashAlg::Sha1),
        2 => Some(HashAlg::Sha256),
        3 => Some(HashAlg::Sha384),
        4 => Some(HashAlg::Sha512),
        _ => None,
    }
}

fn encode_curve(c: NamedCurve) -> u8 {
    match c {
        NamedCurve::P256 => 1,
        NamedCurve::P384 => 2,
        NamedCurve::P521 => 3,
    }
}

fn decode_curve(tag: u8) -> Option<NamedCurve> {
    match tag {
        1 => Some(NamedCurve::P256),
        2 => Some(NamedCurve::P384),
        3 => Some(NamedCurve::P521),
        _ => None,
    }
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    let len = u32::try_from(bytes.len()).ok()?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
    Some(())
}

fn read_u8(cur: &mut &[u8]) -> Option<u8> {
    let (&b, rest) = cur.split_first()?;
    *cur = rest;
    Some(b)
}

fn read_u32(cur: &mut &[u8]) -> Option<u32> {
    if cur.len() < 4 {
        return None;
    }
    let (head, rest) = cur.split_at(4);
    *cur = rest;
    Some(u32::from_le_bytes([head[0], head[1], head[2], head[3]]))
}

fn read_bytes<'a>(cur: &mut &'a [u8], max_len: usize) -> Option<&'a [u8]> {
    let len = read_u32(cur)? as usize;
    if len > max_len || cur.len() < len {
        return None;
    }
    let (head, rest) = cur.split_at(len);
    *cur = rest;
    Some(head)
}

/// Serialize a native `CryptoKey`'s internal Rust state into a self-contained
/// byte buffer for `structuredClone` (preserving non-extractable keys,
/// algorithm metadata, usages, and raw/DER key material).
pub(crate) fn serialize_crypto_key(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Vec<u8>> {
    let state = WebIdlStore::with_state::<CryptoKeyState, _>(
        scope,
        val,
        InterfaceId::CryptoKey,
        Clone::clone,
    )?;
    let mut out = Vec::with_capacity(128);
    out.push(1u8); // format version
    out.push(match state.key_type {
        KeyType::Secret => 0,
        KeyType::Public => 1,
        KeyType::Private => 2,
    });
    out.push(u8::from(state.extractable));

    match &state.algorithm {
        KeyAlgorithm::Aes { name, length } => {
            out.push(1);
            out.push(match *name {
                "AES-GCM" => 1,
                "AES-CBC" => 2,
                "AES-CTR" => 3,
                "AES-KW" => 4,
                _ => return None,
            });
            out.extend_from_slice(&length.to_le_bytes());
        }
        KeyAlgorithm::Hmac { hash, length } => {
            out.push(2);
            out.push(encode_hash(*hash));
            out.extend_from_slice(&length.to_le_bytes());
        }
        KeyAlgorithm::Pbkdf2 => out.push(3),
        KeyAlgorithm::Hkdf => out.push(4),
        KeyAlgorithm::Ec { name, named_curve } => {
            out.push(5);
            out.push(match *name {
                "ECDSA" => 1,
                "ECDH" => 2,
                _ => return None,
            });
            out.push(encode_curve(*named_curve));
        }
        KeyAlgorithm::Rsa {
            name,
            modulus_length,
            public_exponent,
            hash,
        } => {
            out.push(6);
            out.push(match *name {
                "RSASSA-PKCS1-v1_5" => 1,
                "RSA-PSS" => 2,
                "RSA-OAEP" => 3,
                _ => return None,
            });
            out.extend_from_slice(&modulus_length.to_le_bytes());
            out.push(encode_hash(*hash));
            push_bytes(&mut out, public_exponent)?;
        }
        KeyAlgorithm::Ed25519 => out.push(7),
    }

    let ulen = u32::try_from(state.usages.len()).ok()?;
    out.extend_from_slice(&ulen.to_le_bytes());
    for u in &state.usages {
        push_bytes(&mut out, u.as_bytes())?;
    }

    match &state.material {
        KeyMaterial::Raw(b) => {
            out.push(1);
            push_bytes(&mut out, b)?;
        }
        KeyMaterial::EcPrivateDer(b) => {
            out.push(2);
            push_bytes(&mut out, b)?;
        }
        KeyMaterial::EcPublicDer { curve, der } => {
            out.push(3);
            out.push(encode_curve(*curve));
            push_bytes(&mut out, der)?;
        }
        KeyMaterial::RsaPrivateDer(b) => {
            out.push(4);
            push_bytes(&mut out, b)?;
        }
        KeyMaterial::RsaPublicDer(b) => {
            out.push(5);
            push_bytes(&mut out, b)?;
        }
        KeyMaterial::Ed25519PrivateSeed(b) => {
            out.push(6);
            push_bytes(&mut out, b)?;
        }
        KeyMaterial::Ed25519PublicRaw(b) => {
            out.push(7);
            push_bytes(&mut out, b)?;
        }
    }

    Some(out)
}

/// Reconstruct a native `CryptoKey` instance from bytes produced by
/// [`serialize_crypto_key`].
pub(crate) fn deserialize_crypto_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
) -> Option<v8::Local<'s, v8::Object>> {
    let mut cur = bytes;
    if read_u8(&mut cur)? != 1 {
        return None;
    }
    let key_type = match read_u8(&mut cur)? {
        0 => KeyType::Secret,
        1 => KeyType::Public,
        2 => KeyType::Private,
        _ => return None,
    };
    let extractable = match read_u8(&mut cur)? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let algorithm = match read_u8(&mut cur)? {
        1 => {
            let name = match read_u8(&mut cur)? {
                1 => "AES-GCM",
                2 => "AES-CBC",
                3 => "AES-CTR",
                4 => "AES-KW",
                _ => return None,
            };
            let length = read_u32(&mut cur)?;
            KeyAlgorithm::Aes { name, length }
        }
        2 => {
            let hash = decode_hash(read_u8(&mut cur)?)?;
            let length = read_u32(&mut cur)?;
            KeyAlgorithm::Hmac { hash, length }
        }
        3 => KeyAlgorithm::Pbkdf2,
        4 => KeyAlgorithm::Hkdf,
        5 => {
            let name = match read_u8(&mut cur)? {
                1 => "ECDSA",
                2 => "ECDH",
                _ => return None,
            };
            let named_curve = decode_curve(read_u8(&mut cur)?)?;
            KeyAlgorithm::Ec { name, named_curve }
        }
        6 => {
            let name = match read_u8(&mut cur)? {
                1 => "RSASSA-PKCS1-v1_5",
                2 => "RSA-PSS",
                3 => "RSA-OAEP",
                _ => return None,
            };
            let modulus_length = read_u32(&mut cur)?;
            let hash = decode_hash(read_u8(&mut cur)?)?;
            let public_exponent = read_bytes(&mut cur, 64)?.to_vec();
            KeyAlgorithm::Rsa {
                name,
                modulus_length,
                public_exponent,
                hash,
            }
        }
        7 => KeyAlgorithm::Ed25519,
        _ => return None,
    };

    let usage_count = read_u32(&mut cur)? as usize;
    if usage_count > MAX_KEY_USAGES {
        return None;
    }
    let mut usages = Vec::with_capacity(usage_count);
    for _ in 0..usage_count {
        let s = std::str::from_utf8(read_bytes(&mut cur, 64)?).ok()?;
        usages.push(s.to_string());
    }

    let material = match read_u8(&mut cur)? {
        1 => KeyMaterial::Raw(read_bytes(&mut cur, MAX_KEY_BLOB_LEN)?.to_vec()),
        2 => KeyMaterial::EcPrivateDer(read_bytes(&mut cur, MAX_KEY_BLOB_LEN)?.to_vec()),
        3 => {
            let curve = decode_curve(read_u8(&mut cur)?)?;
            let der = read_bytes(&mut cur, MAX_KEY_BLOB_LEN)?.to_vec();
            KeyMaterial::EcPublicDer { curve, der }
        }
        4 => KeyMaterial::RsaPrivateDer(read_bytes(&mut cur, MAX_KEY_BLOB_LEN)?.to_vec()),
        5 => KeyMaterial::RsaPublicDer(read_bytes(&mut cur, MAX_KEY_BLOB_LEN)?.to_vec()),
        6 => KeyMaterial::Ed25519PrivateSeed(read_bytes(&mut cur, MAX_KEY_BLOB_LEN)?.to_vec()),
        7 => KeyMaterial::Ed25519PublicRaw(read_bytes(&mut cur, MAX_KEY_BLOB_LEN)?.to_vec()),
        _ => return None,
    };

    if !cur.is_empty() {
        return None;
    }

    new_crypto_key(
        scope,
        CryptoKeyState {
            key_type,
            extractable,
            algorithm,
            usages,
            material,
        },
    )
}
