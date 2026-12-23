//! OpenSSH Ed25519 public key parsing and encoding.
//!
//! The parser validates the decoded wire format before a key can be written
//! to `known_hosts` or `authorized_keys`.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use ed25519_dalek::VerifyingKey;
use sha2::{Digest as _, Sha256};

use crate::error::ContractError;

pub const SSH_ED25519_ALGORITHM: &str = "ssh-ed25519";
const SSH_ED25519_ALGORITHM_LEN: u32 = 11;
const ED25519_KEY_LEN: u32 = 32;
const ED25519_WIRE_LEN: usize = 4 + 11 + 4 + 32;

/// A validated OpenSSH Ed25519 public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEd25519PublicKey {
    /// Canonical standard base64 without whitespace.
    pub base64: String,
    /// OpenSSH wire-format bytes (`string "ssh-ed25519"`, `string key`).
    pub wire: Vec<u8>,
    /// OpenSSH SHA-256 fingerprint (`SHA256:<unpadded base64>`).
    pub fingerprint_sha256: String,
    /// Optional comment from the input, without surrounding whitespace.
    pub comment: Option<String>,
}

impl ParsedEd25519PublicKey {
    /// Canonical `ssh-ed25519 <base64>` line without a comment.
    pub fn canonical_line(&self) -> String {
        format!("{SSH_ED25519_ALGORITHM} {}", self.base64)
    }

    /// Canonical line including the optional comment.
    pub fn line_with_comment(&self) -> String {
        match &self.comment {
            Some(comment) => format!("{} {comment}", self.canonical_line()),
            None => self.canonical_line(),
        }
    }
}

/// Parse and validate one OpenSSH Ed25519 public key line.
///
/// Leading/trailing whitespace, newlines, control characters, key options and
/// non-Ed25519 algorithms are rejected.
pub fn parse_ssh_ed25519_public_key(
    field: &'static str,
    input: &str,
) -> Result<ParsedEd25519PublicKey, ContractError> {
    let invalid = |reason: &str| ContractError::InvalidSshKey {
        field,
        reason: reason.into(),
    };
    if input.is_empty() {
        return Err(invalid("must not be empty"));
    }
    if input.len() > 1024 {
        return Err(invalid("must be at most 1024 bytes"));
    }
    if input.trim() != input {
        return Err(invalid("must not have leading or trailing whitespace"));
    }
    if input.chars().any(char::is_control) {
        return Err(invalid("must be a single line without control characters"));
    }
    let (algorithm, rest) = input
        .split_once(char::is_whitespace)
        .ok_or_else(|| invalid("expected `ssh-ed25519 <base64> [comment]`"))?;
    if algorithm != SSH_ED25519_ALGORITHM {
        return Err(invalid("only ssh-ed25519 keys are supported"));
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        return Err(invalid("missing base64 key payload"));
    }
    let (base64, comment) = match rest.find([' ', '\t']) {
        Some(index) => {
            let comment = rest[index..].trim();
            if comment.is_empty() {
                return Err(invalid("comment must not be whitespace only"));
            }
            if comment.len() > 256 {
                return Err(invalid("comment must be at most 256 bytes"));
            }
            (&rest[..index], Some(comment.to_owned()))
        }
        None => (rest, None),
    };
    let wire = STANDARD
        .decode(base64)
        .map_err(|_| invalid("base64 payload is not valid standard base64"))?;
    if wire.len() != ED25519_WIRE_LEN {
        return Err(invalid(
            "wire payload is not a 32-byte ssh-ed25519 public key",
        ));
    }
    let algorithm_len = u32::from_be_bytes([wire[0], wire[1], wire[2], wire[3]]);
    if algorithm_len != SSH_ED25519_ALGORITHM_LEN
        || &wire[4..4 + SSH_ED25519_ALGORITHM_LEN as usize] != SSH_ED25519_ALGORITHM.as_bytes()
    {
        return Err(invalid("wire payload algorithm is not ssh-ed25519"));
    }
    let key_offset = 4 + SSH_ED25519_ALGORITHM_LEN as usize;
    let key_len = u32::from_be_bytes([
        wire[key_offset],
        wire[key_offset + 1],
        wire[key_offset + 2],
        wire[key_offset + 3],
    ]);
    if key_len != ED25519_KEY_LEN || wire.len() != key_offset + 4 + ED25519_KEY_LEN as usize {
        return Err(invalid("wire payload key length is not 32 bytes"));
    }
    if STANDARD.encode(&wire) != base64 {
        return Err(invalid("base64 payload is not canonical"));
    }
    let key_bytes: [u8; 32] = wire[key_offset + 4..]
        .try_into()
        .map_err(|_| invalid("wire payload key length is not 32 bytes"))?;
    let key =
        VerifyingKey::from_bytes(&key_bytes).map_err(|_| invalid("invalid Ed25519 public key"))?;
    if key.is_weak() {
        return Err(invalid("Ed25519 public key is weak"));
    }
    let digest = Sha256::digest(&wire);
    let fingerprint_sha256 = format!("SHA256:{}", STANDARD_NO_PAD.encode(digest));
    Ok(ParsedEd25519PublicKey {
        base64: base64.to_owned(),
        wire,
        fingerprint_sha256,
        comment,
    })
}

/// Encode an Ed25519 public key as an OpenSSH `ssh-ed25519` line.
///
/// The Windows host uses this when it generates the guest host keypair and
/// places the public half in the first-boot seed.
pub fn encode_ssh_ed25519_public_key(
    key: &VerifyingKey,
    comment: Option<&str>,
) -> Result<String, ContractError> {
    let key_bytes = key.to_bytes();
    let mut wire = Vec::with_capacity(ED25519_WIRE_LEN);
    wire.extend_from_slice(&SSH_ED25519_ALGORITHM_LEN.to_be_bytes());
    wire.extend_from_slice(SSH_ED25519_ALGORITHM.as_bytes());
    wire.extend_from_slice(&ED25519_KEY_LEN.to_be_bytes());
    wire.extend_from_slice(&key_bytes);
    let base64 = STANDARD.encode(&wire);
    match comment {
        None => Ok(format!("{SSH_ED25519_ALGORITHM} {base64}")),
        Some(comment) => {
            if comment.is_empty()
                || comment.len() > 256
                || comment.trim() != comment
                || comment.chars().any(char::is_control)
            {
                return Err(ContractError::InvalidSshKey {
                    field: "comment",
                    reason: "comment must be printable, trimmed and at most 256 bytes".into(),
                });
            }
            Ok(format!("{SSH_ED25519_ALGORITHM} {base64} {comment}"))
        }
    }
}

/// Validate an OpenSSH SHA-256 fingerprint string (`SHA256:<43 base64>`).
///
/// The value must be the unpadded standard base64 SHA-256 digest of the raw
/// OpenSSH public key wire blob, as printed by `ssh-keygen -lf`.
pub fn is_valid_sha256_fingerprint(value: &str) -> bool {
    let Some(encoded) = value.strip_prefix("SHA256:") else {
        return false;
    };
    if encoded.len() != 43 || encoded.contains('=') {
        return false;
    }
    STANDARD_NO_PAD
        .decode(encoded)
        .map(|bytes| bytes.len() == 32)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    #[test]
    fn encodes_and_parses_round_trip() {
        let signing = SigningKey::from_bytes(&[0x22; 32]);
        let line =
            encode_ssh_ed25519_public_key(&signing.verifying_key(), Some("host")).expect("encodes");
        assert!(line.starts_with("ssh-ed25519 AAAA"));
        let parsed = parse_ssh_ed25519_public_key("key", &line).expect("parses");
        assert_eq!(parsed.comment.as_deref(), Some("host"));
        assert_eq!(parsed.line_with_comment(), line);
        assert_eq!(parsed.canonical_line().split(' ').count(), 2);
        assert!(parsed.fingerprint_sha256.starts_with("SHA256:"));
        assert!(is_valid_sha256_fingerprint(&parsed.fingerprint_sha256));
    }

    #[test]
    fn rejects_non_ed25519_and_malformed_lines() {
        for line in [
            "",
            " ssh-ed25519 AAAA",
            "ssh-rsa AAAA",
            "ssh-ed25519 !!!!",
            "ssh-ed25519 AAAA",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA== trailing extra",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\nssh-ed25519 AAAA",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\textra",
            "command=\"true\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==",
        ] {
            assert!(
                parse_ssh_ed25519_public_key("key", line).is_err(),
                "expected rejection for {line:?}"
            );
        }
    }
}
