//! RFC 6238 TOTP for two-step login (`docs/interfaces.md` §51).
//!
//! Pure functions only: the caller supplies the wall clock (or a fixture time),
//! so RFC test vectors and window boundaries are deterministic. Secrets are
//! HMAC-SHA1 (the authenticator-app default), 6 digits, 30-second periods.

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, KeyInit, Mac};
use platform_core::PlatformError;
use rand::Rng;
use sha1::Sha1;

type HmacSha1 = Hmac<Sha1>;

pub const SECRET_BYTES: usize = 20;
pub const DIGITS: u32 = 6;
pub const PERIOD_SECS: u64 = 30;
/// Accepted clock skew, in steps, on either side of "now".
pub const WINDOW: i64 = 1;
/// Login challenge lifetime (§4.1 / §51).
pub const CHALLENGE_TTL_SECS: u64 = 300;

/// Fresh 20-byte secret from the OS RNG.
pub fn generate_secret() -> Vec<u8> {
    let mut bytes = [0u8; SECRET_BYTES];
    rand::rng().fill(&mut bytes);
    bytes.to_vec()
}

/// RFC 4648 Base32 without padding — what authenticator apps expect.
pub fn base32_encode(secret: &[u8]) -> String {
    BASE32_NOPAD.encode(secret)
}

/// Inverse of [`base32_encode`]; whitespace is ignored and case is folded.
pub fn base32_decode(secret: &str) -> Result<Vec<u8>, PlatformError> {
    let cleaned: String = secret
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_uppercase();
    BASE32_NOPAD
        .decode(cleaned.as_bytes())
        .map_err(|_| PlatformError::Config("invalid base32 TOTP secret".into()))
}

pub fn step_at(unix_secs: u64) -> u64 {
    unix_secs / PERIOD_SECS
}

/// Six-digit code for the step containing `unix_secs`.
pub fn code_at(secret: &[u8], unix_secs: u64) -> Result<String, PlatformError> {
    code_for_step(secret, step_at(unix_secs))
}

fn code_for_step(secret: &[u8], step: u64) -> Result<String, PlatformError> {
    let mut mac = HmacSha1::new_from_slice(secret)
        .map_err(|e| PlatformError::Internal(format!("hmac key: {e}")))?;
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 0x0f) as usize;
    let truncated = ((digest[offset] as u32 & 0x7f) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);
    let modulus = 10u32.pow(DIGITS);
    Ok(format!(
        "{:0width$}",
        truncated % modulus,
        width = DIGITS as usize
    ))
}

/// Verify `code` against `unix_secs ± WINDOW` steps. Returns the matched step
/// so the caller can consume it (replay protection, §51.1).
pub fn verify(secret: &[u8], code: &str, unix_secs: u64) -> Option<u64> {
    let code = code.trim();
    if code.len() != DIGITS as usize || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let current = step_at(unix_secs);
    for delta in -WINDOW..=WINDOW {
        let Some(candidate) = current.checked_add_signed(delta) else {
            continue;
        };
        let expected = code_for_step(secret, candidate).ok()?;
        if constant_time_eq(expected.as_bytes(), code.as_bytes()) {
            return Some(candidate);
        }
    }
    None
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// `otpauth://` provisioning URI understood by authenticator apps.
pub fn otpauth_url(tenant: &str, username: &str, secret_b32: &str) -> String {
    let label = format!("DataAIGateway:{tenant}/{username}");
    format!(
        "otpauth://totp/{}?secret={}&issuer=DataAIGateway&algorithm=SHA1&digits={}&period={}",
        percent_encode(&label),
        secret_b32,
        DIGITS,
        PERIOD_SECS
    )
}

/// Minimal RFC 3986 percent-encoding for the label (unreserved bytes pass).
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238 Appendix B: ASCII "12345678901234567890", SHA1, last 6 digits
    /// of the published 8-digit values.
    const RFC_SECRET: &[u8] = b"12345678901234567890";

    #[test]
    fn rfc6238_sha1_vectors() {
        let vectors = [
            (59u64, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ];
        for (time, expected) in vectors {
            assert_eq!(code_at(RFC_SECRET, time).unwrap(), expected, "T={time}");
        }
    }

    #[test]
    fn base32_roundtrip() {
        let encoded = base32_encode(RFC_SECRET);
        assert_eq!(encoded, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(base32_decode(&encoded).unwrap(), RFC_SECRET);
        assert_eq!(
            base32_decode(" gez dg n bv gy3tqojq gezdgnbvgy3tqojq ").unwrap(),
            RFC_SECRET
        );
        assert!(base32_decode("not-base32!").is_err());
    }

    #[test]
    fn window_is_plus_or_minus_one_step() {
        let at_59 = code_at(RFC_SECRET, 59).unwrap();
        assert_eq!(verify(RFC_SECRET, &at_59, 29), Some(1), "+1 step");
        assert_eq!(verify(RFC_SECRET, &at_59, 59), Some(1));
        assert_eq!(verify(RFC_SECRET, &at_59, 89), Some(1), "-1 step");
        assert_eq!(verify(RFC_SECRET, &at_59, 119), None, "two steps old");
        // Code for step 3 (T=119) is two steps ahead of T=59 (step 1).
        let at_119 = code_at(RFC_SECRET, 119).unwrap();
        assert_eq!(verify(RFC_SECRET, &at_119, 59), None, "two steps early");
    }

    #[test]
    fn malformed_codes_are_rejected() {
        assert_eq!(verify(RFC_SECRET, "12345", 59), None);
        assert_eq!(verify(RFC_SECRET, "abcdef", 59), None);
        assert_eq!(verify(RFC_SECRET, "", 59), None);
    }

    #[test]
    fn otpauth_url_is_escaped() {
        let url = otpauth_url("acme", "ops user", "GEZDGNBV");
        assert!(url.starts_with("otpauth://totp/DataAIGateway%3Aacme%2Fops%20user?"));
        assert!(url.contains("issuer=DataAIGateway"));
        assert!(url.contains("digits=6"));
        assert!(url.contains("period=30"));
    }
}
