//! Random identifiers used across the protocol and storage.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;

const ID_ALPHABET: &[u8; 32] = b"ABCDEFGHJKMNPQRSTVWXYZ0123456789"; // Crockford-style, no vowels

fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf
}

/// URL-safe random string with `bytes` bytes of entropy.
pub fn random_token(bytes: usize) -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(bytes))
}

/// Human friendly random code (uppercase, unambiguous). `chars` characters ≈ 5 bits each.
pub fn random_code(chars: usize) -> String {
    let mut rng = rand::rngs::OsRng;
    let mut out = String::with_capacity(chars);
    for _ in 0..chars {
        out.push(ID_ALPHABET[(rng.next_u32() as usize) % ID_ALPHABET.len()] as char);
    }
    out
}

/// Session id, e.g. `BB-7K3M-9QXA` (grouped for easy reading over a voice call).
pub fn generate_session_id() -> String {
    let raw = random_code(8);
    format!("BB-{}-{}", &raw[0..4], &raw[4..8])
}

/// Invite / session secret. 256 bits of entropy.
pub fn generate_session_token() -> String {
    random_token(32)
}

pub fn generate_device_id() -> String {
    format!("dev-{}", random_code(10).to_lowercase())
}

pub fn generate_command_id() -> String {
    format!("cmd-{}", random_token(9))
}

pub fn generate_prep_id() -> String {
    format!("prep-{}", random_token(9))
}

pub fn generate_message_id() -> String {
    format!("m-{}", random_token(9))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_have_expected_entropy_and_uniqueness() {
        let a = generate_session_token();
        let b = generate_session_token();
        assert_ne!(a, b);
        assert!(a.len() >= 42);
        let s = generate_session_id();
        assert!(s.starts_with("BB-"));
        assert_eq!(s.len(), 12);
    }
}
