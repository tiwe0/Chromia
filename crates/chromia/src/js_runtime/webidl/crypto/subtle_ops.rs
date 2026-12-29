//! `SubtleCrypto` encryption, decryption, key derivation (`deriveBits` /
//! `deriveKey`), and key wrapping (`wrapKey` / `unwrapKey`) operations.

use super::asymmetric::{ecdh_derive_bits, rsa_oaep_decrypt, rsa_oaep_encrypt};
use super::derive_jwk::{ExportResult, export_key_material, hkdf_derive_bits, pbkdf2_derive_bits};
use super::import_key::{ImportData, import_key_impl};
use super::key::{
    CryptoKeyState, KeyAlgorithm, KeyMaterial, KeyType, extract_key_state, new_crypto_key,
};
use super::subtle::{opt_buf_prop, require_buf_prop, run_subtle};
use super::symmetric::{
    aes_cbc_decrypt, aes_cbc_encrypt, aes_ctr_crypt, aes_gcm_decrypt, aes_gcm_encrypt,
    aes_kw_unwrap, aes_kw_wrap,
};
use super::{
    CryptoErr, MAX_DERIVE_OR_KEY_BITS, canonical_alg_name, enforce_range_u32, extract_alg_name,
    extract_hash_prop, read_buffer_source, try_get_opt_enforced_u32,
};
use crate::js_runtime::webidl::builder::{to_rust_string, try_get_opt_u32, try_get_prop};
use deno_core::v8;

fn encrypt_with_key(
    scope: &mut v8::PinScope,
    alg_val: v8::Local<v8::Value>,
    key: &CryptoKeyState,
    data: &[u8],
    required_usage: &str,
    allow_aes_kw: bool,
) -> Result<Vec<u8>, CryptoErr> {
    let (raw_name, alg_obj) = extract_alg_name(scope, alg_val)?;
    let canon = canonical_alg_name(&raw_name)
        .ok_or_else(|| CryptoErr::not_supported(format!("Unsupported algorithm: {raw_name}")))?;
    if key.algorithm.name() != canon {
        return Err(CryptoErr::invalid_access(
            "Key algorithm does not match encryption algorithm.",
        ));
    }
    key.require_usage(required_usage)?;
    match (canon, &key.algorithm, &key.material) {
        ("AES-GCM", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("AES-GCM requires AesGcmParams."))?;
            let iv = require_buf_prop(scope, obj, "iv")?;
            let aad = opt_buf_prop(scope, obj, "additionalData")?;
            let tag_bits = try_get_opt_u32(scope, obj, "tagLength")
                .map_err(|()| CryptoErr::JsThrown)?
                .unwrap_or(128);
            aes_gcm_encrypt(raw, &iv, &aad, data, tag_bits)
        }
        ("AES-CBC", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("AES-CBC requires AesCbcParams."))?;
            let iv = require_buf_prop(scope, obj, "iv")?;
            aes_cbc_encrypt(raw, &iv, data)
        }
        ("AES-CTR", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("AES-CTR requires AesCtrParams."))?;
            let counter = require_buf_prop(scope, obj, "counter")?;
            let length = try_get_opt_u32(scope, obj, "length")
                .map_err(|()| CryptoErr::JsThrown)?
                .ok_or_else(|| CryptoErr::type_err("AesCtrParams: length is required."))?;
            aes_ctr_crypt(raw, &counter, length, data)
        }
        ("AES-KW", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) if allow_aes_kw => {
            aes_kw_wrap(raw, data)
        }
        ("RSA-OAEP", KeyAlgorithm::Rsa { hash, .. }, KeyMaterial::RsaPublicDer(der)) => {
            let label = match alg_obj {
                Some(obj) => opt_buf_prop(scope, obj, "label")?,
                None => Vec::new(),
            };
            rsa_oaep_encrypt(der, *hash, &label, data)
        }
        _ => Err(CryptoErr::not_supported(format!(
            "{canon} does not support this encryption/wrap operation."
        ))),
    }
}

fn decrypt_with_key(
    scope: &mut v8::PinScope,
    alg_val: v8::Local<v8::Value>,
    key: &CryptoKeyState,
    data: &[u8],
    required_usage: &str,
    allow_aes_kw: bool,
) -> Result<Vec<u8>, CryptoErr> {
    let (raw_name, alg_obj) = extract_alg_name(scope, alg_val)?;
    let canon = canonical_alg_name(&raw_name)
        .ok_or_else(|| CryptoErr::not_supported(format!("Unsupported algorithm: {raw_name}")))?;
    if key.algorithm.name() != canon {
        return Err(CryptoErr::invalid_access(
            "Key algorithm does not match decryption algorithm.",
        ));
    }
    key.require_usage(required_usage)?;
    match (canon, &key.algorithm, &key.material) {
        ("AES-GCM", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("AES-GCM requires AesGcmParams."))?;
            let iv = require_buf_prop(scope, obj, "iv")?;
            let aad = opt_buf_prop(scope, obj, "additionalData")?;
            let tag_bits = try_get_opt_u32(scope, obj, "tagLength")
                .map_err(|()| CryptoErr::JsThrown)?
                .unwrap_or(128);
            aes_gcm_decrypt(raw, &iv, &aad, data, tag_bits)
        }
        ("AES-CBC", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("AES-CBC requires AesCbcParams."))?;
            let iv = require_buf_prop(scope, obj, "iv")?;
            aes_cbc_decrypt(raw, &iv, data)
        }
        ("AES-CTR", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("AES-CTR requires AesCtrParams."))?;
            let counter = require_buf_prop(scope, obj, "counter")?;
            let length = try_get_opt_u32(scope, obj, "length")
                .map_err(|()| CryptoErr::JsThrown)?
                .ok_or_else(|| CryptoErr::type_err("AesCtrParams: length is required."))?;
            aes_ctr_crypt(raw, &counter, length, data)
        }
        ("AES-KW", KeyAlgorithm::Aes { .. }, KeyMaterial::Raw(raw)) if allow_aes_kw => {
            aes_kw_unwrap(raw, data)
        }
        ("RSA-OAEP", KeyAlgorithm::Rsa { hash, .. }, KeyMaterial::RsaPrivateDer(der)) => {
            let label = match alg_obj {
                Some(obj) => opt_buf_prop(scope, obj, "label")?,
                None => Vec::new(),
            };
            rsa_oaep_decrypt(der, *hash, &label, data)
        }
        _ => Err(CryptoErr::not_supported(format!(
            "{canon} does not support this decryption/unwrap operation."
        ))),
    }
}

pub(super) fn subtle_encrypt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 3, "encrypt", |scope| {
        let key = extract_key_state(scope, args.get(1))?;
        let data = read_buffer_source(scope, args.get(2))?;
        let ct = encrypt_with_key(scope, args.get(0), &key, &data, "encrypt", false)?;
        super::new_array_buffer_from_vec(scope, ct)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate ciphertext ArrayBuffer."))
    });
}

pub(super) fn subtle_decrypt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 3, "decrypt", |scope| {
        let key = extract_key_state(scope, args.get(1))?;
        let data = read_buffer_source(scope, args.get(2))?;
        let pt = decrypt_with_key(scope, args.get(0), &key, &data, "decrypt", false)?;
        super::new_array_buffer_from_vec(scope, pt)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate plaintext ArrayBuffer."))
    });
}

fn derive_bits_inner(
    scope: &mut v8::PinScope,
    alg_val: v8::Local<v8::Value>,
    base_key: &CryptoKeyState,
    bit_len_opt: Option<usize>,
    required_usage: &str,
) -> Result<Vec<u8>, CryptoErr> {
    let (raw_name, alg_obj) = extract_alg_name(scope, alg_val)?;
    let canon = canonical_alg_name(&raw_name)
        .ok_or_else(|| CryptoErr::not_supported(format!("Unsupported algorithm: {raw_name}")))?;
    if base_key.algorithm.name() != canon {
        return Err(CryptoErr::invalid_access(
            "Base key algorithm does not match derivation algorithm.",
        ));
    }
    base_key.require_usage(required_usage)?;
    match (canon, &base_key.algorithm, &base_key.material) {
        ("PBKDF2", KeyAlgorithm::Pbkdf2, KeyMaterial::Raw(pass)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("PBKDF2 requires Pbkdf2Params."))?;
            let salt = require_buf_prop(scope, obj, "salt")?;
            let iterations =
                try_get_opt_enforced_u32(scope, obj, "iterations", "Pbkdf2Params.iterations")?
                    .ok_or_else(|| CryptoErr::type_err("Pbkdf2Params: iterations is required."))?;
            let hash = extract_hash_prop(scope, obj)?;
            let bits = bit_len_opt
                .ok_or_else(|| CryptoErr::op_err("PBKDF2 requires an explicit bit length."))?;
            pbkdf2_derive_bits(pass, &salt, iterations, hash, bits)
        }
        ("HKDF", KeyAlgorithm::Hkdf, KeyMaterial::Raw(ikm)) => {
            let obj = alg_obj.ok_or_else(|| CryptoErr::type_err("HKDF requires HkdfParams."))?;
            let hash = extract_hash_prop(scope, obj)?;
            let salt = require_buf_prop(scope, obj, "salt")?;
            let info = require_buf_prop(scope, obj, "info")?;
            let bits = bit_len_opt
                .ok_or_else(|| CryptoErr::op_err("HKDF requires an explicit bit length."))?;
            hkdf_derive_bits(ikm, &salt, &info, hash, bits)
        }
        ("ECDH", KeyAlgorithm::Ec { named_curve, .. }, KeyMaterial::EcPrivateDer(der)) => {
            let obj =
                alg_obj.ok_or_else(|| CryptoErr::type_err("ECDH requires EcdhKeyDeriveParams."))?;
            let Ok(pub_val) = try_get_prop(scope, obj, "public") else {
                return Err(CryptoErr::JsThrown);
            };
            let peer = extract_key_state(scope, pub_val)?;
            peer.require_type(KeyType::Public)?;
            let KeyMaterial::EcPublicDer {
                curve: peer_curve,
                der: peer_der,
            } = &peer.material
            else {
                return Err(CryptoErr::invalid_access(
                    "ECDH public parameter is not an EC key.",
                ));
            };
            if peer_curve != named_curve || peer.algorithm.name() != "ECDH" {
                return Err(CryptoErr::invalid_access(
                    "ECDH peer key curve/algorithm mismatch.",
                ));
            }
            ecdh_derive_bits(*named_curve, der, peer_der, bit_len_opt)
        }
        _ => Err(CryptoErr::not_supported(format!(
            "{canon} does not support key derivation."
        ))),
    }
}

pub(super) fn subtle_derive_bits<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 2, "deriveBits", |scope| {
        let base_key = extract_key_state(scope, args.get(1))?;
        let bit_len_opt = if args.length() < 3 || args.get(2).is_null_or_undefined() {
            None
        } else {
            Some(enforce_range_u32(scope, args.get(2), "deriveBits length")? as usize)
        };
        let bytes = derive_bits_inner(scope, args.get(0), &base_key, bit_len_opt, "deriveBits")?;
        super::new_array_buffer_from_vec(scope, bytes)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate derived ArrayBuffer."))
    });
}

pub(super) fn subtle_derive_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 5, "deriveKey", |scope| {
        let base_key = extract_key_state(scope, args.get(1))?;
        let derived_alg_val = args.get(2);
        let extractable = args.get(3).boolean_value(scope);
        let usages_val = args.get(4);

        let (raw_derived, derived_obj) = extract_alg_name(scope, derived_alg_val)?;
        let derived_canon = canonical_alg_name(&raw_derived).ok_or_else(|| {
            CryptoErr::not_supported(format!("Unsupported derivedKeyType: {raw_derived}"))
        })?;
        let bit_len: usize = match derived_canon {
            "AES-GCM" | "AES-CBC" | "AES-CTR" | "AES-KW" => {
                let obj = derived_obj.ok_or_else(|| {
                    CryptoErr::type_err("derivedKeyType requires an object with length.")
                })?;
                let len = try_get_opt_u32(scope, obj, "length")
                    .map_err(|()| CryptoErr::JsThrown)?
                    .ok_or_else(|| CryptoErr::type_err("derivedKeyType: length is required."))?;
                if !matches!(len, 128 | 192 | 256) {
                    return Err(CryptoErr::op_err(
                        "Derived AES key length must be 128, 192, or 256 bits.",
                    ));
                }
                len as usize
            }
            "HMAC" => {
                let obj = derived_obj.ok_or_else(|| {
                    CryptoErr::type_err("HMAC derivedKeyType requires an object with hash.")
                })?;
                let hash = extract_hash_prop(scope, obj)?;
                let len =
                    try_get_opt_enforced_u32(scope, obj, "length", "HmacImportParams.length")?
                        .unwrap_or((hash.block_len() * 8) as u32);
                if len == 0 || (len as usize) > MAX_DERIVE_OR_KEY_BITS {
                    return Err(CryptoErr::op_err(format!(
                        "Derived HMAC key length ({len} bits) must be in 1..={MAX_DERIVE_OR_KEY_BITS}."
                    )));
                }
                len as usize
            }
            _ => {
                return Err(CryptoErr::not_supported(format!(
                    "Unsupported derivedKeyType '{derived_canon}'."
                )));
            }
        };
        let raw_bytes =
            derive_bits_inner(scope, args.get(0), &base_key, Some(bit_len), "deriveKey")?;
        let state = import_key_impl(
            scope,
            "raw",
            ImportData::Bytes(raw_bytes),
            derived_alg_val,
            extractable,
            usages_val,
        )?;
        new_crypto_key(scope, state)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate derived CryptoKey."))
    });
}

pub(super) fn subtle_wrap_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 4, "wrapKey", |scope| {
        let Some(format) = to_rust_string(scope, args.get(0)) else {
            return Err(CryptoErr::JsThrown);
        };
        let target_key = extract_key_state(scope, args.get(1))?;
        let wrapping_key = extract_key_state(scope, args.get(2))?;
        let raw_exported = match export_key_material(&format, &target_key)? {
            ExportResult::Bytes(b) => b,
            ExportResult::Jwk(jwk) => serde_json::to_vec(&jwk)
                .map_err(|_| CryptoErr::op_err("Failed to encode JWK for wrapKey."))?,
        };
        let wrapped = encrypt_with_key(
            scope,
            args.get(3),
            &wrapping_key,
            &raw_exported,
            "wrapKey",
            true,
        )?;
        super::new_array_buffer_from_vec(scope, wrapped)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate wrapped ArrayBuffer."))
    });
}

pub(super) fn subtle_unwrap_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    run_subtle(scope, &args, rv, 7, "unwrapKey", |scope| {
        let Some(format) = to_rust_string(scope, args.get(0)) else {
            return Err(CryptoErr::JsThrown);
        };
        let wrapped_bytes = read_buffer_source(scope, args.get(1))?;
        let unwrapping_key = extract_key_state(scope, args.get(2))?;
        let unwrapped_bytes = decrypt_with_key(
            scope,
            args.get(3),
            &unwrapping_key,
            &wrapped_bytes,
            "unwrapKey",
            true,
        )?;
        let import_data = if format == "jwk" {
            let text = std::str::from_utf8(&unwrapped_bytes)
                .map_err(|_| CryptoErr::data_err("Unwrapped JWK is not valid UTF-8."))?;
            let jwk: serde_json::Value = serde_json::from_str(text)
                .map_err(|_| CryptoErr::data_err("Unwrapped JWK is not valid JSON."))?;
            ImportData::Jwk(jwk)
        } else {
            ImportData::Bytes(unwrapped_bytes)
        };
        let extractable = args.get(5).boolean_value(scope);
        let state = import_key_impl(
            scope,
            &format,
            import_data,
            args.get(4),
            extractable,
            args.get(6),
        )?;
        new_crypto_key(scope, state)
            .map(Into::into)
            .ok_or_else(|| CryptoErr::op_err("Failed to allocate unwrapped CryptoKey."))
    });
}
