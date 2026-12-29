//! Symmetric W3C WebCrypto primitives backed by `boring2`, `sha1`, and `sha2`:
//! - `digest` (SHA-1, SHA-256, SHA-384, SHA-512)
//! - `HMAC` sign & constant-time verify (SHA-1, SHA-256, SHA-384, SHA-512)
//! - `AES-GCM` encrypt & decrypt (128/192/256-bit keys, variable IV & tagLength)
//! - `AES-CBC` encrypt & decrypt (128/192/256-bit keys, PKCS#7 padding)
//! - `AES-CTR` encrypt & decrypt (exact W3C rightmost `length`-bit counter 1..=128)
//! - `AES-KW` RFC 3394 key wrap & unwrap (128/192/256-bit keys)

use super::{CryptoErr, HashAlg};
use boring2::aes::{AesKey, unwrap_key as aes_unwrap_key, wrap_key as aes_wrap_key};
use boring2::symm::{Cipher, Crypter, Mode, decrypt, decrypt_aead, encrypt, encrypt_aead};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

/// Compute cryptographic digest (`SHA-1`, `SHA-256`, `SHA-384`, `SHA-512`).
pub(super) fn compute_digest(hash: HashAlg, data: &[u8]) -> Vec<u8> {
    match hash {
        HashAlg::Sha1 => {
            let mut h = Sha1::new();
            h.update(data);
            h.finalize().to_vec()
        }
        HashAlg::Sha256 => {
            let mut h = Sha256::new();
            h.update(data);
            h.finalize().to_vec()
        }
        HashAlg::Sha384 => {
            let mut h = Sha384::new();
            h.update(data);
            h.finalize().to_vec()
        }
        HashAlg::Sha512 => {
            let mut h = Sha512::new();
            h.update(data);
            h.finalize().to_vec()
        }
    }
}

/// Compute HMAC tag (RFC 2104) using BoringSSL for SHA-1/256/512 and `sha2` for SHA-384.
pub(super) fn hmac_sign(hash: HashAlg, key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    match hash {
        HashAlg::Sha1 => boring2::hash::hmac_sha1(key, data)
            .map(|a| a.to_vec())
            .map_err(|e| CryptoErr::op_err(format!("HMAC-SHA1 failed: {e}"))),
        HashAlg::Sha256 => boring2::hash::hmac_sha256(key, data)
            .map(|a| a.to_vec())
            .map_err(|e| CryptoErr::op_err(format!("HMAC-SHA256 failed: {e}"))),
        HashAlg::Sha512 => boring2::hash::hmac_sha512(key, data)
            .map(|a| a.to_vec())
            .map_err(|e| CryptoErr::op_err(format!("HMAC-SHA512 failed: {e}"))),
        HashAlg::Sha384 => {
            const BLOCK: usize = 128;
            let mut key_block = [0u8; BLOCK];
            if key.len() > BLOCK {
                let hashed = compute_digest(HashAlg::Sha384, key);
                key_block[..hashed.len()].copy_from_slice(&hashed);
            } else {
                key_block[..key.len()].copy_from_slice(key);
            }
            let mut ipad = [0x36u8; BLOCK];
            let mut opad = [0x5cu8; BLOCK];
            for i in 0..BLOCK {
                ipad[i] ^= key_block[i];
                opad[i] ^= key_block[i];
            }
            let mut inner = Sha384::new();
            inner.update(ipad);
            inner.update(data);
            let inner_hash = inner.finalize();

            let mut outer = Sha384::new();
            outer.update(opad);
            outer.update(inner_hash);
            Ok(outer.finalize().to_vec())
        }
    }
}

/// Constant-time HMAC verification (`boring2::memcmp::eq`).
pub(super) fn hmac_verify(
    hash: HashAlg,
    key: &[u8],
    signature: &[u8],
    data: &[u8],
) -> Result<bool, CryptoErr> {
    let expected = hmac_sign(hash, key, data)?;
    if signature.len() != expected.len() {
        return Ok(false);
    }
    Ok(boring2::memcmp::eq(signature, &expected))
}

fn aes_gcm_cipher(key_len: usize) -> Result<Cipher, CryptoErr> {
    match key_len {
        16 => Ok(Cipher::aes_128_gcm()),
        24 => Ok(Cipher::aes_192_gcm()),
        32 => Ok(Cipher::aes_256_gcm()),
        _ => Err(CryptoErr::data_err(format!(
            "AES-GCM key length must be 128, 192, or 256 bits (got {} bytes).",
            key_len
        ))),
    }
}

fn aes_cbc_cipher(key_len: usize) -> Result<Cipher, CryptoErr> {
    match key_len {
        16 => Ok(Cipher::aes_128_cbc()),
        24 => Ok(Cipher::aes_192_cbc()),
        32 => Ok(Cipher::aes_256_cbc()),
        _ => Err(CryptoErr::data_err(format!(
            "AES-CBC key length must be 128, 192, or 256 bits (got {} bytes).",
            key_len
        ))),
    }
}

fn aes_ecb_cipher(key_len: usize) -> Result<Cipher, CryptoErr> {
    match key_len {
        16 => Ok(Cipher::aes_128_ecb()),
        24 => Ok(Cipher::aes_192_ecb()),
        32 => Ok(Cipher::aes_256_ecb()),
        _ => Err(CryptoErr::data_err(format!(
            "AES-CTR key length must be 128, 192, or 256 bits (got {} bytes).",
            key_len
        ))),
    }
}

fn validate_gcm_tag_bits(tag_bits: u32) -> Result<usize, CryptoErr> {
    if matches!(tag_bits, 32 | 64 | 96 | 104 | 112 | 120 | 128) {
        Ok((tag_bits / 8) as usize)
    } else {
        Err(CryptoErr::op_err(format!(
            "Invalid AES-GCM tagLength: {tag_bits}"
        )))
    }
}

/// W3C AES-GCM encrypt: returns `ciphertext || tag`.
pub(super) fn aes_gcm_encrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    plaintext: &[u8],
    tag_bits: u32,
) -> Result<Vec<u8>, CryptoErr> {
    if iv.is_empty() {
        return Err(CryptoErr::op_err("AES-GCM iv must not be empty."));
    }
    let tag_len = validate_gcm_tag_bits(tag_bits)?;
    let cipher = aes_gcm_cipher(key.len())?;
    let mut tag = vec![0u8; tag_len];
    let mut ct = encrypt_aead(cipher, key, Some(iv), aad, plaintext, &mut tag)
        .map_err(|e| CryptoErr::op_err(format!("AES-GCM encryption failed: {e}")))?;
    ct.extend_from_slice(&tag);
    Ok(ct)
}

/// W3C AES-GCM decrypt: splits trailing `tagLength / 8` authentication tag.
pub(super) fn aes_gcm_decrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    ciphertext_with_tag: &[u8],
    tag_bits: u32,
) -> Result<Vec<u8>, CryptoErr> {
    if iv.is_empty() {
        return Err(CryptoErr::op_err("AES-GCM iv must not be empty."));
    }
    let tag_len = validate_gcm_tag_bits(tag_bits)?;
    if ciphertext_with_tag.len() < tag_len {
        return Err(CryptoErr::op_err(
            "AES-GCM ciphertext is shorter than authentication tag.",
        ));
    }
    let cipher = aes_gcm_cipher(key.len())?;
    let split = ciphertext_with_tag.len() - tag_len;
    let (ct, tag) = ciphertext_with_tag.split_at(split);
    decrypt_aead(cipher, key, Some(iv), aad, ct, tag)
        .map_err(|_| CryptoErr::op_err("AES-GCM authentication failed."))
}

/// W3C AES-CBC encrypt (16-byte IV, PKCS#7 padding).
pub(super) fn aes_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    if iv.len() != 16 {
        return Err(CryptoErr::op_err("AES-CBC iv must be exactly 16 bytes."));
    }
    let cipher = aes_cbc_cipher(key.len())?;
    encrypt(cipher, key, Some(iv), data)
        .map_err(|e| CryptoErr::op_err(format!("AES-CBC encryption failed: {e}")))
}

/// W3C AES-CBC decrypt (16-byte IV, PKCS#7 unpadding).
pub(super) fn aes_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    if iv.len() != 16 {
        return Err(CryptoErr::op_err("AES-CBC iv must be exactly 16 bytes."));
    }
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(CryptoErr::op_err(
            "AES-CBC ciphertext length must be a positive multiple of 16 bytes.",
        ));
    }
    let cipher = aes_cbc_cipher(key.len())?;
    decrypt(cipher, key, Some(iv), data)
        .map_err(|_| CryptoErr::op_err("AES-CBC decryption failed (invalid padding or key)."))
}

/// Increment only the rightmost `length_bits` (1..=128) of a 128-bit counter
/// block modulo `2^length_bits` per W3C WebCrypto §25.4 (`AES-CTR`).
fn increment_ctr_block(block: &mut [u8; 16], length_bits: u32) {
    let val = u128::from_be_bytes(*block);
    let next = if length_bits == 128 {
        val.wrapping_add(1)
    } else {
        let mask = (1u128 << length_bits) - 1;
        let low = (val & mask).wrapping_add(1) & mask;
        (val & !mask) | low
    };
    *block = next.to_be_bytes();
}

/// W3C AES-CTR encrypt/decrypt with exact rightmost `length_bits` counter.
pub(super) fn aes_ctr_crypt(
    key: &[u8],
    counter: &[u8],
    length_bits: u32,
    data: &[u8],
) -> Result<Vec<u8>, CryptoErr> {
    if counter.len() != 16 {
        return Err(CryptoErr::op_err(
            "AES-CTR counter must be exactly 16 bytes.",
        ));
    }
    if length_bits == 0 || length_bits > 128 {
        return Err(CryptoErr::op_err(
            "AES-CTR counter length must be between 1 and 128 bits.",
        ));
    }
    let num_blocks = data.len().div_ceil(16) as u128;
    if length_bits < 128 && num_blocks > (1u128 << length_bits) {
        return Err(CryptoErr::op_err(
            "AES-CTR input exceeds counter block period.",
        ));
    }
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let cipher = aes_ecb_cipher(key.len())?;
    let mut ctr_block = [0u8; 16];
    ctr_block.copy_from_slice(counter);

    let mut crypter = Crypter::new(cipher, Mode::Encrypt, key, None)
        .map_err(|e| CryptoErr::op_err(format!("AES-CTR init failed: {e}")))?;
    crypter.pad(false);

    let mut out = Vec::with_capacity(data.len());
    let mut keystream = [0u8; 32];
    for chunk in data.chunks(16) {
        let n = crypter
            .update(&ctr_block, &mut keystream)
            .map_err(|e| CryptoErr::op_err(format!("AES-CTR block failed: {e}")))?;
        if n < 16 {
            return Err(CryptoErr::op_err("AES-CTR short block output."));
        }
        for (i, &b) in chunk.iter().enumerate() {
            out.push(b ^ keystream[i]);
        }
        increment_ctr_block(&mut ctr_block, length_bits);
    }
    Ok(out)
}

/// W3C AES-KW RFC 3394 key wrap.
pub(super) fn aes_kw_wrap(key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    if data.len() < 16 || !data.len().is_multiple_of(8) {
        return Err(CryptoErr::op_err(
            "AES-KW input length must be at least 16 bytes and a multiple of 8.",
        ));
    }
    let aes_key =
        AesKey::new_encrypt(key).map_err(|_| CryptoErr::data_err("Invalid AES-KW key length."))?;
    let mut out = vec![0u8; data.len() + 8];
    let written = aes_wrap_key(&aes_key, None, &mut out, data)
        .map_err(|_| CryptoErr::op_err("AES-KW wrap failed."))?;
    out.truncate(written);
    Ok(out)
}

/// W3C AES-KW RFC 3394 key unwrap.
pub(super) fn aes_kw_unwrap(key: &[u8], data: &[u8]) -> Result<Vec<u8>, CryptoErr> {
    if data.len() < 24 || !data.len().is_multiple_of(8) {
        return Err(CryptoErr::op_err(
            "AES-KW wrapped input must be at least 24 bytes and a multiple of 8.",
        ));
    }
    let aes_key =
        AesKey::new_decrypt(key).map_err(|_| CryptoErr::data_err("Invalid AES-KW key length."))?;
    let mut out = vec![0u8; data.len() - 8];
    let written = aes_unwrap_key(&aes_key, None, &mut out, data)
        .map_err(|_| CryptoErr::op_err("AES-KW unwrap integrity check failed."))?;
    out.truncate(written);
    Ok(out)
}
