//! One-use first-boot seed contract consumed by the Omarchy guest.
//!
//! The Windows host builds a seed media containing `seed.json` and the
//! guest host private key file `ssh_host_ed25519_key`. The seed contains no
//! plaintext password: only a SHA-512 crypt hash for the initial guest/sudo
//! credential. The guest consumes the seed once, imports the host key,
//! creates the guest account, installs the authorized client key, enables
//! sshd and deletes the seed media in all outcomes.
//!
//! All fields are required and unknown fields are rejected.

use serde::{Deserialize, Serialize};

use crate::error::ContractError;
use crate::ssh::parse_ssh_ed25519_public_key;
use crate::text::{is_valid_guest_username, is_valid_hostname, validate_provisioning_id};

pub const SEED_SCHEMA_VERSION: u32 = 1;
/// Name of the seed manifest inside the seed media root.
pub const SEED_MANIFEST_FILE: &str = "seed.json";
/// Private key file name inside the seed media root; the guest imports it to
/// [`GUEST_HOST_KEY_PATH`] with mode 0600.
pub const SEED_HOST_PRIVATE_KEY_FILE: &str = "ssh_host_ed25519_key";
/// Destination of the imported Windows-generated guest SSH host key.
pub const GUEST_HOST_KEY_PATH: &str = "/etc/ssh/ssh_host_ed25519_key";
const MAX_SUDO_HASH_LEN: usize = 256;

/// The complete first-boot seed manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstBootSeed {
    pub schema_version: u32,
    /// Canonical lowercase UUID v4, unique for this seed/VM provisioning run.
    pub provisioning_id: String,
    pub guest: SeedGuest,
    pub sudo: SeedSudo,
    pub sshd: SeedSshd,
    pub guest_host_key: SeedHostKey,
}

impl FirstBootSeed {
    /// Parse seed JSON and apply all seed contract validation rules.
    pub fn parse(json: &[u8]) -> Result<Self, ContractError> {
        let seed: Self = serde_json::from_slice(json)
            .map_err(|error| ContractError::MalformedJson(error.to_string()))?;
        seed.validate()?;
        Ok(seed)
    }

    /// Validate schema version, identifier, guest fields, SSH keys, sudo
    /// credential hash and sshd security settings.
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != SEED_SCHEMA_VERSION {
            return Err(ContractError::UnsupportedSchemaVersion {
                found: self.schema_version,
                expected: SEED_SCHEMA_VERSION,
            });
        }
        validate_provisioning_id(&self.provisioning_id)?;

        if !is_valid_guest_username(&self.guest.username) {
            return Err(seed_field(
                "guest.username",
                "expected 1-31 lowercase ASCII characters from [a-z0-9_-], starting [a-z_], and not root",
            ));
        }
        if !is_valid_hostname(&self.guest.hostname) {
            return Err(seed_field(
                "guest.hostname",
                "expected 1-63 lowercase ASCII letters, digits or hyphens, not starting or ending with '-'",
            ));
        }
        let client_key = parse_ssh_ed25519_public_key(
            "guest.authorized_ssh_public_key",
            &self.guest.authorized_ssh_public_key,
        )?;

        match self.sudo.scheme {
            SudoHashScheme::Sha512Crypt => validate_sha512_crypt(&self.sudo.password_hash)
                .map_err(|reason| seed_field("sudo.password_hash", &reason))?,
        }

        if !self.sshd.enabled {
            return Err(seed_field("sshd.enabled", "sshd must be enabled"));
        }
        if self.sshd.password_authentication {
            return Err(seed_field(
                "sshd.password_authentication",
                "password authentication must be disabled; only the seeded SSH key may log in",
            ));
        }
        if self.sshd.permit_root_login {
            return Err(seed_field(
                "sshd.permit_root_login",
                "root login must be disabled",
            ));
        }

        let _ = self.guest_host_key.algorithm;
        let host_key = parse_ssh_ed25519_public_key(
            "guest_host_key.public_key",
            &self.guest_host_key.public_key,
        )?;
        if host_key.base64 == client_key.base64 {
            return Err(seed_field(
                "guest_host_key.public_key",
                "must differ from the authorized client key",
            ));
        }
        if self.guest_host_key.private_key_file != SEED_HOST_PRIVATE_KEY_FILE {
            return Err(seed_field(
                "guest_host_key.private_key_file",
                &format!("must be the fixed seed media file name `{SEED_HOST_PRIVATE_KEY_FILE}`"),
            ));
        }
        Ok(())
    }

    /// Serialize as pretty JSON for fixture/authoring tools (never includes
    /// private key material; the host private key is a separate seed file).
    pub fn to_json_pretty(&self) -> Result<String, ContractError> {
        serde_json::to_string_pretty(self)
            .map_err(|error| ContractError::MalformedJson(error.to_string()))
    }
}

/// Guest account fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedGuest {
    pub username: String,
    pub hostname: String,
    /// The Windows-side client public key, one `ssh-ed25519` line. The guest
    /// writes the canonical form into the account's `authorized_keys`.
    pub authorized_ssh_public_key: String,
}

/// Supported hash scheme for the generated initial sudo credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SudoHashScheme {
    #[serde(rename = "sha512-crypt")]
    Sha512Crypt,
}

/// Initial sudo credential delivered as a password hash, never plaintext.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedSudo {
    pub scheme: SudoHashScheme,
    /// glibc SHA-512 crypt hash (`$6$...`). The host keeps the plaintext
    /// credential in DPAPI-protected storage, not in the seed.
    pub password_hash: String,
}

/// sshd security requirements enforced by contract validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedSshd {
    pub enabled: bool,
    pub password_authentication: bool,
    pub permit_root_login: bool,
}

/// Supported guest SSH host key algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostKeyAlgorithm {
    #[serde(rename = "ssh-ed25519")]
    SshEd25519,
}

/// Windows-generated guest host key material described by the seed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedHostKey {
    pub algorithm: HostKeyAlgorithm,
    /// Public half generated on Windows and pinned by the host before first
    /// connection.
    pub public_key: String,
    /// File inside the seed media root holding the matching unencrypted
    /// OpenSSH `openssh-key-v1` Ed25519 private key, mode 0600.
    pub private_key_file: String,
}

fn seed_field(field: &'static str, reason: &str) -> ContractError {
    ContractError::InvalidField {
        field,
        reason: reason.into(),
    }
}

fn is_crypt_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'/')
}

fn validate_sha512_crypt(hash: &str) -> Result<(), String> {
    if hash.is_empty() || hash.len() > MAX_SUDO_HASH_LEN {
        return Err(format!(
            "must be a non-empty SHA-512 crypt hash of at most {MAX_SUDO_HASH_LEN} bytes"
        ));
    }
    if hash.chars().any(char::is_control) {
        return Err("must not contain control characters".into());
    }
    let rest = hash
        .strip_prefix("$6$")
        .ok_or_else(|| "expected a glibc SHA-512 crypt hash starting with `$6$`".to_string())?;
    let parts: Vec<&str> = rest.split('$').collect();
    let (salt, digest) = match parts.as_slice() {
        [salt, digest] => (*salt, *digest),
        [rounds, salt, digest] => {
            let count = rounds
                .strip_prefix("rounds=")
                .ok_or_else(|| "expected `rounds=N` before the salt".to_string())?;
            if count.is_empty()
                || count.len() > 9
                || !count.bytes().all(|byte| byte.is_ascii_digit())
            {
                return Err("rounds must be an integer between 1000 and 999999999".into());
            }
            let count: u32 = count
                .parse()
                .map_err(|_| "rounds is out of range".to_string())?;
            if !(1_000..=999_999_999).contains(&count) {
                return Err("rounds must be an integer between 1000 and 999999999".into());
            }
            (*salt, *digest)
        }
        _ => return Err("unexpected number of `$`-separated fields".into()),
    };
    if !(1..=16).contains(&salt.len()) || !salt.bytes().all(is_crypt_char) {
        return Err("salt must be 1-16 characters from [./0-9A-Za-z]".into());
    }
    if digest.len() != 86 || !digest.bytes().all(is_crypt_char) {
        return Err("digest must be 86 characters from [./0-9A-Za-z]".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_sha512_crypt_with_and_without_rounds() {
        let digest = "a".repeat(86);
        validate_sha512_crypt(&format!("$6$saltsalt${digest}")).unwrap();
        validate_sha512_crypt(&format!("$6$rounds=656000$saltsalt${digest}")).unwrap();
        let bad_hashes = vec![
            String::new(),
            format!("$5$saltsalt${digest}"),
            "$6$saltsalt$short".to_string(),
            format!("$6$toolongsaltsaltsa${digest}"),
            format!("$6$rounds=999$saltsalt${digest}"),
            format!("$6$saltsalt${digest}\n"),
            format!("$6$saltsalt${}", "!".repeat(86)),
        ];
        for bad in bad_hashes {
            assert!(
                validate_sha512_crypt(&bad).is_err(),
                "expected rejection: {bad:?}"
            );
        }
    }
}
