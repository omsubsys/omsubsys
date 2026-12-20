//! Host-side pinning of the Windows-generated guest SSH host key.
//!
//! Flow:
//! 1. Windows generates the guest Ed25519 host keypair before first boot and
//!    stores the private key encrypted with DPAPI until it writes the seed
//!    media.
//! 2. It writes the public key into `seed.json` (`guest_host_key.public_key`)
//!    and the matching OpenSSH private key into the seed as
//!    `ssh_host_ed25519_key`.
//! 3. The guest imports the private key to `/etc/ssh/ssh_host_ed25519_key`
//!    (mode 0600) and starts sshd.
//! 4. Before any SSH connection, Windows calls [`HostKeyPin::from_seed`] and
//!    writes [`HostKeyPin::known_hosts_file`] into a dedicated known_hosts
//!    file. OpenSSH then uses that pin with `StrictHostKeyChecking=yes` and
//!    never shows a first-connection trust prompt.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::error::ContractError;
use crate::seed::FirstBootSeed;
use crate::ssh::{SSH_ED25519_ALGORITHM, parse_ssh_ed25519_public_key};

/// A pinned OpenSSH `known_hosts` entry for one local VM endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyPin {
    /// Host pattern such as `[127.0.0.1]:2222` or `127.0.0.1` for port 22.
    pub host_pattern: String,
    /// Canonical base64 OpenSSH Ed25519 public key blob.
    pub public_key_base64: String,
    /// OpenSSH SHA-256 fingerprint (`SHA256:...`).
    pub fingerprint_sha256: String,
}

impl HostKeyPin {
    /// Build the pin from the seed's Windows-generated guest host public key.
    pub fn from_seed(seed: &FirstBootSeed, host: &str, port: u16) -> Result<Self, ContractError> {
        seed.validate()?;
        Self::from_public_key_line(host, port, &seed.guest_host_key.public_key)
    }

    /// Build the pin directly from a generated OpenSSH `ssh-ed25519` public
    /// key line (the value that will be placed in the seed).
    pub fn from_public_key_line(
        host: &str,
        port: u16,
        host_public_key: &str,
    ) -> Result<Self, ContractError> {
        let parsed = parse_ssh_ed25519_public_key("guest_host_key.public_key", host_public_key)?;
        let host_pattern = known_hosts_host_pattern(host, port)?;
        Ok(Self {
            host_pattern,
            public_key_base64: parsed.base64,
            fingerprint_sha256: parsed.fingerprint_sha256,
        })
    }

    /// One OpenSSH `known_hosts` line without a trailing newline.
    pub fn known_hosts_line(&self) -> String {
        format!(
            "{} {} {}",
            self.host_pattern, SSH_ED25519_ALGORITHM, self.public_key_base64
        )
    }

    /// Complete `known_hosts` file contents (one pin line plus newline).
    pub fn known_hosts_file(&self) -> String {
        format!("{}\n", self.known_hosts_line())
    }
}

/// Convenience wrapper returning the OpenSSH `known_hosts` pin line for a seed.
pub fn known_hosts_line_for_seed(
    seed: &FirstBootSeed,
    host: &str,
    port: u16,
) -> Result<String, ContractError> {
    Ok(HostKeyPin::from_seed(seed, host, port)?.known_hosts_line())
}

/// Format the OpenSSH `known_hosts` host pattern for `host` and `port`.
///
/// Non-default ports use the bracketed `[host]:port` form; IPv6 literals are
/// bracketed only when a port is present. Wildcards and host lists are
/// deliberately rejected because the pin must name one concrete endpoint.
pub fn known_hosts_host_pattern(host: &str, port: u16) -> Result<String, ContractError> {
    if port == 0 {
        return Err(ContractError::InvalidHostPattern(
            "port must be between 1 and 65535".into(),
        ));
    }
    validate_pin_host(host)?;
    if port == 22 {
        Ok(host.to_owned())
    } else {
        Ok(format!("[{host}]:{port}"))
    }
}

fn validate_pin_host(host: &str) -> Result<(), ContractError> {
    let invalid = |reason: &str| ContractError::InvalidHostPattern(reason.into());
    if host.is_empty() || host.len() > 253 {
        return Err(invalid("host must be 1-253 characters"));
    }
    if host.chars().any(char::is_control)
        || host
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, ',' | '#' | '*' | '?' | '[' | ']'))
    {
        return Err(invalid(
            "host must be a concrete hostname or IP without wildcards, lists or brackets",
        ));
    }
    if host.parse::<Ipv4Addr>().is_ok() || host.parse::<Ipv6Addr>().is_ok() {
        return Ok(());
    }
    if host.len() > 253 {
        return Err(invalid("hostname must be at most 253 characters"));
    }
    let valid = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    if valid {
        Ok(())
    } else {
        Err(invalid(
            "expected an IPv4/IPv6 literal or DNS hostname without wildcards",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_host_patterns() {
        assert_eq!(
            known_hosts_host_pattern("127.0.0.1", 2222).unwrap(),
            "[127.0.0.1]:2222"
        );
        assert_eq!(
            known_hosts_host_pattern("127.0.0.1", 22).unwrap(),
            "127.0.0.1"
        );
        assert_eq!(known_hosts_host_pattern("::1", 2222).unwrap(), "[::1]:2222");
        assert_eq!(known_hosts_host_pattern("::1", 22).unwrap(), "::1");
        assert_eq!(
            known_hosts_host_pattern("vm.example.test", 2200).unwrap(),
            "[vm.example.test]:2200"
        );
        for (host, port) in [
            ("", 22),
            ("127.0.0.1", 0),
            ("[127.0.0.1]", 2222),
            ("*.example.test", 22),
            ("a,b", 22),
            ("#comment", 22),
            ("host name", 22),
            ("127.0.0.1\n", 22),
        ] {
            assert!(
                known_hosts_host_pattern(host, port).is_err(),
                "expected rejection for {host:?}:{port}"
            );
        }
    }
}
