//! Small, dependency-free validators shared by the contract modules.

use crate::error::ContractError;

pub(crate) fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn decode_lower_hex_fixed<const N: usize>(
    value: &str,
    field: &'static str,
) -> Result<[u8; N], ContractError> {
    if !is_lower_hex(value, N * 2) {
        return Err(ContractError::InvalidField {
            field,
            reason: format!("expected {} lowercase hexadecimal characters", N * 2),
        });
    }
    let bytes = value.as_bytes();
    let mut out = [0u8; N];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = (hex_nibble(bytes[index * 2]) << 4) | hex_nibble(bytes[index * 2 + 1]);
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => unreachable!("hex validated before decoding"),
    }
}

pub(crate) fn encode_lower_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn validate_sha256(value: &str) -> Result<(), ContractError> {
    if is_lower_hex(value, 64) {
        Ok(())
    } else {
        Err(ContractError::InvalidSha256(format!(
            "expected 64 lowercase hexadecimal characters, got `{value}`"
        )))
    }
}

pub(crate) fn validate_release_notes(value: &str, max_len: usize) -> Result<(), ContractError> {
    if value.trim().is_empty() {
        return Err(ContractError::InvalidField {
            field: "release_notes",
            reason: "must not be empty".into(),
        });
    }
    if value.len() > max_len {
        return Err(ContractError::InvalidField {
            field: "release_notes",
            reason: format!("must be at most {max_len} bytes"),
        });
    }
    if value
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        return Err(ContractError::InvalidField {
            field: "release_notes",
            reason: "must not contain control characters other than newline and tab".into(),
        });
    }
    Ok(())
}

/// Validate a canonical lowercase UUID v4 string (`8-4-4-4-12`).
pub(crate) fn validate_provisioning_id(value: &str) -> Result<(), ContractError> {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return Err(ContractError::InvalidProvisioningId(
            "expected a 36-character hyphenated UUID v4".into(),
        ));
    }
    for (index, &byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if byte != b'-' {
                    return Err(ContractError::InvalidProvisioningId(
                        "expected hyphens at UUID group boundaries".into(),
                    ));
                }
            }
            _ => {
                if !matches!(byte, b'0'..=b'9' | b'a'..=b'f') {
                    return Err(ContractError::InvalidProvisioningId(
                        "expected lowercase hexadecimal UUID characters".into(),
                    ));
                }
            }
        }
    }
    if bytes[14] != b'4' {
        return Err(ContractError::InvalidProvisioningId(
            "expected UUID version 4".into(),
        ));
    }
    if !matches!(bytes[19], b'8' | b'9' | b'a' | b'b') {
        return Err(ContractError::InvalidProvisioningId(
            "expected RFC 4122 UUID variant bits".into(),
        ));
    }
    Ok(())
}

pub(crate) fn is_valid_key_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && matches!(bytes[0], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9')
        && bytes.iter().all(
            |byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'),
        )
}

pub(crate) fn is_valid_image_version(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && matches!(bytes[0], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9')
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'+' | b'_' | b'-'))
}

pub(crate) fn is_valid_guest_username(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=31).contains(&bytes.len())
        && matches!(bytes[0], b'a'..=b'z' | b'_')
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
        && value != "root"
}

pub(crate) fn is_valid_hostname(value: &str) -> bool {
    let bytes = value.as_bytes();
    if !(1..=63).contains(&bytes.len()) {
        return false;
    }
    if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
        return false;
    }
    bytes
        .iter()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// Validate the single-line, printable-only fields used by signal messages.
pub(crate) fn is_clean_message(value: &str, max_len: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_len && !value.chars().any(|ch| ch.is_control())
}

pub(crate) fn is_valid_signal_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// Validate a UTC RFC 3339 timestamp of the form `YYYY-MM-DDTHH:MM:SSZ`.
pub(crate) fn is_rfc3339_utc(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 20 {
        return false;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let mut out = 0u32;
        for &byte in &bytes[range] {
            if !byte.is_ascii_digit() {
                return None;
            }
            out = out * 10 + u32::from(byte - b'0');
        }
        Some(out)
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(0..4),
        digits(5..7),
        digits(8..10),
        digits(11..13),
        digits(14..16),
        digits(17..19),
    ) else {
        return false;
    };
    (1970..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}
