//! Key derivation (`PBKDF2`, `HKDF`), JWK encoding/validation helpers, and
//! `exportKey` (`raw`, `pkcs8`, `spki`, `jwk`) for native V8 WebCrypto.

use super::asymmetric::{ed25519_pub_from_seed, ed25519_raw_to_spki, ed25519_seed_to_pkcs8};
use super::key::{CryptoKeyState, KeyAlgorithm, KeyMaterial};
use super::symmetric::hmac_sign;
use super::{CryptoErr, HashAlg, MAX_DERIVE_OR_KEY_BITS, NamedCurve};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use boring2::bn::{BigNum, BigNumContext};
use boring2::ec::PointConversionForm;
use boring2::pkcs5::pbkdf2_hmac;
use boring2::pkey::PKey;
use deno_core::v8;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// PBKDF2 & HKDF
// ---------------------------------------------------------------------------

/// Some seconds of work, and many times what password managers use. This runs on
/// the thread of the page, and nothing can end it.
const MAX_PBKDF2_ROUNDS: usize = 10_000_000;

pub(super) fn pbkdf2_derive_bits(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    hash: HashAlg,
    bit_len: usize,
) -> Result<Vec<u8>, CryptoErr> {
    if iterations == 0 {
        return Err(CryptoErr::op_err(
            "PBKDF2 iterations must be greater than 0.",
        ));
    }
    if bit_len == 0 || !bit_len.is_multiple_of(8) {
        return Err(CryptoErr::op_err(
            "PBKDF2 length must be a positive multiple of 8 bits.",
        ));
    }
    if bit_len > MAX_DERIVE_OR_KEY_BITS {
        return Err(CryptoErr::op_err(format!(
            "PBKDF2 length ({bit_len} bits) exceeds maximum ({MAX_DERIVE_OR_KEY_BITS} bits)."
        )));
    }
    let mut out = vec![0u8; bit_len / 8];
    let iterations = iterations as usize;
    let digest = hash.to_boring_md();
    let rounds = iterations.saturating_mul(out.len().div_ceil(digest.size()));
    if rounds > MAX_PBKDF2_ROUNDS {
        return Err(CryptoErr::op_err(format!(
            "PBKDF2 with {iterations} iterations takes too long."
        )));
    }
    pbkdf2_hmac(password, salt, iterations, digest, &mut out)
        .map_err(|e| CryptoErr::op_err(format!("PBKDF2 derive failed: {e}")))?;
    Ok(out)
}

pub(super) fn hkdf_derive_bits(
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    hash: HashAlg,
    bit_len: usize,
) -> Result<Vec<u8>, CryptoErr> {
    if !bit_len.is_multiple_of(8) {
        return Err(CryptoErr::op_err(
            "HKDF length must be a multiple of 8 bits.",
        ));
    }
    let byte_len = bit_len / 8;
    let h_len = hash.byte_len();
    if byte_len > 255 * h_len {
        return Err(CryptoErr::op_err(
            "HKDF requested output exceeds 255 * HashLen bytes.",
        ));
    }
    if byte_len == 0 {
        return Ok(Vec::new());
    }
    let zero_salt = vec![0u8; h_len];
    let effective_salt = if salt.is_empty() { &zero_salt } else { salt };
    let prk = hmac_sign(hash, effective_salt, ikm)?;

    let n = byte_len.div_ceil(h_len);
    let mut okm = Vec::with_capacity(n * h_len);
    let mut prev = Vec::new();
    for i in 1..=n {
        let mut msg = Vec::with_capacity(prev.len() + info.len() + 1);
        msg.extend_from_slice(&prev);
        msg.extend_from_slice(info);
        msg.push(i as u8);
        prev = hmac_sign(hash, &prk, &msg)?;
        okm.extend_from_slice(&prev);
    }
    okm.truncate(byte_len);
    Ok(okm)
}

// ---------------------------------------------------------------------------
// JWK helpers (shared with `import_key.rs`)
// ---------------------------------------------------------------------------

pub(super) fn b64u_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn b64u_decode(raw: &str) -> Result<Vec<u8>, CryptoErr> {
    URL_SAFE_NO_PAD
        .decode(raw.as_bytes())
        .map_err(|_| CryptoErr::data_err("Invalid base64url field in JWK."))
}

pub(super) fn jwk_str<'a>(jwk: &'a Value, field: &str) -> Result<&'a str, CryptoErr> {
    jwk.get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| CryptoErr::data_err(format!("JWK missing required string field '{field}'.")))
}

pub(super) fn validate_jwk_meta(
    jwk: &Value,
    extractable: bool,
    usages: &[String],
    expected_use: &str,
    expected_algs: &[&str],
) -> Result<(), CryptoErr> {
    if let Some(ext) = jwk.get("ext").and_then(Value::as_bool)
        && !ext
        && extractable
    {
        return Err(CryptoErr::data_err(
            "JWK has ext=false and cannot be imported as extractable.",
        ));
    }
    if let Some(use_val) = jwk.get("use") {
        let Some(use_str) = use_val.as_str() else {
            return Err(CryptoErr::data_err("JWK 'use' field must be a string."));
        };
        if !usages.is_empty() && use_str != expected_use {
            return Err(CryptoErr::data_err(format!(
                "JWK 'use' ('{use_str}') is incompatible with expected '{expected_use}'."
            )));
        }
    }
    if !expected_algs.is_empty()
        && let Some(alg_val) = jwk.get("alg")
    {
        let Some(alg_str) = alg_val.as_str() else {
            return Err(CryptoErr::data_err("JWK 'alg' field must be a string."));
        };
        if !expected_algs.contains(&alg_str) {
            return Err(CryptoErr::data_err(format!(
                "JWK 'alg' ('{alg_str}') does not match target WebCrypto algorithm."
            )));
        }
    }
    if let Some(ops) = jwk.get("key_ops").and_then(Value::as_array) {
        for u in usages {
            if !ops.iter().any(|v| v.as_str() == Some(u.as_str())) {
                return Err(CryptoErr::data_err(format!(
                    "JWK key_ops does not permit requested usage '{u}'."
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn aes_jwk_alg(name: &str, bit_len: u32) -> Option<&'static str> {
    match (name, bit_len) {
        ("AES-GCM", 128) => Some("A128GCM"),
        ("AES-GCM", 192) => Some("A192GCM"),
        ("AES-GCM", 256) => Some("A256GCM"),
        ("AES-CBC", 128) => Some("A128CBC"),
        ("AES-CBC", 192) => Some("A192CBC"),
        ("AES-CBC", 256) => Some("A256CBC"),
        ("AES-CTR", 128) => Some("A128CTR"),
        ("AES-CTR", 192) => Some("A192CTR"),
        ("AES-CTR", 256) => Some("A256CTR"),
        ("AES-KW", 128) => Some("A128KW"),
        ("AES-KW", 192) => Some("A192KW"),
        ("AES-KW", 256) => Some("A256KW"),
        _ => None,
    }
}

pub(super) fn hmac_jwk_alg(hash: HashAlg) -> &'static str {
    match hash {
        HashAlg::Sha1 => "HS1",
        HashAlg::Sha256 => "HS256",
        HashAlg::Sha384 => "HS384",
        HashAlg::Sha512 => "HS512",
    }
}

pub(super) fn rsa_jwk_alg(name: &str, hash: HashAlg) -> &'static str {
    match (name, hash) {
        ("RSASSA-PKCS1-v1_5", HashAlg::Sha1) => "RS1",
        ("RSASSA-PKCS1-v1_5", HashAlg::Sha256) => "RS256",
        ("RSASSA-PKCS1-v1_5", HashAlg::Sha384) => "RS384",
        ("RSASSA-PKCS1-v1_5", HashAlg::Sha512) => "RS512",
        ("RSA-PSS", HashAlg::Sha1) => "PS1",
        ("RSA-PSS", HashAlg::Sha256) => "PS256",
        ("RSA-PSS", HashAlg::Sha384) => "PS384",
        ("RSA-PSS", HashAlg::Sha512) => "PS512",
        ("RSA-OAEP", HashAlg::Sha1) => "RSA-OAEP",
        ("RSA-OAEP", HashAlg::Sha256) => "RSA-OAEP-256",
        ("RSA-OAEP", HashAlg::Sha384) => "RSA-OAEP-384",
        ("RSA-OAEP", HashAlg::Sha512) => "RSA-OAEP-512",
        _ => "RS256",
    }
}

pub(super) fn js_val_to_jwk(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<Value, CryptoErr> {
    let Some(s) = v8::json::stringify(scope, val) else {
        return Err(CryptoErr::data_err("Failed to serialize JWK object."));
    };
    let text = s.to_rust_string_lossy(scope);
    let parsed: Value =
        serde_json::from_str(&text).map_err(|_| CryptoErr::data_err("Invalid JWK JSON."))?;
    if !parsed.is_object() {
        return Err(CryptoErr::data_err("JWK must be a JSON object."));
    }
    Ok(parsed)
}

pub(super) fn jwk_to_js_val<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    jwk: &Value,
) -> Result<v8::Local<'s, v8::Value>, CryptoErr> {
    let text = serde_json::to_string(jwk)
        .map_err(|_| CryptoErr::op_err("Failed to serialize exported JWK."))?;
    let Some(s) = v8::String::new(scope, &text) else {
        return Err(CryptoErr::op_err("Failed to allocate JWK string."));
    };
    v8::json::parse(scope, s).ok_or_else(|| CryptoErr::op_err("Failed to parse exported JWK."))
}

// ---------------------------------------------------------------------------
// Export Key (`raw`, `pkcs8`, `spki`, `jwk`)
// ---------------------------------------------------------------------------

pub(super) enum ExportResult {
    Bytes(Vec<u8>),
    Jwk(Value),
}

pub(super) fn export_key_material(
    format: &str,
    key: &CryptoKeyState,
) -> Result<ExportResult, CryptoErr> {
    if !key.extractable {
        return Err(CryptoErr::invalid_access("CryptoKey is not extractable."));
    }
    match format {
        "raw" => export_raw(key).map(ExportResult::Bytes),
        "pkcs8" => export_pkcs8(key).map(ExportResult::Bytes),
        "spki" => export_spki(key).map(ExportResult::Bytes),
        "jwk" => export_jwk(key).map(ExportResult::Jwk),
        _ => Err(CryptoErr::not_supported(format!(
            "Unsupported exportKey format '{format}'."
        ))),
    }
}

fn export_raw(key: &CryptoKeyState) -> Result<Vec<u8>, CryptoErr> {
    match &key.material {
        KeyMaterial::Raw(bytes) => Ok(bytes.clone()),
        KeyMaterial::Ed25519PublicRaw(raw) => Ok(raw.clone()),
        KeyMaterial::EcPublicDer { der, .. } => {
            let pkey = PKey::public_key_from_der(der)
                .map_err(|e| CryptoErr::op_err(format!("EC key export failed: {e}")))?;
            let ec = pkey
                .ec_key()
                .map_err(|e| CryptoErr::op_err(format!("EC key extract failed: {e}")))?;
            let mut ctx = BigNumContext::new()
                .map_err(|e| CryptoErr::op_err(format!("BigNumContext failed: {e}")))?;
            ec.public_key()
                .to_bytes(ec.group(), PointConversionForm::UNCOMPRESSED, &mut ctx)
                .map_err(|e| CryptoErr::op_err(format!("EC raw point export failed: {e}")))
        }
        _ => Err(CryptoErr::invalid_access(
            "Key type/algorithm does not support 'raw' export.",
        )),
    }
}

fn export_pkcs8(key: &CryptoKeyState) -> Result<Vec<u8>, CryptoErr> {
    match &key.material {
        KeyMaterial::EcPrivateDer(der) | KeyMaterial::RsaPrivateDer(der) => Ok(der.clone()),
        KeyMaterial::Ed25519PrivateSeed(seed) => ed25519_seed_to_pkcs8(seed),
        _ => Err(CryptoErr::invalid_access(
            "Key is not a private key supporting 'pkcs8' export.",
        )),
    }
}

fn export_spki(key: &CryptoKeyState) -> Result<Vec<u8>, CryptoErr> {
    match &key.material {
        KeyMaterial::EcPublicDer { der, .. } | KeyMaterial::RsaPublicDer(der) => Ok(der.clone()),
        KeyMaterial::Ed25519PublicRaw(raw) => ed25519_raw_to_spki(raw),
        _ => Err(CryptoErr::invalid_access(
            "Key is not a public key supporting 'spki' export.",
        )),
    }
}

fn export_jwk(key: &CryptoKeyState) -> Result<Value, CryptoErr> {
    let ops = key.usages.clone();
    match (&key.algorithm, &key.material) {
        (KeyAlgorithm::Aes { name, length }, KeyMaterial::Raw(raw)) => {
            let alg = aes_jwk_alg(name, *length)
                .ok_or_else(|| CryptoErr::not_supported("Unsupported AES JWK algorithm."))?;
            Ok(json!({
                "kty": "oct",
                "k": b64u_encode(raw),
                "alg": alg,
                "ext": key.extractable,
                "key_ops": ops,
            }))
        }
        (KeyAlgorithm::Hmac { hash, .. }, KeyMaterial::Raw(raw)) => Ok(json!({
            "kty": "oct",
            "k": b64u_encode(raw),
            "alg": hmac_jwk_alg(*hash),
            "ext": key.extractable,
            "key_ops": ops,
        })),
        (KeyAlgorithm::Ec { named_curve, .. }, KeyMaterial::EcPublicDer { der, .. }) => {
            let pkey = PKey::public_key_from_der(der)
                .map_err(|e| CryptoErr::op_err(format!("EC JWK export failed: {e}")))?;
            let ec = pkey
                .ec_key()
                .map_err(|e| CryptoErr::op_err(format!("EC extract failed: {e}")))?;
            let (x, y) = ec_xy_coords(&ec, *named_curve)?;
            Ok(json!({
                "kty": "EC",
                "crv": named_curve.as_str(),
                "x": b64u_encode(&x),
                "y": b64u_encode(&y),
                "ext": key.extractable,
                "key_ops": ops,
            }))
        }
        (KeyAlgorithm::Ec { named_curve, .. }, KeyMaterial::EcPrivateDer(der)) => {
            let pkey = PKey::private_key_from_pkcs8(der)
                .map_err(|e| CryptoErr::op_err(format!("EC JWK export failed: {e}")))?;
            let ec = pkey
                .ec_key()
                .map_err(|e| CryptoErr::op_err(format!("EC extract failed: {e}")))?;
            let (x, y) = ec_xy_coords(&ec, *named_curve)?;
            let d = ec
                .private_key()
                .to_vec_padded(named_curve.coord_len())
                .map_err(|e| CryptoErr::op_err(format!("EC d export failed: {e}")))?;
            Ok(json!({
                "kty": "EC",
                "crv": named_curve.as_str(),
                "x": b64u_encode(&x),
                "y": b64u_encode(&y),
                "d": b64u_encode(&d),
                "ext": key.extractable,
                "key_ops": ops,
            }))
        }
        (KeyAlgorithm::Ed25519, KeyMaterial::Ed25519PublicRaw(raw)) => Ok(json!({
            "kty": "OKP",
            "crv": "Ed25519",
            "x": b64u_encode(raw),
            "ext": key.extractable,
            "key_ops": ops,
        })),
        (KeyAlgorithm::Ed25519, KeyMaterial::Ed25519PrivateSeed(seed)) => {
            let pub_raw = ed25519_pub_from_seed(seed)?;
            Ok(json!({
                "kty": "OKP",
                "crv": "Ed25519",
                "x": b64u_encode(&pub_raw),
                "d": b64u_encode(seed),
                "ext": key.extractable,
                "key_ops": ops,
            }))
        }
        (KeyAlgorithm::Rsa { name, hash, .. }, KeyMaterial::RsaPublicDer(der)) => {
            let pkey = PKey::public_key_from_der(der)
                .map_err(|e| CryptoErr::op_err(format!("RSA JWK export failed: {e}")))?;
            let rsa = pkey
                .rsa()
                .map_err(|e| CryptoErr::op_err(format!("RSA extract failed: {e}")))?;
            Ok(json!({
                "kty": "RSA",
                "alg": rsa_jwk_alg(name, *hash),
                "n": b64u_encode(&rsa.n().to_vec()),
                "e": b64u_encode(&rsa.e().to_vec()),
                "ext": key.extractable,
                "key_ops": ops,
            }))
        }
        (KeyAlgorithm::Rsa { name, hash, .. }, KeyMaterial::RsaPrivateDer(der)) => {
            let pkey = PKey::private_key_from_pkcs8(der)
                .map_err(|e| CryptoErr::op_err(format!("RSA JWK export failed: {e}")))?;
            let rsa = pkey
                .rsa()
                .map_err(|e| CryptoErr::op_err(format!("RSA extract failed: {e}")))?;
            let mut obj = json!({
                "kty": "RSA",
                "alg": rsa_jwk_alg(name, *hash),
                "n": b64u_encode(&rsa.n().to_vec()),
                "e": b64u_encode(&rsa.e().to_vec()),
                "d": b64u_encode(&rsa.d().to_vec()),
                "ext": key.extractable,
                "key_ops": ops,
            });
            if let (Some(p), Some(q), Some(dp), Some(dq), Some(qi)) =
                (rsa.p(), rsa.q(), rsa.dmp1(), rsa.dmq1(), rsa.iqmp())
                && let Some(m) = obj.as_object_mut()
            {
                m.insert("p".into(), json!(b64u_encode(&p.to_vec())));
                m.insert("q".into(), json!(b64u_encode(&q.to_vec())));
                m.insert("dp".into(), json!(b64u_encode(&dp.to_vec())));
                m.insert("dq".into(), json!(b64u_encode(&dq.to_vec())));
                m.insert("qi".into(), json!(b64u_encode(&qi.to_vec())));
            }
            Ok(obj)
        }
        _ => Err(CryptoErr::not_supported(
            "Algorithm does not support JWK export.",
        )),
    }
}

fn ec_xy_coords<T>(
    ec: &boring2::ec::EcKeyRef<T>,
    curve: NamedCurve,
) -> Result<(Vec<u8>, Vec<u8>), CryptoErr>
where
    T: boring2::pkey::HasPublic,
{
    let mut ctx = BigNumContext::new()
        .map_err(|e| CryptoErr::op_err(format!("BigNumContext failed: {e}")))?;
    let mut x = BigNum::new().map_err(|e| CryptoErr::op_err(format!("BigNum failed: {e}")))?;
    let mut y = BigNum::new().map_err(|e| CryptoErr::op_err(format!("BigNum failed: {e}")))?;
    ec.public_key()
        .affine_coordinates_gfp(ec.group(), &mut x, &mut y, &mut ctx)
        .map_err(|e| CryptoErr::op_err(format!("EC affine coords failed: {e}")))?;
    let n = curve.coord_len();
    let xb = x
        .to_vec_padded(n)
        .map_err(|e| CryptoErr::op_err(format!("EC x pad failed: {e}")))?;
    let yb = y
        .to_vec_padded(n)
        .map_err(|e| CryptoErr::op_err(format!("EC y pad failed: {e}")))?;
    Ok((xb, yb))
}
