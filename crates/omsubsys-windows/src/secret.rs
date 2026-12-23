//! Secret containers and DPAPI-backed storage.
//!
//! Plaintext secrets live in [`Secret`] or [`SecretString`], both of which
//! redact `Debug` output and zeroize their buffer on drop. The helpers in this
//! module never log plaintext and never put secrets on a command line.

use std::io;
use zeroize::Zeroize;

/// Zeroizing byte buffer with redacted [`std::fmt::Debug`] output.
pub struct Secret(Vec<u8>);

impl Secret {
    /// Wrap an existing byte buffer. The caller should not keep another copy.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Explicitly borrow the plaintext. Callers must not log or format it.
    pub fn expose_secret(&self) -> &[u8] {
        &self.0
    }

    /// Plaintext length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Secret(<redacted>)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Zeroizing UTF-8 secret, used for generated connection tokens.
pub struct SecretString(String);

impl SecretString {
    /// Wrap a string that should never appear in logs or arguments.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Explicitly borrow the plaintext. Treat the result as sensitive.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// Explicitly borrow the plaintext bytes.
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Plaintext length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretString(<redacted>)")
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Encrypt `plaintext` with per-user DPAPI and `CRYPTPROTECT_UI_FORBIDDEN`.
///
/// The ciphertext can only be decrypted by the same Windows user on the same
/// machine (unless the user's credentials are reset or roamed).
#[cfg(windows)]
pub fn protect_secret(plaintext: &[u8]) -> io::Result<Vec<u8>> {
    crate::dpapi::protect(plaintext)
}

/// Encrypt `plaintext` with per-user DPAPI and `CRYPTPROTECT_UI_FORBIDDEN`.
#[cfg(not(windows))]
pub fn protect_secret(_plaintext: &[u8]) -> io::Result<Vec<u8>> {
    Err(crate::unsupported("DPAPI"))
}

/// Decrypt DPAPI ciphertext into a zeroizing [`Secret`].
#[cfg(windows)]
pub fn unprotect_secret(ciphertext: &[u8]) -> io::Result<Secret> {
    crate::dpapi::unprotect(ciphertext)
}

/// Decrypt DPAPI ciphertext into a zeroizing [`Secret`].
#[cfg(not(windows))]
pub fn unprotect_secret(_ciphertext: &[u8]) -> io::Result<Secret> {
    Err(crate::unsupported("DPAPI"))
}

/// Protect `secret` with DPAPI and atomically write it to an owner-only file.
#[cfg(windows)]
pub fn write_protected_secret(path: &std::path::Path, secret: &Secret) -> io::Result<()> {
    let ciphertext = protect_secret(secret.expose_secret())?;
    crate::appdata::write_private_file(path, &ciphertext)
}

/// Protect `secret` with DPAPI and atomically write it to an owner-only file.
#[cfg(not(windows))]
pub fn write_protected_secret(_path: &std::path::Path, _secret: &Secret) -> io::Result<()> {
    Err(crate::unsupported("DPAPI"))
}

/// Read a DPAPI-protected file and decrypt it into a zeroizing [`Secret`].
#[cfg(windows)]
pub fn read_protected_secret(path: &std::path::Path) -> io::Result<Secret> {
    let ciphertext = std::fs::read(path)?;
    unprotect_secret(&ciphertext)
}

/// Read a DPAPI-protected file and decrypt it into a zeroizing [`Secret`].
#[cfg(not(windows))]
pub fn read_protected_secret(_path: &std::path::Path) -> io::Result<Secret> {
    Err(crate::unsupported("DPAPI"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_redacts_plaintext() {
        let secret = Secret::new(b"correct horse battery staple".to_vec());
        let debug = format!("{secret:?}");
        assert_eq!(debug, "Secret(<redacted>)");
        assert!(!debug.contains("correct"));
        assert_eq!(secret.expose_secret(), b"correct horse battery staple");

        let token = SecretString::new("token-value-that-must-not-be-logged");
        let debug = format!("{token:?}");
        assert_eq!(debug, "SecretString(<redacted>)");
        assert!(!debug.contains("token-value"));
        assert_eq!(token.expose_secret(), "token-value-that-must-not-be-logged");
        assert_eq!(token.as_bytes(), b"token-value-that-must-not-be-logged");
    }

    #[cfg(not(windows))]
    #[test]
    fn dpapi_is_unsupported_off_windows() {
        assert_eq!(
            protect_secret(b"secret").unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            unprotect_secret(b"ciphertext").unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
}
