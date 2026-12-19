//! Small, auditable cryptographic helpers built on established libraries.
//!
//! No algorithm is implemented here: randomness comes from the operating
//! system, hashing and MACs come from `sha2`/`hmac`, and comparisons use
//! `subtle`. TLS itself is handled by `rustls` in [`super::transport`].

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Length of host keys and the collector master key.
pub const KEY_LEN: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("operating system randomness is unavailable: {0}")]
    Random(String),
    #[error("hex input is malformed")]
    Hex,
    #[error("expected {expected} key bytes, found {found}")]
    KeyLength { expected: usize, found: usize },
}

/// Fill `buffer` with operating-system randomness.
pub fn fill_random(buffer: &mut [u8]) -> Result<(), CryptoError> {
    getrandom::fill(buffer).map_err(|error| CryptoError::Random(error.to_string()))
}

/// Return `length` random bytes.
pub fn random_bytes(length: usize) -> Result<Vec<u8>, CryptoError> {
    let mut bytes = vec![0u8; length];
    fill_random(&mut bytes)?;
    Ok(bytes)
}

/// Lower-case hex encoding.
pub fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Strict lower/upper-case hex decoding.
pub fn hex_decode(text: &str) -> Result<Vec<u8>, CryptoError> {
    if !text.len().is_multiple_of(2) {
        return Err(CryptoError::Hex);
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

fn hex_digit(byte: u8) -> Result<u8, CryptoError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(CryptoError::Hex),
    }
}

/// SHA-256 digest as lower-case hex.
pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&Sha256::digest(data))
}

/// HMAC-SHA256 as lower-case hex.
pub fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(data);
    hex_encode(&mac.finalize().into_bytes())
}

/// Constant-time equality for secrets and MACs.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && left.ct_eq(right).into()
}

/// Derive a per-host key from the collector master key.
///
/// The host key is never stored in the database: the collector recomputes it
/// from the master key (a 0600 file) and the host identifier plus generation.
pub fn derive_host_key(
    master: &[u8],
    host_id: &str,
    generation: u32,
) -> Result<[u8; KEY_LEN], CryptoError> {
    if master.len() != KEY_LEN {
        return Err(CryptoError::KeyLength {
            expected: KEY_LEN,
            found: master.len(),
        });
    }
    let context = format!("hardwarescope/host-key/v1\n{host_id}\n{generation}");
    let digest = hmac_sha256_hex(master, context.as_bytes());
    let bytes = hex_decode(&digest)?;
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// Canonical string that a host MAC covers.
pub fn signing_context(
    host_id: &str,
    generation: u32,
    nonce: &str,
    sent_at_ms: u64,
    body_hash: &str,
) -> String {
    format!("hardwarescope-request-v1\n{host_id}\n{generation}\n{nonce}\n{sent_at_ms}\n{body_hash}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_rejects_bad_input() {
        let bytes = [0u8, 1, 15, 16, 255];
        let text = hex_encode(&bytes);
        assert_eq!(text, "00010f10ff");
        assert_eq!(hex_decode(&text).unwrap(), bytes);
        assert_eq!(hex_decode(&text.to_uppercase()).unwrap(), bytes);
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
    }

    #[test]
    fn hmac_is_deterministic_and_key_dependent() {
        let a = hmac_sha256_hex(b"key-a", b"payload");
        let b = hmac_sha256_hex(b"key-a", b"payload");
        let c = hmac_sha256_hex(b"key-b", b"payload");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(constant_time_eq(a.as_bytes(), b.as_bytes()));
        assert!(!constant_time_eq(a.as_bytes(), c.as_bytes()));
    }

    #[test]
    fn host_keys_differ_per_host_and_generation() {
        let master = [7u8; KEY_LEN];
        let first = derive_host_key(&master, "h_abc", 1).unwrap();
        let second = derive_host_key(&master, "h_abc", 2).unwrap();
        let other = derive_host_key(&master, "h_def", 1).unwrap();
        assert_ne!(first, second);
        assert_ne!(first, other);
        assert_eq!(first, derive_host_key(&master, "h_abc", 1).unwrap());
        assert!(derive_host_key(&[0u8; 3], "h_abc", 1).is_err());
    }

    #[test]
    fn random_bytes_are_not_all_zero() {
        let bytes = random_bytes(32).unwrap();
        assert_eq!(bytes.len(), 32);
        assert_ne!(bytes, vec![0u8; 32]);
    }
}
