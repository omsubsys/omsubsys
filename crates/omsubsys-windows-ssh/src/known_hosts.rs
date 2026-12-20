//! OpenSSH `known_hosts` pattern, formatting and strict validation helpers.
//!
//! The adapter never enables trust-on-first-use (`accept-new`). Host keys are
//! read from dedicated per-machine/per-VM files populated by provisioning or
//! the user's existing `known_hosts`, and verification uses
//! `StrictHostKeyChecking=yes`.

use crate::error::SshError;

/// Format the OpenSSH `known_hosts` host pattern for a host and port.
///
/// Port 22 uses the bare host (bracketed IPv6 literals are unwrapped); other
/// ports use `[host]:port`.
pub fn host_pattern(host: &str, port: u16) -> Result<String, SshError> {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed.len() > 255
        || trimmed
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || trimmed.contains('@')
        || trimmed.contains(',')
    {
        return Err(SshError::InvalidEndpoint(format!(
            "invalid host for known_hosts: {host:?}"
        )));
    }
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(trimmed);
    if bare.is_empty() {
        return Err(SshError::InvalidEndpoint(format!(
            "invalid host for known_hosts: {host:?}"
        )));
    }
    if port == 22 {
        Ok(bare.to_owned())
    } else {
        Ok(format!("[{bare}]:{port}"))
    }
}

/// Validate a pattern produced by [`host_pattern`] or a user known_hosts file.
fn validate_pattern(pattern: &str) -> Result<(), SshError> {
    if pattern.is_empty()
        || pattern.len() > 4096
        || pattern.starts_with('#')
        || pattern.starts_with('@')
        || pattern.chars().any(|character| {
            character.is_whitespace() || character.is_control() || character == '\0'
        })
    {
        return Err(SshError::InvalidEndpoint(format!(
            "invalid known_hosts host pattern: {pattern:?}"
        )));
    }
    Ok(())
}

/// Validate an OpenSSH public key algorithm token used in known_hosts lines.
fn accepted_key_type(key_type: &str) -> bool {
    matches!(
        key_type,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
            | "sk-ssh-ed25519@openssh.com"
            | "sk-ecdsa-sha2-nistp256@openssh.com"
    )
}

/// Build one pinned known_hosts line from a host, port, key type and base64 key.
pub fn format_known_hosts_entry(
    host: &str,
    port: u16,
    key_type: &str,
    public_key_base64: &str,
) -> Result<String, SshError> {
    let pattern = host_pattern(host, port)?;
    if !accepted_key_type(key_type) {
        return Err(SshError::InvalidEndpoint(format!(
            "unsupported known_hosts key type: {key_type}"
        )));
    }
    if public_key_base64.is_empty()
        || public_key_base64.len() > 16 * 1024
        || !public_key_base64
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
    {
        return Err(SshError::InvalidEndpoint(
            "invalid base64 key in known_hosts entry".into(),
        ));
    }
    Ok(format!("{pattern} {key_type} {public_key_base64}"))
}

/// Validate contents written to a pinned known_hosts file.
///
/// Comments and blank lines are accepted; each entry must have at least three
/// whitespace-separated fields with an accepted key algorithm, no NULs or
/// control characters other than newlines/tabs/CR, and a base64 key token.
pub fn validate_known_hosts_contents(contents: &str) -> Result<usize, SshError> {
    if contents.contains('\0')
        || contents
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(SshError::InvalidEndpoint(
            "known_hosts contents contain NUL or control characters".into(),
        ));
    }
    let mut entries = 0usize;
    for (index, raw) in contents.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 3 {
            return Err(SshError::InvalidEndpoint(format!(
                "known_hosts line {} must contain host pattern, key type and key",
                index + 1
            )));
        }
        let (pattern, key_type, key) = if let Some(stripped) = fields[0].strip_prefix('@') {
            // Markers (@cert-authority, @revoked) are followed by the pattern.
            if stripped.is_empty() || fields.len() < 4 {
                return Err(SshError::InvalidEndpoint(format!(
                    "known_hosts line {} has an incomplete marker entry",
                    index + 1
                )));
            }
            (fields[1], fields[2], fields[3])
        } else {
            (fields[0], fields[1], fields[2])
        };
        validate_pattern(pattern)?;
        if !accepted_key_type(key_type) {
            return Err(SshError::InvalidEndpoint(format!(
                "known_hosts line {} has unsupported key type {key_type}",
                index + 1
            )));
        }
        if key.is_empty()
            || key.len() > 16 * 1024
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        {
            return Err(SshError::InvalidEndpoint(format!(
                "known_hosts line {} has an invalid key payload",
                index + 1
            )));
        }
        entries += 1;
    }
    if entries == 0 {
        return Err(SshError::InvalidEndpoint(
            "known_hosts contents have no host key entries".into(),
        ));
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_patterns_match_openssh_rules() {
        assert_eq!(host_pattern("example.com", 22).unwrap(), "example.com");
        assert_eq!(
            host_pattern("example.com", 2222).unwrap(),
            "[example.com]:2222"
        );
        assert_eq!(host_pattern("127.0.0.1", 2222).unwrap(), "[127.0.0.1]:2222");
        assert_eq!(host_pattern("[fd00::1]", 22).unwrap(), "fd00::1");
        assert_eq!(host_pattern("fd00::1", 2222).unwrap(), "[fd00::1]:2222");
        for bad in ["", "two words", "user@host", "a,b", "line\nbreak"] {
            assert!(host_pattern(bad, 22).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn pinned_entries_validate_and_reject_injection_or_unsupported_keys() {
        let line = format_known_hosts_entry(
            "127.0.0.1",
            2222,
            "ssh-ed25519",
            "AAAAC3NzaC1lZDI1NTE5AAAAIA==",
        )
        .unwrap();
        assert_eq!(
            line,
            "[127.0.0.1]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA=="
        );
        assert_eq!(
            validate_known_hosts_contents(&format!("# generated\n\n{line}\n")).unwrap(),
            1
        );
        assert_eq!(
            validate_known_hosts_contents(
                "@cert-authority *.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n"
            )
            .unwrap(),
            1
        );
        for bad in [
            "",
            "# only a comment\n",
            "host ssh-ed25519\n",
            "host ssh-dss AAAA\n",
            "host ssh-ed25519 notbase64!\n",
            "host ssh-ed25519 AAAA\0evil",
            "two words\n",
        ] {
            assert!(
                validate_known_hosts_contents(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        assert!(format_known_hosts_entry("host", 22, "ssh-rsa", "bad key").is_err());
        assert!(format_known_hosts_entry("host", 22, "ssh-dss", "AAAA").is_err());
    }
}
