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
