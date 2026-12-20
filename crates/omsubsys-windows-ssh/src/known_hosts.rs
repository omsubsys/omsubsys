//! OpenSSH `known_hosts` pattern, formatting and strict validation helpers.
//!
//! The adapter never enables trust-on-first-use (`accept-new`). Host keys are
//! read from dedicated per-machine/per-VM files populated by provisioning or
//! the user's existing `known_hosts`, and verification uses
//! `StrictHostKeyChecking=yes`. Pinned files written by this crate reject
//! trust-broadening patterns (wildcards, comma lists, hashed hosts and
//! `@cert-authority`/`@revoked` markers) and can be checked against the
//! endpoint's exact expected host pattern.

use crate::error::SshError;

/// Format the OpenSSH `known_hosts` host pattern for a host and port.
///
/// Port 22 uses the bare host (bracketed IPv6 literals are unwrapped); other
/// ports use `[host]:port`.
pub fn host_pattern(host: &str, port: u16) -> Result<String, SshError> {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed.len() > 255
        || trimmed.chars().any(|character| {
            character.is_whitespace()
                || character.is_control()
                || matches!(
                    character,
                    '\0' | '@' | ',' | '*' | '?' | '!' | '|' | '#' | '%'
                )
        })
    {
        return Err(SshError::InvalidEndpoint(format!(
            "invalid host for known_hosts: {host:?}"
        )));
    }
    let bare = match (trimmed.strip_prefix('['), trimmed.strip_suffix(']')) {
        (Some(stripped), Some(_)) => stripped.strip_suffix(']').ok_or_else(|| {
            SshError::InvalidEndpoint(format!("invalid host for known_hosts: {host:?}"))
        })?,
        (None, None) if !trimmed.contains(['[', ']']) => trimmed,
        _ => {
            return Err(SshError::InvalidEndpoint(format!(
                "invalid host for known_hosts: {host:?}"
            )));
        }
    };
    if bare.is_empty() || bare.contains(['[', ']']) {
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

/// Validate a single exact, non-trust-broadening pinned host pattern.
fn validate_pinned_pattern(pattern: &str) -> Result<(), SshError> {
    if pattern.is_empty()
        || pattern.len() > 4096
        || pattern.starts_with('#')
        || pattern.starts_with('@')
        || pattern.chars().any(|character| {
            character.is_whitespace()
                || character.is_control()
                || matches!(character, '\0' | '*' | '?' | '!' | ',' | '|')
        })
    {
        return Err(SshError::InvalidEndpoint(format!(
            "invalid or trust-broadening known_hosts host pattern: {pattern:?}"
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

fn validate_key_payload(key: &str) -> Result<(), SshError> {
    if key.is_empty()
        || key.len() > 16 * 1024
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
    {
        return Err(SshError::InvalidEndpoint(
            "invalid base64 key in known_hosts entry".into(),
        ));
    }
    Ok(())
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
    validate_key_payload(public_key_base64)?;
    Ok(format!("{pattern} {key_type} {public_key_base64}"))
}

fn parse_pinned_pattern(raw: &str, line_number: usize) -> Result<Option<&str>, SshError> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let fields = line.split_whitespace().collect::<Vec<_>>();
    if fields[0].starts_with('@') {
        return Err(SshError::InvalidEndpoint(format!(
            "known_hosts line {line_number} uses a trust marker/option, which is not allowed for pinned hosts"
        )));
    }
    if fields.len() < 3 {
        return Err(SshError::InvalidEndpoint(format!(
            "known_hosts line {line_number} must contain host pattern, key type and key"
        )));
    }
    let (pattern, key_type, key) = (fields[0], fields[1], fields[2]);
    validate_pinned_pattern(pattern)?;
    if !accepted_key_type(key_type) {
        return Err(SshError::InvalidEndpoint(format!(
            "known_hosts line {line_number} has unsupported key type {key_type}"
        )));
    }
    validate_key_payload(key)?;
    Ok(Some(pattern))
}

/// Validate contents written to a pinned known_hosts file.
///
/// Comments and blank lines are accepted; every entry must use an exact
/// non-wildcard host pattern (no `*`, `?`, `!`, `,`, hashed `|1|` hosts or
/// `@cert-authority`/`@revoked` markers), an accepted key algorithm, and a
/// base64 key token. NULs and control characters other than newlines/tabs/CR
/// are rejected.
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
        if parse_pinned_pattern(raw, index + 1)?.is_some() {
            entries += 1;
        }
    }
    if entries == 0 {
        return Err(SshError::InvalidEndpoint(
            "known_hosts contents have no host key entries".into(),
        ));
    }
    Ok(entries)
}

/// Validate pinned known_hosts contents and require every entry to match the
/// exact expected host/alias pattern (for example `[127.0.0.1]:2222` or
/// `[omsubsys-vm-<workspace>]:2222`).
pub fn validate_known_hosts_for_pattern(
    contents: &str,
    expected_pattern: &str,
) -> Result<usize, SshError> {
    validate_pinned_pattern(expected_pattern)?;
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
        let Some(pattern) = parse_pinned_pattern(raw, index + 1)? else {
            continue;
        };
        if pattern != expected_pattern {
            return Err(SshError::InvalidEndpoint(format!(
                "known_hosts line {} pattern {:?} does not match expected host/alias pattern {expected_pattern:?}",
                index + 1,
                pattern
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
    fn host_patterns_match_openssh_rules_and_reject_trust_broadening() {
        assert_eq!(host_pattern("example.com", 22).unwrap(), "example.com");
        assert_eq!(
            host_pattern("example.com", 2222).unwrap(),
            "[example.com]:2222"
        );
        assert_eq!(host_pattern("127.0.0.1", 2222).unwrap(), "[127.0.0.1]:2222");
        assert_eq!(host_pattern("[fd00::1]", 22).unwrap(), "fd00::1");
        assert_eq!(host_pattern("fd00::1", 2222).unwrap(), "[fd00::1]:2222");
        for bad in [
            "",
            "two words",
            "user@host",
            "a,b",
            "*.example.com",
            "host?",
            "!host",
            "|1|hash",
            "#comment",
            "line\nbreak",
            "[bad",
            "bad]",
        ] {
            assert!(host_pattern(bad, 22).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn pinned_entries_validate_and_reject_injection_broadening_or_unsupported_keys() {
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
            validate_known_hosts_for_pattern(&format!("{line}\n"), "[127.0.0.1]:2222").unwrap(),
            1
        );
        assert!(
            validate_known_hosts_for_pattern(&format!("{line}\n"), "[127.0.0.1]:2200").is_err()
        );
        assert!(validate_known_hosts_for_pattern(&format!("{line}\n"), "*.example.com").is_err());
        for bad in [
            "",
            "# only a comment\n",
            "host ssh-ed25519\n",
            "host ssh-dss AAAA\n",
            "host ssh-ed25519 notbase64!\n",
            "host ssh-ed25519 AAAA\0evil",
            "two words\n",
            "*.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "host? ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "!host ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "host1,host2 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "|1|hash==|salt== ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "@cert-authority *.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "@revoked host ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "cert-authority *.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
        ] {
            assert!(
                validate_known_hosts_contents(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        assert!(format_known_hosts_entry("*.example.com", 22, "ssh-ed25519", "AAAA").is_err());
        assert!(format_known_hosts_entry("host", 22, "ssh-rsa", "bad key").is_err());
        assert!(format_known_hosts_entry("host", 22, "ssh-dss", "AAAA").is_err());
    }
}
