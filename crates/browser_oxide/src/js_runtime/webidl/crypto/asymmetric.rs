//! Asymmetric W3C WebCrypto primitives backed by BoringSSL (`boring2`):
//! - `ECDSA` (`P-256`, `P-384`, `P-521`, IEEE P1363 `r || s` signatures)
//! - `ECDH` (`P-256`, `P-384`, `P-521`)
//! - `Ed25519` (RFC 8410 DER + BoringSSL `EVP_PKEY_ED25519`, zero `unsafe`)
//! - `RSASSA-PKCS1-v1_5`, `RSA-PSS`, and `RSA-OAEP` (RFC 8017 EME-OAEP + MGF1)

use super::symmetric::compute_digest;
use super::{fill_csprng, CryptoErr, HashAlg, NamedCurve};
use boring2::bn::BigNum;
use boring2::derive::Deriver;
use boring2::ec::{EcGroup, EcKey};
use boring2::ecdsa::EcdsaSig;
use boring2::pkey::{Id, PKey, Private, Public};
use boring2::rsa::{Padding, Rsa};
use boring2::sign::{RsaPssSaltlen, Signer, Verifier};

/// RFC 8410 Ed25519 PKCS#8 v1 DER prefix (16 bytes preceding the 32-byte seed).
pub(super) const ED25519_PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// RFC 8410 Ed25519 SPKI DER prefix (12 bytes preceding the 32-byte public key).
pub(super) const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

// ---------------------------------------------------------------------------
// ECDSA & ECDH (P-256 / P-384 / P-521)
// ---------------------------------------------------------------------------

pub(super) fn generate_ec_keypair(curve: NamedCurve) -> Result<(Vec<u8>, Vec<u8>), CryptoErr> {
    let group = EcGroup::from_curve_name(curve.nid())
        .map_err(|e| CryptoErr::op_err(format!("EC group init failed: {e}")))?;
    let ec_priv =
        EcKey::generate(&group).map_err(|e| CryptoErr::op_err(format!("EC keygen failed: {e}")))?;
    let pkey = PKey::from_ec_key(ec_priv)
        .map_err(|e| CryptoErr::op_err(format!("EC PKey wrap failed: {e}")))?;
    let priv_der = pkey
        .private_key_to_der_pkcs8()
        .map_err(|e| CryptoErr::op_err(format!("EC PKCS8 export failed: {e}")))?;
    let pub_der = pkey
        .public_key_to_der()
        .map_err(|e| CryptoErr::op_err(format!("EC SPKI export failed: {e}")))?;
    Ok((priv_der, pub_der))
}

pub(super) fn ecdsa_sign(
    curve: NamedCurve,
    priv_der: &[u8],
    hash: HashAlg,
    data: &[u8],
) -> Result<Vec<u8>, CryptoErr> {
    let pkey = PKey::private_key_from_pkcs8(priv_der)
        .map_err(|e| CryptoErr::op_err(format!("ECDSA private key load failed: {e}")))?;
    let ec = pkey
        .ec_key()
        .map_err(|e| CryptoErr::op_err(format!("ECDSA key extract failed: {e}")))?;
    let digest = compute_digest(hash, data);
    let sig = EcdsaSig::sign(&digest, &ec)
        .map_err(|e| CryptoErr::op_err(format!("ECDSA sign failed: {e}")))?;
    let n = curve.coord_len();
    let r = sig
        .r()
        .to_vec_padded(n)
        .map_err(|e| CryptoErr::op_err(format!("ECDSA r pad failed: {e}")))?;
    let s = sig
        .s()
        .to_vec_padded(n)
        .map_err(|e| CryptoErr::op_err(format!("ECDSA s pad failed: {e}")))?;
    let mut out = Vec::with_capacity(2 * n);
    out.extend_from_slice(&r);
    out.extend_from_slice(&s);
    Ok(out)
}

pub(super) fn ecdsa_verify(
    curve: NamedCurve,
    pub_der: &[u8],
    hash: HashAlg,
    signature: &[u8],
    data: &[u8],
) -> Result<bool, CryptoErr> {
    let n = curve.coord_len();
    if signature.len() != 2 * n {
        return Ok(false);
    }
    let pkey = PKey::public_key_from_der(pub_der)
        .map_err(|e| CryptoErr::op_err(format!("ECDSA public key load failed: {e}")))?;
    let ec = pkey
        .ec_key()
        .map_err(|e| CryptoErr::op_err(format!("ECDSA key extract failed: {e}")))?;
    let Ok(r) = BigNum::from_slice(&signature[..n]) else {
        return Ok(false);
    };
    let Ok(s) = BigNum::from_slice(&signature[n..]) else {
        return Ok(false);
    };
    let Ok(sig) = EcdsaSig::from_private_components(r, s) else {
        return Ok(false);
    };
    let digest = compute_digest(hash, data);
    Ok(sig.verify(&digest, &ec).unwrap_or(false))
}

pub(super) fn ecdh_derive_bits(
    curve: NamedCurve,
    priv_der: &[u8],
    peer_pub_der: &[u8],
    bit_len_opt: Option<usize>,
) -> Result<Vec<u8>, CryptoErr> {
    let priv_pkey = PKey::private_key_from_pkcs8(priv_der)
        .map_err(|e| CryptoErr::op_err(format!("ECDH private key load failed: {e}")))?;
    let pub_pkey = PKey::public_key_from_der(peer_pub_der)
        .map_err(|e| CryptoErr::op_err(format!("ECDH peer public key load failed: {e}")))?;
    let mut deriver = Deriver::new(&priv_pkey)
        .map_err(|e| CryptoErr::op_err(format!("ECDH deriver init failed: {e}")))?;
    deriver
        .set_peer(&pub_pkey)
        .map_err(|e| CryptoErr::op_err(format!("ECDH peer key mismatch: {e}")))?;
    let secret = deriver
        .derive_to_vec()
        .map_err(|e| CryptoErr::op_err(format!("ECDH derive failed: {e}")))?;
    let max_bits = secret.len() * 8;
    let _ = curve;
    let Some(bits) = bit_len_opt else {
        return Ok(secret);
    };
    if bits > max_bits {
        return Err(CryptoErr::op_err(format!(
            "ECDH requested {bits} bits exceeds shared secret length ({max_bits} bits)."
        )));
    }
    if bits == 0 {
        return Ok(Vec::new());
    }
    let byte_len = bits.div_ceil(8);
    let mut out = secret[..byte_len].to_vec();
    let rem = bits % 8;
    if rem != 0 {
        let mask = !((1u8 << (8 - rem)) - 1);
        if let Some(last) = out.last_mut() {
            *last &= mask;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Ed25519 (RFC 8410 DER + BoringSSL EVP_PKEY_ED25519)
// ---------------------------------------------------------------------------

pub(super) fn ed25519_seed_to_pkcs8(seed: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    if seed.len() != 32 {
        return Err(CryptoErr::data_err(
            "Ed25519 private seed must be 32 bytes.",
        ));
    }
    let mut der = Vec::with_capacity(48);
    der.extend_from_slice(&ED25519_PKCS8_PREFIX);
    der.extend_from_slice(seed);
    Ok(der)
}

pub(super) fn ed25519_raw_to_spki(raw_pub: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    if raw_pub.len() != 32 {
        return Err(CryptoErr::data_err("Ed25519 public key must be 32 bytes."));
    }
    let mut der = Vec::with_capacity(44);
    der.extend_from_slice(&ED25519_SPKI_PREFIX);
    der.extend_from_slice(raw_pub);
    Ok(der)
}

pub(super) fn ed25519_pub_from_seed(seed: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    let pkcs8 = ed25519_seed_to_pkcs8(seed)?;
    let pkey = PKey::private_key_from_pkcs8(&pkcs8)
        .map_err(|e| CryptoErr::op_err(format!("Ed25519 key load failed: {e}")))?;
    let spki = pkey
        .public_key_to_der()
        .map_err(|e| CryptoErr::op_err(format!("Ed25519 SPKI export failed: {e}")))?;
    ed25519_raw_from_spki(&spki)
}

pub(super) fn ed25519_raw_from_spki(spki: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    let pkey = PKey::public_key_from_der(spki)
        .map_err(|e| CryptoErr::data_err(format!("Invalid Ed25519 SPKI: {e}")))?;
    if pkey.id() != Id::ED25519 {
        return Err(CryptoErr::data_err("SPKI key is not Ed25519."));
    }
    let canon = pkey
        .public_key_to_der()
        .map_err(|e| CryptoErr::data_err(format!("Ed25519 SPKI normalize failed: {e}")))?;
    if canon.len() != 44 || !canon.starts_with(&ED25519_SPKI_PREFIX) {
        return Err(CryptoErr::data_err("Unexpected Ed25519 SPKI structure."));
    }
    Ok(canon[12..].to_vec())
}

pub(super) fn ed25519_seed_from_pkcs8(pkcs8: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    let pkey = PKey::private_key_from_pkcs8(pkcs8)
        .map_err(|e| CryptoErr::data_err(format!("Invalid Ed25519 PKCS#8: {e}")))?;
    if pkey.id() != Id::ED25519 {
        return Err(CryptoErr::data_err("PKCS#8 key is not Ed25519."));
    }
    let canon = pkey
        .private_key_to_der_pkcs8()
        .map_err(|e| CryptoErr::data_err(format!("Ed25519 PKCS#8 normalize failed: {e}")))?;
    if canon.len() != 48 || !canon.starts_with(&ED25519_PKCS8_PREFIX) {
        return Err(CryptoErr::data_err("Unexpected Ed25519 PKCS#8 structure."));
    }
    Ok(canon[16..].to_vec())
}

pub(super) fn generate_ed25519_keypair() -> Result<(Vec<u8>, Vec<u8>), CryptoErr> {
    let mut seed = vec![0u8; 32];
    fill_csprng(&mut seed);
    let pub_raw = ed25519_pub_from_seed(&seed)?;
    Ok((seed, pub_raw))
}

pub(super) fn ed25519_sign(seed: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    let pkcs8 = ed25519_seed_to_pkcs8(seed)?;
    let pkey = PKey::private_key_from_pkcs8(&pkcs8)
        .map_err(|e| CryptoErr::op_err(format!("Ed25519 load failed: {e}")))?;
    let mut signer = Signer::new_without_digest(&pkey)
        .map_err(|e| CryptoErr::op_err(format!("Ed25519 signer init failed: {e}")))?;
    signer
        .sign_oneshot_to_vec(data)
        .map_err(|e| CryptoErr::op_err(format!("Ed25519 sign failed: {e}")))
}

pub(super) fn ed25519_verify(
    pub_raw: &[u8],
    signature: &[u8],
    data: &[u8],
) -> Result<bool, CryptoErr> {
    if signature.len() != 64 {
        return Ok(false);
    }
    let spki = ed25519_raw_to_spki(pub_raw)?;
    let pkey = PKey::public_key_from_der(&spki)
        .map_err(|e| CryptoErr::op_err(format!("Ed25519 pub load failed: {e}")))?;
    let mut verifier = Verifier::new_without_digest(&pkey)
        .map_err(|e| CryptoErr::op_err(format!("Ed25519 verifier init failed: {e}")))?;
    Ok(verifier.verify_oneshot(signature, data).unwrap_or(false))
}

// ---------------------------------------------------------------------------
// RSA (RSASSA-PKCS1-v1_5, RSA-PSS, RSA-OAEP)
// ---------------------------------------------------------------------------

pub(super) fn rsa_meta_from_pkey<T>(pkey: &PKey<T>) -> Result<(u32, Vec<u8>), CryptoErr>
where
    T: boring2::pkey::HasPublic,
{
    let rsa = pkey
        .rsa()
        .map_err(|e| CryptoErr::data_err(format!("Expected RSA key: {e}")))?;
    let mod_bits = rsa.n().num_bits() as u32;
    let pub_exp = rsa.e().to_vec();
    Ok((mod_bits, pub_exp))
}

pub(super) struct GeneratedRsaKeypair {
    pub(super) priv_der: Vec<u8>,
    pub(super) pub_der: Vec<u8>,
    pub(super) public_exponent: Vec<u8>,
}

pub(super) fn generate_rsa_keypair(
    modulus_bits: u32,
    pub_exp_bytes: &[u8],
) -> Result<GeneratedRsaKeypair, CryptoErr> {
    if modulus_bits < 256 || !modulus_bits.is_multiple_of(8) || modulus_bits > 16384 {
        return Err(CryptoErr::op_err(format!(
            "Invalid RSA modulusLength: {modulus_bits}"
        )));
    }
    let trimmed = pub_exp_bytes
        .iter()
        .position(|&b| b != 0)
        .map(|i| &pub_exp_bytes[i..])
        .unwrap_or(&[]);
    if trimmed.is_empty() {
        return Err(CryptoErr::op_err("Invalid RSA publicExponent."));
    }
    let e_bn = BigNum::from_slice(trimmed)
        .map_err(|e| CryptoErr::op_err(format!("Invalid RSA publicExponent: {e}")))?;
    let rsa = Rsa::generate_with_e(modulus_bits, &e_bn)
        .map_err(|e| CryptoErr::op_err(format!("RSA keygen failed: {e}")))?;
    let public_exponent = rsa.e().to_vec();
    let pkey =
        PKey::from_rsa(rsa).map_err(|e| CryptoErr::op_err(format!("RSA PKey wrap failed: {e}")))?;
    let priv_der = pkey
        .private_key_to_der_pkcs8()
        .map_err(|e| CryptoErr::op_err(format!("RSA PKCS8 export failed: {e}")))?;
    let pub_der = pkey
        .public_key_to_der()
        .map_err(|e| CryptoErr::op_err(format!("RSA SPKI export failed: {e}")))?;
    Ok(GeneratedRsaKeypair {
        priv_der,
        pub_der,
        public_exponent,
    })
}

pub(super) fn rsa_pkcs1_sign(
    priv_der: &[u8],
    hash: HashAlg,
    data: &[u8],
) -> Result<Vec<u8>, CryptoErr> {
    let pkey: PKey<Private> = PKey::private_key_from_pkcs8(priv_der)
        .map_err(|e| CryptoErr::op_err(format!("RSA private key load failed: {e}")))?;
    let mut signer = Signer::new(hash.to_boring_md(), &pkey)
        .map_err(|e| CryptoErr::op_err(format!("RSASSA signer init failed: {e}")))?;
    signer
        .set_rsa_padding(Padding::PKCS1)
        .map_err(|e| CryptoErr::op_err(format!("RSASSA padding failed: {e}")))?;
    signer
        .update(data)
        .map_err(|e| CryptoErr::op_err(format!("RSASSA update failed: {e}")))?;
    signer
        .sign_to_vec()
        .map_err(|e| CryptoErr::op_err(format!("RSASSA sign failed: {e}")))
}

pub(super) fn rsa_pkcs1_verify(
    pub_der: &[u8],
    hash: HashAlg,
    signature: &[u8],
    data: &[u8],
) -> Result<bool, CryptoErr> {
    let pkey: PKey<Public> = PKey::public_key_from_der(pub_der)
        .map_err(|e| CryptoErr::op_err(format!("RSA public key load failed: {e}")))?;
    let mut verifier = Verifier::new(hash.to_boring_md(), &pkey)
        .map_err(|e| CryptoErr::op_err(format!("RSASSA verifier init failed: {e}")))?;
    verifier
        .set_rsa_padding(Padding::PKCS1)
        .map_err(|e| CryptoErr::op_err(format!("RSASSA padding failed: {e}")))?;
    verifier
        .update(data)
        .map_err(|e| CryptoErr::op_err(format!("RSASSA update failed: {e}")))?;
    Ok(verifier.verify(signature).unwrap_or(false))
}

/// Compute RFC 8017 §9.1 maximum valid RSA-PSS salt length (`emLen - hLen - 2`)
/// for `pkey` and `hash`. Enforcing `salt_len <= max_salt` also guarantees
/// `salt_len <= i32::MAX`, preventing negative BoringSSL sentinel sign-wrap
/// (`-1` DIGEST / `-2` AUTO / `-3` MAX).
fn rsa_pss_max_salt_len<T>(pkey: &PKey<T>, hash: HashAlg) -> Result<usize, CryptoErr>
where
    T: boring2::pkey::HasPublic,
{
    let rsa = pkey
        .rsa()
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS key extract failed: {e}")))?;
    let em_bits = (rsa.n().num_bits() as usize).saturating_sub(1);
    let em_len = em_bits.div_ceil(8);
    em_len
        .checked_sub(hash.byte_len() + 2)
        .ok_or_else(|| CryptoErr::op_err("RSA modulus is too small for RSA-PSS hash length."))
}

pub(super) fn rsa_pss_sign(
    priv_der: &[u8],
    hash: HashAlg,
    salt_len: u32,
    data: &[u8],
) -> Result<Vec<u8>, CryptoErr> {
    let pkey: PKey<Private> = PKey::private_key_from_pkcs8(priv_der)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS private key load failed: {e}")))?;
    let max_salt = rsa_pss_max_salt_len(&pkey, hash)?;
    if (salt_len as usize) > max_salt {
        return Err(CryptoErr::op_err(format!(
            "RSA-PSS saltLength ({salt_len}) exceeds maximum ({max_salt})."
        )));
    }
    let salt_i32 =
        i32::try_from(salt_len).map_err(|_| CryptoErr::op_err("RSA-PSS saltLength overflow."))?;
    let mut signer = Signer::new(hash.to_boring_md(), &pkey)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS signer init failed: {e}")))?;
    signer
        .set_rsa_padding(Padding::PKCS1_PSS)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS padding failed: {e}")))?;
    signer
        .set_rsa_mgf1_md(hash.to_boring_md())
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS MGF1 failed: {e}")))?;
    signer
        .set_rsa_pss_saltlen(RsaPssSaltlen::custom(salt_i32))
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS saltLength failed: {e}")))?;
    signer
        .update(data)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS update failed: {e}")))?;
    signer
        .sign_to_vec()
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS sign failed: {e}")))
}

pub(super) fn rsa_pss_verify(
    pub_der: &[u8],
    hash: HashAlg,
    salt_len: u32,
    signature: &[u8],
    data: &[u8],
) -> Result<bool, CryptoErr> {
    let pkey: PKey<Public> = PKey::public_key_from_der(pub_der)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS public key load failed: {e}")))?;
    let Ok(max_salt) = rsa_pss_max_salt_len(&pkey, hash) else {
        return Ok(false);
    };
    if (salt_len as usize) > max_salt {
        return Ok(false);
    }
    let Ok(salt_i32) = i32::try_from(salt_len) else {
        return Ok(false);
    };
    let mut verifier = Verifier::new(hash.to_boring_md(), &pkey)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS verifier init failed: {e}")))?;
    verifier
        .set_rsa_padding(Padding::PKCS1_PSS)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS padding failed: {e}")))?;
    verifier
        .set_rsa_mgf1_md(hash.to_boring_md())
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS MGF1 failed: {e}")))?;
    verifier
        .set_rsa_pss_saltlen(RsaPssSaltlen::custom(salt_i32))
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS saltLength failed: {e}")))?;
    verifier
        .update(data)
        .map_err(|e| CryptoErr::op_err(format!("RSA-PSS update failed: {e}")))?;
    Ok(verifier.verify(signature).unwrap_or(false))
}

// ---------------------------------------------------------------------------
// RFC 8017 §7.1 EME-OAEP with MGF1 over any supported HashAlg + custom label
// ---------------------------------------------------------------------------

fn mgf1(hash: HashAlg, seed: &[u8], out_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(out_len + hash.byte_len());
    let mut counter = 0u32;
    let mut buf = Vec::with_capacity(seed.len() + 4);
    while out.len() < out_len {
        buf.clear();
        buf.extend_from_slice(seed);
        buf.extend_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&compute_digest(hash, &buf));
        counter = counter.wrapping_add(1);
    }
    out.truncate(out_len);
    out
}

pub(super) fn rsa_oaep_encrypt(
    pub_der: &[u8],
    hash: HashAlg,
    label: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoErr> {
    let pkey: PKey<Public> = PKey::public_key_from_der(pub_der)
        .map_err(|e| CryptoErr::op_err(format!("RSA-OAEP public key load failed: {e}")))?;
    let rsa = pkey
        .rsa()
        .map_err(|e| CryptoErr::op_err(format!("RSA-OAEP key extract failed: {e}")))?;
    let k = rsa.size() as usize;
    let h_len = hash.byte_len();
    if k < 2 * h_len + 2 || plaintext.len() > k - 2 * h_len - 2 {
        return Err(CryptoErr::op_err("RSA-OAEP message too long for modulus."));
    }
    let l_hash = compute_digest(hash, label);
    let ps_len = k - plaintext.len() - 2 * h_len - 2;
    let mut db = Vec::with_capacity(k - h_len - 1);
    db.extend_from_slice(&l_hash);
    db.resize(h_len + ps_len, 0u8);
    db.push(0x01);
    db.extend_from_slice(plaintext);

    let mut seed = vec![0u8; h_len];
    fill_csprng(&mut seed);
    let db_mask = mgf1(hash, &seed, db.len());
    let masked_db: Vec<u8> = db.iter().zip(db_mask.iter()).map(|(a, b)| a ^ b).collect();
    let seed_mask = mgf1(hash, &masked_db, h_len);
    let masked_seed: Vec<u8> = seed
        .iter()
        .zip(seed_mask.iter())
        .map(|(a, b)| a ^ b)
        .collect();

    let mut em = Vec::with_capacity(k);
    em.push(0x00);
    em.extend_from_slice(&masked_seed);
    em.extend_from_slice(&masked_db);

    let mut ct = vec![0u8; k];
    let written = rsa
        .public_encrypt(&em, &mut ct, Padding::NONE)
        .map_err(|e| CryptoErr::op_err(format!("RSA-OAEP raw encrypt failed: {e}")))?;
    ct.truncate(written);
    Ok(ct)
}

pub(super) fn rsa_oaep_decrypt(
    priv_der: &[u8],
    hash: HashAlg,
    label: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoErr> {
    let pkey: PKey<Private> = PKey::private_key_from_pkcs8(priv_der)
        .map_err(|e| CryptoErr::op_err(format!("RSA-OAEP private key load failed: {e}")))?;
    let rsa = pkey
        .rsa()
        .map_err(|e| CryptoErr::op_err(format!("RSA-OAEP key extract failed: {e}")))?;
    let k = rsa.size() as usize;
    let h_len = hash.byte_len();
    if ciphertext.len() != k || k < 2 * h_len + 2 {
        return Err(CryptoErr::op_err("RSA-OAEP decryption failed."));
    }
    let mut em = vec![0u8; k];
    let n = rsa
        .private_decrypt(ciphertext, &mut em, Padding::NONE)
        .map_err(|_| CryptoErr::op_err("RSA-OAEP decryption failed."))?;
    if n != k {
        return Err(CryptoErr::op_err("RSA-OAEP decryption failed."));
    }
    let y = em[0];
    let masked_seed = &em[1..1 + h_len];
    let masked_db = &em[1 + h_len..];
    let seed_mask = mgf1(hash, masked_db, h_len);
    let seed: Vec<u8> = masked_seed
        .iter()
        .zip(seed_mask.iter())
        .map(|(a, b)| a ^ b)
        .collect();
    let db_mask = mgf1(hash, &seed, masked_db.len());
    let db: Vec<u8> = masked_db
        .iter()
        .zip(db_mask.iter())
        .map(|(a, b)| a ^ b)
        .collect();

    let l_hash = compute_digest(hash, label);
    let hash_ok = boring2::memcmp::eq(&db[..h_len], &l_hash);
    if y != 0 || !hash_ok {
        return Err(CryptoErr::op_err("RSA-OAEP decryption failed."));
    }
    let mut idx = h_len;
    while idx < db.len() && db[idx] == 0 {
        idx += 1;
    }
    if idx >= db.len() || db[idx] != 0x01 {
        return Err(CryptoErr::op_err("RSA-OAEP decryption failed."));
    }
    Ok(db[idx + 1..].to_vec())
}
