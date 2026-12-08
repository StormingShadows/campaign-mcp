//! Zero-dependency cryptographic primitives for Chronicle's P3 security features:
//! - RFC 2104 HMAC-SHA256 for signed audit logs (built on `sha2::Sha256`)
//! - Constant-time byte comparison
//! - Authenticated at-rest encryption (`enc:v1:<nonce>:<mac>:<ciphertext>`) using
//!   SHA-256 CTR mode + Encrypt-then-MAC (HMAC-SHA256) with domain-separated subkeys.

use anyhow::{anyhow, bail, Result};
use rand::RngCore;
use sha2::{Digest, Sha256};

/// Prefix marking an encrypted field stored in SQLite.
pub const ENC_PREFIX: &str = "enc:v1:";

/// Constant-time byte-slice equality (avoids early-exit timing leaks).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Computes RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let out = outer.finalize();
    let mut res = [0u8; 32];
    res.copy_from_slice(&out);
    res
}

/// Computes lowercase hex-encoded HMAC-SHA256.
pub fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    hex_encode(&hmac_sha256(key, data))
}

/// Constant-time verification of a lowercase hex HMAC-SHA256 tag.
pub fn verify_hmac_sha256_hex(key: &[u8], data: &[u8], expected_hex: &str) -> bool {
    let computed = hmac_sha256_hex(key, data);
    constant_time_eq(
        computed.as_bytes(),
        expected_hex.trim().to_ascii_lowercase().as_bytes(),
    )
}

/// Returns true if the stored string is an `enc:v1:` ciphertext envelope.
pub fn is_encrypted(s: &str) -> bool {
    s.starts_with(ENC_PREFIX)
}

/// Encrypts `plaintext` with domain-separated SHA-256 CTR + Encrypt-then-MAC (HMAC-SHA256).
/// Empty strings or already-encrypted envelopes are returned unchanged.
pub fn encrypt_secret(master_key: &[u8], plaintext: &str) -> String {
    if plaintext.is_empty() || is_encrypted(plaintext) {
        return plaintext.to_string();
    }
    let enc_key = hmac_sha256(master_key, b"chronicle:secret:enc:v1");
    let mac_key = hmac_sha256(master_key, b"chronicle:secret:mac:v1");

    let mut nonce = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut nonce);

    let pt = plaintext.as_bytes();
    let ct = ctr_xor(&enc_key, &nonce, pt);

    let mut mac_input = Vec::with_capacity(ENC_PREFIX.len() + nonce.len() + ct.len());
    mac_input.extend_from_slice(ENC_PREFIX.as_bytes());
    mac_input.extend_from_slice(&nonce);
    mac_input.extend_from_slice(&ct);
    let tag = hmac_sha256(&mac_key, &mac_input);

    format!(
        "{ENC_PREFIX}{}:{}:{}",
        hex_encode(&nonce),
        hex_encode(&tag),
        hex_encode(&ct)
    )
}

/// Decrypts an `enc:v1:` envelope after constant-time MAC verification.
/// Plaintext strings (not starting with `enc:v1:`) are returned as-is for backward compatibility.
pub fn decrypt_secret(master_key: &[u8], stored: &str) -> Result<String> {
    let Some(rest) = stored.strip_prefix(ENC_PREFIX) else {
        return Ok(stored.to_string());
    };
    let mut parts = rest.splitn(3, ':');
    let nonce_hex = parts
        .next()
        .ok_or_else(|| anyhow!("Malformed encrypted secret: missing nonce"))?;
    let tag_hex = parts
        .next()
        .ok_or_else(|| anyhow!("Malformed encrypted secret: missing MAC tag"))?;
    let ct_hex = parts
        .next()
        .ok_or_else(|| anyhow!("Malformed encrypted secret: missing ciphertext"))?;

    let nonce = hex_decode(nonce_hex)?;
    if nonce.len() != 16 {
        bail!("Malformed encrypted secret: invalid nonce length");
    }
    let tag = hex_decode(tag_hex)?;
    if tag.len() != 32 {
        bail!("Malformed encrypted secret: invalid MAC length");
    }
    let ct = hex_decode(ct_hex)?;

    let enc_key = hmac_sha256(master_key, b"chronicle:secret:enc:v1");
    let mac_key = hmac_sha256(master_key, b"chronicle:secret:mac:v1");

    let mut mac_input = Vec::with_capacity(ENC_PREFIX.len() + nonce.len() + ct.len());
    mac_input.extend_from_slice(ENC_PREFIX.as_bytes());
    mac_input.extend_from_slice(&nonce);
    mac_input.extend_from_slice(&ct);
    let expected_tag = hmac_sha256(&mac_key, &mac_input);

    if !constant_time_eq(&expected_tag, &tag) {
        bail!("Secret decryption failed: wrong key or tampered ciphertext");
    }

    let pt = ctr_xor(&enc_key, &nonce, &ct);
    String::from_utf8(pt).map_err(|e| anyhow!("Decrypted secret is not valid UTF-8: {e}"))
}

fn ctr_xor(enc_key: &[u8; 32], nonce: &[u8], input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut counter: u32 = 0;
    for chunk in input.chunks(32) {
        let mut h = Sha256::new();
        h.update(enc_key);
        h.update(nonce);
        h.update(counter.to_be_bytes());
        let ks = h.finalize();
        for (i, b) in chunk.iter().enumerate() {
            out.push(b ^ ks[i]);
        }
        counter = counter.wrapping_add(1);
    }
    out
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn hex_decode(hex: &str) -> Result<Vec<u8>> {
    let h = hex.trim();
    if !h.len().is_multiple_of(2) {
        bail!("Invalid hex length");
    }
    let bytes = h.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[hi_b, lo_b] in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(hi_b)?;
        let lo = hex_nibble(lo_b)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("Invalid hex character"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4231_hmac_sha256_test_vector_2() {
        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        let tag = hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            tag,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(verify_hmac_sha256_hex(
            b"Jefe",
            b"what do ya want for nothing?",
            &tag
        ));
        assert!(!verify_hmac_sha256_hex(
            b"wrong",
            b"what do ya want for nothing?",
            &tag
        ));
    }

    #[test]
    fn secret_encrypt_decrypt_roundtrip_and_tamper_rejection() {
        let key = b"super-secret-gm-passphrase";
        let pt = "Hallmaster Bai Shuying's covert Caiyun Pavilion commission.";
        let enc = encrypt_secret(key, pt);
        assert!(is_encrypted(&enc));
        assert!(!enc.contains("Caiyun"));
        assert_eq!(decrypt_secret(key, &enc).unwrap(), pt);
        // Plaintext passthrough for legacy rows
        assert_eq!(
            decrypt_secret(key, "legacy plaintext").unwrap(),
            "legacy plaintext"
        );
        // Wrong key rejected
        assert!(decrypt_secret(b"wrong-key", &enc).is_err());
        // Tampered ciphertext rejected
        let mut tampered = enc.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'a' { 'b' } else { 'a' });
        assert!(decrypt_secret(key, &tampered).is_err());
    }
}
