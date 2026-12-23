//! Cryptographically secure randomness for tokens and generated secrets.

use crate::secret::{Secret, SecretString};
use std::io;

/// Number of random bytes in a connection token (256 bits).
pub const TOKEN_BYTES: usize = 32;

/// Fill a new buffer with `len` cryptographically secure random bytes.
///
/// Windows uses `BCryptGenRandom` with the system-preferred RNG.
#[cfg(windows)]
pub fn random_bytes(len: usize) -> io::Result<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };

    if len == 0 {
        return Ok(Vec::new());
    }
    let len_u32 = u32::try_from(len).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "random byte count is too large",
        )
    })?;
    let mut bytes = vec![0u8; len];
    // SAFETY: `bytes` is a valid writable buffer of `len_u32` bytes and the
    // null algorithm handle with the system-preferred RNG flag is documented
    // by BCryptGenRandom.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            len_u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!(
            "BCryptGenRandom failed with NTSTATUS 0x{:08x}",
            status as u32
        )));
    }
    Ok(bytes)
}

/// Fill a new buffer with `len` cryptographically secure random bytes.
#[cfg(not(windows))]
pub fn random_bytes(_len: usize) -> io::Result<Vec<u8>> {
    Err(crate::unsupported("BCryptGenRandom"))
}

/// Generate a random secret of `len` raw bytes wrapped in a zeroizing [`Secret`].
pub fn generate_secret(len: usize) -> io::Result<Secret> {
    Ok(Secret::new(random_bytes(len)?))
}

/// Generate an unguessable 256-bit connection token as 64 lowercase hex chars.
pub fn random_token() -> io::Result<SecretString> {
    let secret = generate_secret(TOKEN_BYTES)?;
    Ok(SecretString::new(encode_hex(secret.expose_secret())))
}

/// Encode bytes as lowercase hexadecimal (two characters per byte).
pub fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_encoding_is_lowercase_and_fixed_width() {
        assert_eq!(encode_hex(&[]), "");
        assert_eq!(encode_hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }

    #[cfg(not(windows))]
    #[test]
    fn random_source_is_unsupported_off_windows() {
        assert_eq!(
            random_bytes(4).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            random_token().unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }

    #[cfg(windows)]
    #[test]
    fn tokens_are_unique_and_full_length() {
        use std::collections::HashSet;

        let mut seen = HashSet::new();
        for _ in 0..64 {
            let token = random_token().unwrap();
            assert_eq!(token.len(), TOKEN_BYTES * 2);
            assert!(
                token
                    .expose_secret()
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            );
            assert!(seen.insert(token.expose_secret().to_owned()));
        }

        let bytes = generate_secret(32).unwrap();
        let other = generate_secret(32).unwrap();
        assert_eq!(bytes.len(), 32);
        assert_ne!(bytes.expose_secret(), other.expose_secret());
        assert_eq!(random_bytes(0).unwrap(), Vec::<u8>::new());
    }
}
