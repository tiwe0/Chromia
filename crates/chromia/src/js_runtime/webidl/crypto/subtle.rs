//! Native V8 W3C `SubtleCrypto` interface (`[Exposed=(Window,Worker)]`,
//! `[SecureContext]`, illegal constructor) with all 12 Promise-returning
//! async methods matching Chrome 148 exact arity and async error semantics.

use super::asymmetric::{
    ecdsa_sign, ecdsa_verify, ed25519_sign, ed25519_verify, generate_ec_keypair,
    generate_ed25519_keypair, generate_rsa_keypair, rsa_pkcs1_sign, rsa_pkcs1_verify, rsa_pss_sign,
    rsa_pss_verify,
};
use super::derive_jwk::{ExportResult, export_key_material, jwk_to_js_val};
use super::import_key::{import_key_impl, read_import_data};
use super::key::{
    CryptoKeyState, KeyAlgorithm, KeyMaterial, KeyType, extract_key_state, new_crypto_key,
    new_crypto_key_pair, parse_usages,
};
use super::subtle_ops::{
    subtle_decrypt, subtle_derive_bits, subtle_derive_key, subtle_encrypt, subtle_unwrap_key,
    subtle_wrap_key,
};
use super::symmetric::{compute_digest, hmac_sign, hmac_verify};
use super::{
    CryptoErr, HashAlg, MAX_DERIVE_OR_KEY_BITS, NamedCurve, canonical_alg_name, extract_alg_name,
    extract_hash_prop, fill_csprng, read_buffer_source, reject_promise, resolve_promise,
    try_get_opt_enforced_u32,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, make_rejected_promise, to_rust_string, try_get_opt_string, try_get_opt_u32,
    try_get_prop,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

struct SubtleCryptoState;

pub(super) fn new_subtle_crypto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::SubtleCrypto, SubtleCryptoState)
}

/// Run a `SubtleCrypto` async operation inside a `TryCatch` scope so BOTH
/// invalid `this` (`Illegal invocation`) AND any JS exception or `CryptoErr`
/// ALWAYS return a rejected Promise (matching Chrome 148).
pub(super) fn run_subtle<'s, F>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    min_args: i32,
    method: &str,
    f: F,
) where
    F: FnOnce(&mut v8::PinScope<'s, '_>) -> Result<v8::Local<'s, v8::Value>, CryptoErr>,
{
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::SubtleCrypto) {
        reject_promise(scope, rv, CryptoErr::type_err("Illegal invocation"));
        return;
    }
    if args.length() < min_args {
        reject_promise(
            scope,
            rv,
            CryptoErr::type_err(format!(
                "Failed to execute '{method}' on 'SubtleCrypto': {min_args} arguments required, but only {} present.",
                args.length()
            )),
        );
        return;
    }
    let result = {
        v8::tc_scope!(let tc, scope);
        match f(tc) {
            Ok(val) => Ok(val),
            Err(CryptoErr::JsThrown) => {
                if let Some(exc) = tc.exception() {
                    if let Some(p) = make_rejected_promise(tc, exc) {
                        rv.set(p.into());
                    }
                    return;
                }
                Err(CryptoErr::op_err("SubtleCrypto operation failed."))
            }
            Err(e) => Err(e),
        }
    };
    match result {
        Ok(val) => resolve_promise(scope, rv, val),
        Err(e) => reject_promise(scope, rv, e),
    }
}

pub(super) fn require_buf_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Vec<u8>, CryptoErr> {
    let Ok(v) = try_get_prop(scope, obj, key) else {
        return Err(CryptoErr::JsThrown);
    };
    if v.is_undefined() {
        return Err(CryptoErr::type_err(format!(
            "Algorithm: required member '{key}' is undefined."
        )));
    }
    read_buffer_source(scope, v)
}

pub(super) fn opt_buf_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Vec<u8>, CryptoErr> {
    let Ok(v) = try_get_prop(scope, obj, key) else {
        return Err(CryptoErr::JsThrown);
    };
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    read_buffer_source(scope, v)
}

// ---------------------------------------------------------------------------
// 1. digest(algorithm, data)
// ---------------------------------------------------------------------------

fn subtle_digest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 2, "digest", |scope| {
        let (name, _) = extract_alg_name(scope, args.get(0))?;
        let hash = HashAlg::from_name(&name)?;
        let data = read_buffer_source(scope, args.get(1))?;
        let digest = compute_digest(hash, &data);
        super::new_array_buffer_from_vec(scope, digest)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate digest ArrayBuffer."))
    });
}

// ---------------------------------------------------------------------------
// 2. generateKey(algorithm, extractable, keyUsages)
// ---------------------------------------------------------------------------

fn subtle_generate_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 3, "generateKey", |scope| {
        let (raw_name, alg_obj) = extract_alg_name(scope, args.get(0))?;
        let canon = canonical_alg_name(&raw_name).ok_or_else(|| {
            CryptoErr::not_supported(format!("Unsupported algorithm: {raw_name}"))
        })?;
        let extractable = args.get(1).boolean_value(scope);
        let usages_val = args.get(2);

        match canon {
            "AES-GCM" | "AES-CBC" | "AES-CTR" | "AES-KW" => {
                let obj = alg_obj.ok_or_else(|| {
                    CryptoErr::type_err(format!(
                        "{canon} generateKey requires an algorithm object."
                    ))
                })?;
                let length = try_get_opt_u32(scope, obj, "length")
                    .map_err(|()| CryptoErr::JsThrown)?
                    .ok_or_else(|| CryptoErr::type_err("AesKeyGenParams: length is required."))?;
                if !matches!(length, 128 | 192 | 256) {
                    return Err(CryptoErr::op_err(format!(
                        "{canon} key length must be 128, 192, or 256 bits."
                    )));
                }
                let allowed: &[&str] = if canon == "AES-KW" {
                    &["wrapKey", "unwrapKey"]
                } else {
                    &["encrypt", "decrypt", "wrapKey", "unwrapKey"]
                };
                let usages = parse_usages(scope, usages_val, allowed, false)?;
                let mut raw = vec![0u8; (length / 8) as usize];
                fill_csprng(&mut raw);
                let state = CryptoKeyState {
                    key_type: KeyType::Secret,
                    extractable,
                    algorithm: KeyAlgorithm::Aes {
                        name: canon,
                        length,
                    },
                    usages,
                    material: KeyMaterial::Raw(raw),
                };
                new_crypto_key(scope, state)
                    .map(Into::into)
                    .ok_or_else(|| CryptoErr::op_err("Failed to allocate CryptoKey."))
            }
            "HMAC" => {
                let obj = alg_obj.ok_or_else(|| {
                    CryptoErr::type_err("HMAC generateKey requires an algorithm object.")
                })?;
                let hash = extract_hash_prop(scope, obj)?;
                let length =
                    try_get_opt_enforced_u32(scope, obj, "length", "HmacKeyGenParams.length")?
                        .unwrap_or((hash.block_len() * 8) as u32);
                if length == 0 || (length as usize) > MAX_DERIVE_OR_KEY_BITS {
                    return Err(CryptoErr::op_err(format!(
                        "HMAC key length ({length} bits) must be in 1..={MAX_DERIVE_OR_KEY_BITS}."
                    )));
                }
                let usages = parse_usages(scope, usages_val, &["sign", "verify"], false)?;
                let byte_len = (length as usize).div_ceil(8);
                let mut raw = vec![0u8; byte_len];
                fill_csprng(&mut raw);
                let state = CryptoKeyState {
                    key_type: KeyType::Secret,
                    extractable,
                    algorithm: KeyAlgorithm::Hmac { hash, length },
                    usages,
                    material: KeyMaterial::Raw(raw),
                };
                new_crypto_key(scope, state)
                    .map(Into::into)
                    .ok_or_else(|| CryptoErr::op_err("Failed to allocate CryptoKey."))
            }
            "ECDSA" | "ECDH" => {
                let obj = alg_obj.ok_or_else(|| {
                    CryptoErr::type_err(format!("{canon} generateKey requires namedCurve."))
                })?;
                let curve_str = try_get_opt_string(scope, obj, "namedCurve")
                    .map_err(|()| CryptoErr::JsThrown)?
                    .ok_or_else(|| {
                        CryptoErr::type_err("EcKeyGenParams: namedCurve is required.")
                    })?;
                let curve = NamedCurve::from_name(&curve_str)?;
                let (allowed_all, pub_u, priv_u): (&[&str], &[&str], &[&str]) = if canon == "ECDSA"
                {
                    (&["sign", "verify"], &["verify"], &["sign"])
                } else {
                    (
                        &["deriveKey", "deriveBits"],
                        &[],
                        &["deriveKey", "deriveBits"],
                    )
                };
                let all_usages = parse_usages(scope, usages_val, allowed_all, false)?;
                let pub_usages: Vec<String> = all_usages
                    .iter()
                    .filter(|u| pub_u.contains(&u.as_str()))
                    .cloned()
                    .collect();
                let priv_usages: Vec<String> = all_usages
                    .iter()
                    .filter(|u| priv_u.contains(&u.as_str()))
                    .cloned()
                    .collect();
                if priv_usages.is_empty() {
                    return Err(CryptoErr::dom(
                        "SyntaxError",
                        "Private key usages cannot be empty.",
                    ));
                }
                let (priv_der, pub_der) = generate_ec_keypair(curve)?;
                let alg = KeyAlgorithm::Ec {
                    name: canon,
                    named_curve: curve,
                };
                let pub_state = CryptoKeyState {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: alg.clone(),
                    usages: pub_usages,
                    material: KeyMaterial::EcPublicDer {
                        curve,
                        der: pub_der,
                    },
                };
                let priv_state = CryptoKeyState {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: alg,
                    usages: priv_usages,
                    material: KeyMaterial::EcPrivateDer(priv_der),
                };
                new_crypto_key_pair(scope, pub_state, priv_state)
                    .map(Into::into)
                    .ok_or_else(|| CryptoErr::op_err("Failed to allocate CryptoKeyPair."))
            }
            "Ed25519" => {
                let all_usages = parse_usages(scope, usages_val, &["sign", "verify"], false)?;
                let pub_usages: Vec<String> = all_usages
                    .iter()
                    .filter(|u| u.as_str() == "verify")
                    .cloned()
                    .collect();
                let priv_usages: Vec<String> = all_usages
                    .iter()
                    .filter(|u| u.as_str() == "sign")
                    .cloned()
                    .collect();
                if priv_usages.is_empty() {
                    return Err(CryptoErr::dom(
                        "SyntaxError",
                        "Ed25519 private key must include 'sign' usage.",
                    ));
                }
                let (seed, pub_raw) = generate_ed25519_keypair()?;
                let pub_state = CryptoKeyState {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::Ed25519,
                    usages: pub_usages,
                    material: KeyMaterial::Ed25519PublicRaw(pub_raw),
                };
                let priv_state = CryptoKeyState {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::Ed25519,
                    usages: priv_usages,
                    material: KeyMaterial::Ed25519PrivateSeed(seed),
                };
                new_crypto_key_pair(scope, pub_state, priv_state)
                    .map(Into::into)
                    .ok_or_else(|| CryptoErr::op_err("Failed to allocate CryptoKeyPair."))
            }
            "RSASSA-PKCS1-v1_5" | "RSA-PSS" | "RSA-OAEP" => {
                let obj = alg_obj.ok_or_else(|| {
                    CryptoErr::type_err(format!(
                        "{canon} generateKey requires an algorithm object."
                    ))
                })?;
                let modulus_length = try_get_opt_u32(scope, obj, "modulusLength")
                    .map_err(|()| CryptoErr::JsThrown)?
                    .ok_or_else(|| {
                        CryptoErr::type_err("RsaHashedKeyGenParams: modulusLength is required.")
                    })?;
                let pub_exp_in = require_buf_prop(scope, obj, "publicExponent")?;
                let hash = extract_hash_prop(scope, obj)?;
                let (allowed_all, pub_u, priv_u): (&[&str], &[&str], &[&str]) =
                    if canon == "RSA-OAEP" {
                        (
                            &["encrypt", "decrypt", "wrapKey", "unwrapKey"],
                            &["encrypt", "wrapKey"],
                            &["decrypt", "unwrapKey"],
                        )
                    } else {
                        (&["sign", "verify"], &["verify"], &["sign"])
                    };
                let all_usages = parse_usages(scope, usages_val, allowed_all, false)?;
                let pub_usages: Vec<String> = all_usages
                    .iter()
                    .filter(|u| pub_u.contains(&u.as_str()))
                    .cloned()
                    .collect();
                let priv_usages: Vec<String> = all_usages
                    .iter()
                    .filter(|u| priv_u.contains(&u.as_str()))
                    .cloned()
                    .collect();
                if priv_usages.is_empty() {
                    return Err(CryptoErr::dom(
                        "SyntaxError",
                        "Private key usages cannot be empty.",
                    ));
                }
                let generated = generate_rsa_keypair(modulus_length, &pub_exp_in)?;
                let alg = KeyAlgorithm::Rsa {
                    name: canon,
                    modulus_length,
                    public_exponent: generated.public_exponent,
                    hash,
                };
                let pub_state = CryptoKeyState {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: alg.clone(),
                    usages: pub_usages,
                    material: KeyMaterial::RsaPublicDer(generated.pub_der),
                };
                let priv_state = CryptoKeyState {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: alg,
                    usages: priv_usages,
                    material: KeyMaterial::RsaPrivateDer(generated.priv_der),
                };
                new_crypto_key_pair(scope, pub_state, priv_state)
                    .map(Into::into)
                    .ok_or_else(|| CryptoErr::op_err("Failed to allocate CryptoKeyPair."))
            }
            _ => Err(CryptoErr::not_supported(format!(
                "{canon} does not support generateKey."
            ))),
        }
    });
}

// ---------------------------------------------------------------------------
// 3 & 4. importKey / exportKey
// ---------------------------------------------------------------------------

fn subtle_import_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 5, "importKey", |scope| {
        let Some(format) = to_rust_string(scope, args.get(0)) else {
            return Err(CryptoErr::JsThrown);
        };
        let data = read_import_data(scope, &format, args.get(1))?;
        let extractable = args.get(3).boolean_value(scope);
        let state = import_key_impl(scope, &format, data, args.get(2), extractable, args.get(4))?;
        new_crypto_key(scope, state)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate CryptoKey."))
    });
}

fn subtle_export_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 2, "exportKey", |scope| {
        let Some(format) = to_rust_string(scope, args.get(0)) else {
            return Err(CryptoErr::JsThrown);
        };
        let key = extract_key_state(scope, args.get(1))?;
        match export_key_material(&format, &key)? {
            ExportResult::Bytes(bytes) => super::new_array_buffer_from_vec(scope, bytes)
                .map(Into::into)
                .ok_or_else(|| CryptoErr::op_err("Failed to allocate ArrayBuffer.")),
            ExportResult::Jwk(jwk) => jwk_to_js_val(scope, &jwk),
        }
    });
}

// ---------------------------------------------------------------------------
// 5 & 6. sign / verify
// ---------------------------------------------------------------------------

fn subtle_sign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 3, "sign", |scope| {
        let (raw_name, alg_obj) = extract_alg_name(scope, args.get(0))?;
        let canon = canonical_alg_name(&raw_name).ok_or_else(|| {
            CryptoErr::not_supported(format!("Unsupported algorithm: {raw_name}"))
        })?;
        let key = extract_key_state(scope, args.get(1))?;
        let data = read_buffer_source(scope, args.get(2))?;
        if key.algorithm.name() != canon {
            return Err(CryptoErr::invalid_access(
                "Key algorithm does not match sign algorithm.",
            ));
        }
        key.require_usage("sign")?;
        let sig = match (&key.algorithm, &key.material) {
            (KeyAlgorithm::Hmac { hash, .. }, KeyMaterial::Raw(raw)) => {
                hmac_sign(*hash, raw, &data)?
            }
            (KeyAlgorithm::Ec { named_curve, .. }, KeyMaterial::EcPrivateDer(der)) => {
                let obj = alg_obj.ok_or_else(|| {
                    CryptoErr::type_err("ECDSA sign requires EcdsaParams with hash.")
                })?;
                let hash = extract_hash_prop(scope, obj)?;
                ecdsa_sign(*named_curve, der, hash, &data)?
            }
            (KeyAlgorithm::Ed25519, KeyMaterial::Ed25519PrivateSeed(seed)) => {
                ed25519_sign(seed, &data)?
            }
            (KeyAlgorithm::Rsa { name, hash, .. }, KeyMaterial::RsaPrivateDer(der)) => {
                if *name == "RSASSA-PKCS1-v1_5" {
                    rsa_pkcs1_sign(der, *hash, &data)?
                } else if *name == "RSA-PSS" {
                    let obj = alg_obj.ok_or_else(|| {
                        CryptoErr::type_err("RSA-PSS sign requires RsaPssParams with saltLength.")
                    })?;
                    let salt_len = try_get_opt_enforced_u32(
                        scope,
                        obj,
                        "saltLength",
                        "RsaPssParams.saltLength",
                    )?
                    .ok_or_else(|| CryptoErr::type_err("RsaPssParams: saltLength is required."))?;
                    rsa_pss_sign(der, *hash, salt_len, &data)?
                } else {
                    return Err(CryptoErr::not_supported("Key algorithm cannot sign."));
                }
            }
            _ => {
                return Err(CryptoErr::invalid_access(
                    "CryptoKey type cannot be used for sign.",
                ));
            }
        };
        super::new_array_buffer_from_vec(scope, sig)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate signature ArrayBuffer."))
    });
}

fn subtle_verify<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 4, "verify", |scope| {
        let (raw_name, alg_obj) = extract_alg_name(scope, args.get(0))?;
        let canon = canonical_alg_name(&raw_name).ok_or_else(|| {
            CryptoErr::not_supported(format!("Unsupported algorithm: {raw_name}"))
        })?;
        let key = extract_key_state(scope, args.get(1))?;
        let sig = read_buffer_source(scope, args.get(2))?;
        let data = read_buffer_source(scope, args.get(3))?;
        if key.algorithm.name() != canon {
            return Err(CryptoErr::invalid_access(
                "Key algorithm does not match verify algorithm.",
            ));
        }
        key.require_usage("verify")?;
        let ok = match (&key.algorithm, &key.material) {
            (KeyAlgorithm::Hmac { hash, .. }, KeyMaterial::Raw(raw)) => {
                hmac_verify(*hash, raw, &sig, &data)?
            }
            (KeyAlgorithm::Ec { named_curve, .. }, KeyMaterial::EcPublicDer { der, .. }) => {
                let obj = alg_obj.ok_or_else(|| {
                    CryptoErr::type_err("ECDSA verify requires EcdsaParams with hash.")
                })?;
                let hash = extract_hash_prop(scope, obj)?;
                ecdsa_verify(*named_curve, der, hash, &sig, &data)?
            }
            (KeyAlgorithm::Ed25519, KeyMaterial::Ed25519PublicRaw(raw)) => {
                ed25519_verify(raw, &sig, &data)?
            }
            (KeyAlgorithm::Rsa { name, hash, .. }, KeyMaterial::RsaPublicDer(der)) => {
                if *name == "RSASSA-PKCS1-v1_5" {
                    rsa_pkcs1_verify(der, *hash, &sig, &data)?
                } else if *name == "RSA-PSS" {
                    let obj = alg_obj.ok_or_else(|| {
                        CryptoErr::type_err("RSA-PSS verify requires RsaPssParams with saltLength.")
                    })?;
                    let salt_len = try_get_opt_enforced_u32(
                        scope,
                        obj,
                        "saltLength",
                        "RsaPssParams.saltLength",
                    )?
                    .ok_or_else(|| CryptoErr::type_err("RsaPssParams: saltLength is required."))?;
                    rsa_pss_verify(der, *hash, salt_len, &sig, &data)?
                } else {
                    return Err(CryptoErr::not_supported("Key algorithm cannot verify."));
                }
            }
            _ => {
                return Err(CryptoErr::invalid_access(
                    "CryptoKey type cannot be used for verify.",
                ));
            }
        };
        Ok(v8::Boolean::new(scope, ok).into())
    });
}

/// Install `SubtleCrypto` into the current context.
pub(super) fn install(scope: &mut v8::PinScope) {
    // All 12 Promise-returning methods use `method_unchecked` so invalid `this`
    // returns a rejected Promise (`TypeError: Illegal invocation`) matching
    // Chrome 148 instead of throwing synchronously.
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SubtleCrypto)
        .method_unchecked("decrypt", subtle_decrypt, 3)
        .method_unchecked("deriveBits", subtle_derive_bits, 2)
        .method_unchecked("deriveKey", subtle_derive_key, 5)
        .method_unchecked("digest", subtle_digest, 2)
        .method_unchecked("encrypt", subtle_encrypt, 3)
        .method_unchecked("exportKey", subtle_export_key, 2)
        .method_unchecked("generateKey", subtle_generate_key, 3)
        .method_unchecked("importKey", subtle_import_key, 5)
        .method_unchecked("sign", subtle_sign, 3)
        .method_unchecked("unwrapKey", subtle_unwrap_key, 7)
        .method_unchecked("verify", subtle_verify, 4)
        .method_unchecked("wrapKey", subtle_wrap_key, 4)
        .finish();
}
