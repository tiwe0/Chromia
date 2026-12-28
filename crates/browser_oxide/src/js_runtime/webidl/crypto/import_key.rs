//! Key import (`raw`, `pkcs8`, `spki`, `jwk`) for all W3C WebCrypto algorithms.

use super::asymmetric::{
    ed25519_pub_from_seed, ed25519_raw_from_spki, ed25519_raw_to_spki, ed25519_seed_from_pkcs8,
    rsa_meta_from_pkey,
};
use super::derive_jwk::{
    aes_jwk_alg, b64u_decode, hmac_jwk_alg, js_val_to_jwk, jwk_str, rsa_jwk_alg, validate_jwk_meta,
};
use super::key::{parse_usages, CryptoKeyState, KeyAlgorithm, KeyMaterial, KeyType};
use super::{
    canonical_alg_name, extract_alg_name, extract_hash_prop, read_buffer_source,
    try_get_opt_enforced_u32, CryptoErr, NamedCurve,
};
use crate::js_runtime::webidl::builder::try_get_opt_string;
use boring2::bn::{BigNum, BigNumContext};
use boring2::ec::{EcGroup, EcKey, EcPoint};
use boring2::pkey::{Id, PKey};
use boring2::rsa::{Rsa, RsaPrivateKeyBuilder};
use deno_core::v8;
use serde_json::Value;

pub(super) enum ImportData {
    Bytes(Vec<u8>),
    Jwk(Value),
}

pub(super) fn read_import_data(
    scope: &mut v8::PinScope,
    format: &str,
    val: v8::Local<v8::Value>,
) -> Result<ImportData, CryptoErr> {
    if format == "jwk" {
        js_val_to_jwk(scope, val).map(ImportData::Jwk)
    } else {
        read_buffer_source(scope, val).map(ImportData::Bytes)
    }
}

pub(super) fn import_key_impl(
    scope: &mut v8::PinScope,
    format: &str,
    data: ImportData,
    alg_val: v8::Local<v8::Value>,
    extractable: bool,
    usages_val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    let (raw_name, alg_obj) = extract_alg_name(scope, alg_val)?;
    let canon = canonical_alg_name(&raw_name).ok_or_else(|| {
        CryptoErr::not_supported(format!("Unrecognized algorithm name '{raw_name}'."))
    })?;
    match canon {
        "AES-GCM" | "AES-CBC" | "AES-CTR" | "AES-KW" => {
            import_aes(scope, canon, format, data, extractable, usages_val)
        }
        "HMAC" => import_hmac(scope, format, data, alg_obj, extractable, usages_val),
        "PBKDF2" | "HKDF" => import_kdf(scope, canon, format, data, extractable, usages_val),
        "ECDSA" | "ECDH" => import_ec(scope, canon, format, data, alg_obj, extractable, usages_val),
        "Ed25519" => import_ed25519(scope, format, data, extractable, usages_val),
        "RSASSA-PKCS1-v1_5" | "RSA-PSS" | "RSA-OAEP" => {
            import_rsa(scope, canon, format, data, alg_obj, extractable, usages_val)
        }
        _ => Err(CryptoErr::not_supported(format!(
            "Algorithm '{canon}' does not support importKey."
        ))),
    }
}

fn import_aes(
    scope: &mut v8::PinScope,
    name: &'static str,
    format: &str,
    data: ImportData,
    extractable: bool,
    usages_val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    let allowed: &[&str] = if name == "AES-KW" {
        &["wrapKey", "unwrapKey"]
    } else {
        &["encrypt", "decrypt", "wrapKey", "unwrapKey"]
    };
    let usages = parse_usages(scope, usages_val, allowed, false)?;
    let raw = match (format, data) {
        ("raw", ImportData::Bytes(b)) => b,
        ("jwk", ImportData::Jwk(jwk)) => {
            if jwk_str(&jwk, "kty")? != "oct" {
                return Err(CryptoErr::data_err("AES JWK must have kty='oct'."));
            }
            let raw = b64u_decode(jwk_str(&jwk, "k")?)?;
            let Some(exp_alg) = aes_jwk_alg(name, (raw.len() * 8) as u32) else {
                return Err(CryptoErr::data_err(format!(
                    "{name} key length must be 128, 192, or 256 bits."
                )));
            };
            validate_jwk_meta(&jwk, extractable, &usages, "enc", &[exp_alg])?;
            raw
        }
        _ => {
            return Err(CryptoErr::not_supported(format!(
                "{name} does not support '{format}' import."
            )))
        }
    };
    if !matches!(raw.len(), 16 | 24 | 32) {
        return Err(CryptoErr::data_err(format!(
            "{name} key length must be 128, 192, or 256 bits."
        )));
    }
    let length = (raw.len() * 8) as u32;
    Ok(CryptoKeyState {
        key_type: KeyType::Secret,
        extractable,
        algorithm: KeyAlgorithm::Aes { name, length },
        usages,
        material: KeyMaterial::Raw(raw),
    })
}

fn import_hmac(
    scope: &mut v8::PinScope,
    format: &str,
    data: ImportData,
    alg_obj: Option<v8::Local<v8::Object>>,
    extractable: bool,
    usages_val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    let obj = alg_obj.ok_or_else(|| CryptoErr::type_err("HMAC importKey requires an object."))?;
    let hash = extract_hash_prop(scope, obj)?;
    let explicit_len = try_get_opt_enforced_u32(scope, obj, "length", "HmacImportParams.length")?;
    let usages = parse_usages(scope, usages_val, &["sign", "verify"], false)?;
    let raw = match (format, data) {
        ("raw", ImportData::Bytes(b)) => b,
        ("jwk", ImportData::Jwk(jwk)) => {
            if jwk_str(&jwk, "kty")? != "oct" {
                return Err(CryptoErr::data_err("HMAC JWK must have kty='oct'."));
            }
            validate_jwk_meta(&jwk, extractable, &usages, "sig", &[hmac_jwk_alg(hash)])?;
            b64u_decode(jwk_str(&jwk, "k")?)?
        }
        _ => {
            return Err(CryptoErr::not_supported(format!(
                "HMAC does not support '{format}' import."
            )))
        }
    };
    if raw.is_empty() {
        return Err(CryptoErr::data_err("HMAC key data must not be empty."));
    }
    let bit_len = (raw.len() * 8) as u32;
    if let Some(req) = explicit_len {
        if req == 0 || req > bit_len || req <= bit_len.saturating_sub(8) {
            return Err(CryptoErr::data_err(
                "HMAC explicit length does not match key byte length.",
            ));
        }
    }
    Ok(CryptoKeyState {
        key_type: KeyType::Secret,
        extractable,
        algorithm: KeyAlgorithm::Hmac {
            hash,
            length: explicit_len.unwrap_or(bit_len),
        },
        usages,
        material: KeyMaterial::Raw(raw),
    })
}

fn import_kdf(
    scope: &mut v8::PinScope,
    name: &'static str,
    format: &str,
    data: ImportData,
    extractable: bool,
    usages_val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    if format != "raw" {
        return Err(CryptoErr::not_supported(format!(
            "{name} only supports 'raw' import."
        )));
    }
    if extractable {
        return Err(CryptoErr::dom(
            "SyntaxError",
            format!("{name} keys must not be extractable."),
        ));
    }
    let usages = parse_usages(scope, usages_val, &["deriveKey", "deriveBits"], false)?;
    let ImportData::Bytes(raw) = data else {
        return Err(CryptoErr::data_err("Expected BufferSource for KDF key."));
    };
    let algorithm = if name == "PBKDF2" {
        KeyAlgorithm::Pbkdf2
    } else {
        KeyAlgorithm::Hkdf
    };
    Ok(CryptoKeyState {
        key_type: KeyType::Secret,
        extractable: false,
        algorithm,
        usages,
        material: KeyMaterial::Raw(raw),
    })
}

fn import_ec(
    scope: &mut v8::PinScope,
    name: &'static str,
    format: &str,
    data: ImportData,
    alg_obj: Option<v8::Local<v8::Object>>,
    extractable: bool,
    usages_val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    let obj = alg_obj.ok_or_else(|| CryptoErr::type_err(format!("{name} requires namedCurve.")))?;
    let curve_str = try_get_opt_string(scope, obj, "namedCurve")
        .map_err(|()| CryptoErr::JsThrown)?
        .ok_or_else(|| CryptoErr::type_err("EcKeyImportParams: namedCurve is required."))?;
    let curve = NamedCurve::from_name(&curve_str)?;
    let group = EcGroup::from_curve_name(curve.nid())
        .map_err(|e| CryptoErr::op_err(format!("EC group failed: {e}")))?;

    let (pub_allowed, priv_allowed): (&[&str], &[&str]) = if name == "ECDSA" {
        (&["verify"], &["sign"])
    } else {
        (&[], &["deriveKey", "deriveBits"])
    };

    match (format, data) {
        ("raw", ImportData::Bytes(raw)) => {
            let usages = parse_usages(scope, usages_val, pub_allowed, true)?;
            let mut ctx = BigNumContext::new()
                .map_err(|e| CryptoErr::op_err(format!("BigNumContext failed: {e}")))?;
            let pt = EcPoint::from_bytes(&group, &raw, &mut ctx)
                .map_err(|_| CryptoErr::data_err("Invalid raw EC public key point."))?;
            let ec = EcKey::from_public_key(&group, &pt)
                .map_err(|_| CryptoErr::data_err("Invalid EC public key."))?;
            ec.check_key()
                .map_err(|_| CryptoErr::data_err("EC public key failed validation."))?;
            let pkey = PKey::from_ec_key(ec)
                .map_err(|e| CryptoErr::op_err(format!("EC PKey failed: {e}")))?;
            let der = pkey
                .public_key_to_der()
                .map_err(|e| CryptoErr::op_err(format!("EC SPKI encode failed: {e}")))?;
            Ok(CryptoKeyState {
                key_type: KeyType::Public,
                extractable,
                algorithm: KeyAlgorithm::Ec {
                    name,
                    named_curve: curve,
                },
                usages,
                material: KeyMaterial::EcPublicDer { curve, der },
            })
        }
        ("spki", ImportData::Bytes(der)) => {
            let usages = parse_usages(scope, usages_val, pub_allowed, true)?;
            let pkey = PKey::public_key_from_der(&der)
                .map_err(|_| CryptoErr::data_err("Invalid EC SPKI DER."))?;
            let ec = pkey
                .ec_key()
                .map_err(|_| CryptoErr::data_err("SPKI is not an EC key."))?;
            if ec.group().curve_name() != Some(curve.nid()) {
                return Err(CryptoErr::data_err(
                    "SPKI EC curve does not match namedCurve.",
                ));
            }
            let canon = pkey
                .public_key_to_der()
                .map_err(|e| CryptoErr::op_err(format!("EC SPKI normalize failed: {e}")))?;
            Ok(CryptoKeyState {
                key_type: KeyType::Public,
                extractable,
                algorithm: KeyAlgorithm::Ec {
                    name,
                    named_curve: curve,
                },
                usages,
                material: KeyMaterial::EcPublicDer { curve, der: canon },
            })
        }
        ("pkcs8", ImportData::Bytes(der)) => {
            let usages = parse_usages(scope, usages_val, priv_allowed, false)?;
            let pkey = PKey::private_key_from_pkcs8(&der)
                .map_err(|_| CryptoErr::data_err("Invalid EC PKCS#8 DER."))?;
            let ec = pkey
                .ec_key()
                .map_err(|_| CryptoErr::data_err("PKCS#8 is not an EC key."))?;
            if ec.group().curve_name() != Some(curve.nid()) {
                return Err(CryptoErr::data_err(
                    "PKCS#8 EC curve does not match namedCurve.",
                ));
            }
            let canon = pkey
                .private_key_to_der_pkcs8()
                .map_err(|e| CryptoErr::op_err(format!("EC PKCS#8 normalize failed: {e}")))?;
            Ok(CryptoKeyState {
                key_type: KeyType::Private,
                extractable,
                algorithm: KeyAlgorithm::Ec {
                    name,
                    named_curve: curve,
                },
                usages,
                material: KeyMaterial::EcPrivateDer(canon),
            })
        }
        ("jwk", ImportData::Jwk(jwk)) => {
            if jwk_str(&jwk, "kty")? != "EC" || jwk_str(&jwk, "crv")? != curve.as_str() {
                return Err(CryptoErr::data_err("EC JWK kty/crv mismatch."));
            }
            let is_priv = jwk.get("d").and_then(Value::as_str).is_some();
            let usages = if is_priv {
                parse_usages(scope, usages_val, priv_allowed, false)?
            } else {
                parse_usages(scope, usages_val, pub_allowed, true)?
            };
            let (exp_use, exp_algs): (&str, &[&str]) = if name == "ECDSA" {
                let algs: &[&str] = match curve {
                    NamedCurve::P256 => &["ES256"],
                    NamedCurve::P384 => &["ES384"],
                    NamedCurve::P521 => &["ES512"],
                };
                ("sig", algs)
            } else {
                ("enc", &[])
            };
            validate_jwk_meta(&jwk, extractable, &usages, exp_use, exp_algs)?;
            let xb = b64u_decode(jwk_str(&jwk, "x")?)?;
            let yb = b64u_decode(jwk_str(&jwk, "y")?)?;
            if xb.len() != curve.coord_len() || yb.len() != curve.coord_len() {
                return Err(CryptoErr::data_err(
                    "EC JWK x/y coordinate length mismatch.",
                ));
            }
            let x_bn =
                BigNum::from_slice(&xb).map_err(|_| CryptoErr::data_err("Invalid EC JWK x."))?;
            let y_bn =
                BigNum::from_slice(&yb).map_err(|_| CryptoErr::data_err("Invalid EC JWK y."))?;
            if is_priv {
                let db = b64u_decode(jwk_str(&jwk, "d")?)?;
                let d_bn = BigNum::from_slice(&db)
                    .map_err(|_| CryptoErr::data_err("Invalid EC JWK d."))?;
                let pub_ec = EcKey::from_public_key_affine_coordinates(&group, &x_bn, &y_bn)
                    .map_err(|_| CryptoErr::data_err("Invalid EC JWK public point."))?;
                let priv_ec = EcKey::from_private_components(&group, &d_bn, pub_ec.public_key())
                    .map_err(|_| CryptoErr::data_err("Invalid EC JWK private key."))?;
                priv_ec
                    .check_key()
                    .map_err(|_| CryptoErr::data_err("EC JWK private key validation failed."))?;
                let pkey = PKey::from_ec_key(priv_ec)
                    .map_err(|e| CryptoErr::op_err(format!("EC PKey failed: {e}")))?;
                let der = pkey
                    .private_key_to_der_pkcs8()
                    .map_err(|e| CryptoErr::op_err(format!("EC PKCS#8 failed: {e}")))?;
                Ok(CryptoKeyState {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::Ec {
                        name,
                        named_curve: curve,
                    },
                    usages,
                    material: KeyMaterial::EcPrivateDer(der),
                })
            } else {
                let pub_ec = EcKey::from_public_key_affine_coordinates(&group, &x_bn, &y_bn)
                    .map_err(|_| CryptoErr::data_err("Invalid EC JWK public point."))?;
                pub_ec
                    .check_key()
                    .map_err(|_| CryptoErr::data_err("EC JWK public key validation failed."))?;
                let pkey = PKey::from_ec_key(pub_ec)
                    .map_err(|e| CryptoErr::op_err(format!("EC PKey failed: {e}")))?;
                let der = pkey
                    .public_key_to_der()
                    .map_err(|e| CryptoErr::op_err(format!("EC SPKI failed: {e}")))?;
                Ok(CryptoKeyState {
                    key_type: KeyType::Public,
                    extractable,
                    algorithm: KeyAlgorithm::Ec {
                        name,
                        named_curve: curve,
                    },
                    usages,
                    material: KeyMaterial::EcPublicDer { curve, der },
                })
            }
        }
        _ => Err(CryptoErr::not_supported(format!(
            "{name} does not support '{format}' import."
        ))),
    }
}

fn import_ed25519(
    scope: &mut v8::PinScope,
    format: &str,
    data: ImportData,
    extractable: bool,
    usages_val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    match (format, data) {
        ("raw", ImportData::Bytes(raw)) => {
            let usages = parse_usages(scope, usages_val, &["verify"], true)?;
            let spki = ed25519_raw_to_spki(&raw)?;
            let pub_raw = ed25519_raw_from_spki(&spki)?;
            Ok(CryptoKeyState {
                key_type: KeyType::Public,
                extractable,
                algorithm: KeyAlgorithm::Ed25519,
                usages,
                material: KeyMaterial::Ed25519PublicRaw(pub_raw),
            })
        }
        ("spki", ImportData::Bytes(der)) => {
            let usages = parse_usages(scope, usages_val, &["verify"], true)?;
            let pub_raw = ed25519_raw_from_spki(&der)?;
            Ok(CryptoKeyState {
                key_type: KeyType::Public,
                extractable,
                algorithm: KeyAlgorithm::Ed25519,
                usages,
                material: KeyMaterial::Ed25519PublicRaw(pub_raw),
            })
        }
        ("pkcs8", ImportData::Bytes(der)) => {
            let usages = parse_usages(scope, usages_val, &["sign"], false)?;
            let seed = ed25519_seed_from_pkcs8(&der)?;
            Ok(CryptoKeyState {
                key_type: KeyType::Private,
                extractable,
                algorithm: KeyAlgorithm::Ed25519,
                usages,
                material: KeyMaterial::Ed25519PrivateSeed(seed),
            })
        }
        ("jwk", ImportData::Jwk(jwk)) => {
            if jwk_str(&jwk, "kty")? != "OKP" || jwk_str(&jwk, "crv")? != "Ed25519" {
                return Err(CryptoErr::data_err("Ed25519 JWK kty/crv mismatch."));
            }
            let x = b64u_decode(jwk_str(&jwk, "x")?)?;
            if let Some(d_str) = jwk.get("d").and_then(Value::as_str) {
                let usages = parse_usages(scope, usages_val, &["sign"], false)?;
                validate_jwk_meta(&jwk, extractable, &usages, "sig", &["EdDSA", "Ed25519"])?;
                let seed = b64u_decode(d_str)?;
                let derived_pub = ed25519_pub_from_seed(&seed)?;
                if derived_pub != x {
                    return Err(CryptoErr::data_err("Ed25519 JWK x does not match d."));
                }
                Ok(CryptoKeyState {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::Ed25519,
                    usages,
                    material: KeyMaterial::Ed25519PrivateSeed(seed),
                })
            } else {
                let usages = parse_usages(scope, usages_val, &["verify"], true)?;
                validate_jwk_meta(&jwk, extractable, &usages, "sig", &["EdDSA", "Ed25519"])?;
                let spki = ed25519_raw_to_spki(&x)?;
                let pub_raw = ed25519_raw_from_spki(&spki)?;
                Ok(CryptoKeyState {
                    key_type: KeyType::Public,
                    extractable,
                    algorithm: KeyAlgorithm::Ed25519,
                    usages,
                    material: KeyMaterial::Ed25519PublicRaw(pub_raw),
                })
            }
        }
        _ => Err(CryptoErr::not_supported(format!(
            "Ed25519 does not support '{format}' import."
        ))),
    }
}

fn import_rsa(
    scope: &mut v8::PinScope,
    name: &'static str,
    format: &str,
    data: ImportData,
    alg_obj: Option<v8::Local<v8::Object>>,
    extractable: bool,
    usages_val: v8::Local<v8::Value>,
) -> Result<CryptoKeyState, CryptoErr> {
    let obj = alg_obj.ok_or_else(|| CryptoErr::type_err(format!("{name} requires hash.")))?;
    let hash = extract_hash_prop(scope, obj)?;
    let (pub_allowed, priv_allowed): (&[&str], &[&str]) = if name == "RSA-OAEP" {
        (&["encrypt", "wrapKey"], &["decrypt", "unwrapKey"])
    } else {
        (&["verify"], &["sign"])
    };
    match (format, data) {
        ("spki", ImportData::Bytes(der)) => {
            let usages = parse_usages(scope, usages_val, pub_allowed, true)?;
            let pkey = PKey::public_key_from_der(&der)
                .map_err(|_| CryptoErr::data_err("Invalid RSA SPKI DER."))?;
            if pkey.id() != Id::RSA {
                return Err(CryptoErr::data_err("SPKI is not an RSA key."));
            }
            let (modulus_length, public_exponent) = rsa_meta_from_pkey(&pkey)?;
            let canon = pkey
                .public_key_to_der()
                .map_err(|e| CryptoErr::op_err(format!("RSA SPKI normalize failed: {e}")))?;
            Ok(CryptoKeyState {
                key_type: KeyType::Public,
                extractable,
                algorithm: KeyAlgorithm::Rsa {
                    name,
                    modulus_length,
                    public_exponent,
                    hash,
                },
                usages,
                material: KeyMaterial::RsaPublicDer(canon),
            })
        }
        ("pkcs8", ImportData::Bytes(der)) => {
            let usages = parse_usages(scope, usages_val, priv_allowed, false)?;
            let pkey = PKey::private_key_from_pkcs8(&der)
                .map_err(|_| CryptoErr::data_err("Invalid RSA PKCS#8 DER."))?;
            if pkey.id() != Id::RSA {
                return Err(CryptoErr::data_err("PKCS#8 is not an RSA key."));
            }
            let (modulus_length, public_exponent) = rsa_meta_from_pkey(&pkey)?;
            let canon = pkey
                .private_key_to_der_pkcs8()
                .map_err(|e| CryptoErr::op_err(format!("RSA PKCS#8 normalize failed: {e}")))?;
            Ok(CryptoKeyState {
                key_type: KeyType::Private,
                extractable,
                algorithm: KeyAlgorithm::Rsa {
                    name,
                    modulus_length,
                    public_exponent,
                    hash,
                },
                usages,
                material: KeyMaterial::RsaPrivateDer(canon),
            })
        }
        ("jwk", ImportData::Jwk(jwk)) => {
            if jwk_str(&jwk, "kty")? != "RSA" {
                return Err(CryptoErr::data_err("RSA JWK must have kty='RSA'."));
            }
            let is_priv = jwk.get("d").and_then(Value::as_str).is_some();
            let usages = if is_priv {
                parse_usages(scope, usages_val, priv_allowed, false)?
            } else {
                parse_usages(scope, usages_val, pub_allowed, true)?
            };
            let exp_use = if name == "RSA-OAEP" { "enc" } else { "sig" };
            validate_jwk_meta(
                &jwk,
                extractable,
                &usages,
                exp_use,
                &[rsa_jwk_alg(name, hash)],
            )?;
            let n_bn = BigNum::from_slice(&b64u_decode(jwk_str(&jwk, "n")?)?)
                .map_err(|_| CryptoErr::data_err("Invalid RSA JWK n."))?;
            let e_bn = BigNum::from_slice(&b64u_decode(jwk_str(&jwk, "e")?)?)
                .map_err(|_| CryptoErr::data_err("Invalid RSA JWK e."))?;
            if is_priv {
                let d_bn = BigNum::from_slice(&b64u_decode(jwk_str(&jwk, "d")?)?)
                    .map_err(|_| CryptoErr::data_err("Invalid RSA JWK d."))?;
                let mut builder = RsaPrivateKeyBuilder::new(n_bn, e_bn, d_bn)
                    .map_err(|_| CryptoErr::data_err("Invalid RSA JWK private components."))?;
                if let (Some(ps), Some(qs)) = (
                    jwk.get("p").and_then(Value::as_str),
                    jwk.get("q").and_then(Value::as_str),
                ) {
                    let p_bn = BigNum::from_slice(&b64u_decode(ps)?)
                        .map_err(|_| CryptoErr::data_err("Invalid RSA JWK p."))?;
                    let q_bn = BigNum::from_slice(&b64u_decode(qs)?)
                        .map_err(|_| CryptoErr::data_err("Invalid RSA JWK q."))?;
                    builder = builder
                        .set_factors(p_bn, q_bn)
                        .map_err(|_| CryptoErr::data_err("Invalid RSA JWK p/q."))?;
                }
                if let (Some(dps), Some(dqs), Some(qis)) = (
                    jwk.get("dp").and_then(Value::as_str),
                    jwk.get("dq").and_then(Value::as_str),
                    jwk.get("qi").and_then(Value::as_str),
                ) {
                    let dp_bn = BigNum::from_slice(&b64u_decode(dps)?)
                        .map_err(|_| CryptoErr::data_err("Invalid RSA JWK dp."))?;
                    let dq_bn = BigNum::from_slice(&b64u_decode(dqs)?)
                        .map_err(|_| CryptoErr::data_err("Invalid RSA JWK dq."))?;
                    let qi_bn = BigNum::from_slice(&b64u_decode(qis)?)
                        .map_err(|_| CryptoErr::data_err("Invalid RSA JWK qi."))?;
                    builder = builder
                        .set_crt_params(dp_bn, dq_bn, qi_bn)
                        .map_err(|_| CryptoErr::data_err("Invalid RSA JWK CRT params."))?;
                }
                let rsa = builder.build();
                let pkey = PKey::from_rsa(rsa)
                    .map_err(|e| CryptoErr::op_err(format!("RSA PKey failed: {e}")))?;
                let (modulus_length, public_exponent) = rsa_meta_from_pkey(&pkey)?;
                let der = pkey
                    .private_key_to_der_pkcs8()
                    .map_err(|e| CryptoErr::op_err(format!("RSA PKCS#8 failed: {e}")))?;
                Ok(CryptoKeyState {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::Rsa {
                        name,
                        modulus_length,
                        public_exponent,
                        hash,
                    },
                    usages,
                    material: KeyMaterial::RsaPrivateDer(der),
                })
            } else {
                let rsa = Rsa::from_public_components(n_bn, e_bn)
                    .map_err(|_| CryptoErr::data_err("Invalid RSA JWK public components."))?;
                let pkey = PKey::from_rsa(rsa)
                    .map_err(|e| CryptoErr::op_err(format!("RSA PKey failed: {e}")))?;
                let (modulus_length, public_exponent) = rsa_meta_from_pkey(&pkey)?;
                let der = pkey
                    .public_key_to_der()
                    .map_err(|e| CryptoErr::op_err(format!("RSA SPKI failed: {e}")))?;
                Ok(CryptoKeyState {
                    key_type: KeyType::Public,
                    extractable,
                    algorithm: KeyAlgorithm::Rsa {
                        name,
                        modulus_length,
                        public_exponent,
                        hash,
                    },
                    usages,
                    material: KeyMaterial::RsaPublicDer(der),
                })
            }
        }
        _ => Err(CryptoErr::not_supported(format!(
            "{name} does not support '{format}' import."
        ))),
    }
}
