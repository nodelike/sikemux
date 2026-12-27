//! Bytes as a person writes them down.

use crate::aead::{Key, KEY_LEN};

/// Crockford's base32, which leaves out letters that read like digits.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The recovery key as the person writes it down.
pub fn recovery_text(secret: &Key) -> String {
    digits(secret)
}

/// Reads a recovery key as the person typed it, in any case and with any separators.
pub fn recovery_secret(typed: &str) -> Option<Key> {
    let mut out = digit_bytes(typed)?;
    out.truncate(KEY_LEN);
    out.try_into().ok()
}

/// Bytes as a person copies them: in base32, four characters a group.
pub fn digits(bytes: &[u8]) -> String {
    let mut digits: Vec<u8> = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            digits.extend(ALPHABET.get(((buffer >> bits) & 31) as usize));
        }
    }
    if bits > 0 {
        digits.extend(ALPHABET.get(((buffer << (5 - bits)) & 31) as usize));
    }
    digits
        .chunks(4)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// Reads [`digits`] back, in any case and with any separators.
pub fn digit_bytes(typed: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(KEY_LEN);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for c in typed.chars().filter(char::is_ascii_alphanumeric) {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        };
        let value = ALPHABET.iter().position(|&d| d == c as u8)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}
