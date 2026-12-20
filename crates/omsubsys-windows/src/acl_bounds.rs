//! Pure byte-layout bounds checks for Windows ACLs, ACEs and SIDs.
//!
//! These checks run before any `ACCESS_ALLOWED_ACE` cast or SID API call so a
//! malformed security descriptor cannot cause an out-of-bounds read. They are
//! platform-neutral so truncation/malformed-layout tests run on every host.

use std::io;

pub(crate) const ACL_HEADER_SIZE: usize = 8;
pub(crate) const ACE_HEADER_SIZE: usize = 4;
const SID_HEADER_SIZE: usize = 8;
const SID_MAX_SUB_AUTHORITIES: u8 = 15;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

/// One validated ACE inside an ACL byte slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AceSpan {
    pub(crate) ace_type: u8,
    pub(crate) ace_flags: u8,
    /// Offset of the SID from the start of the ACL bytes.
    pub(crate) sid_offset: Option<usize>,
    /// Maximum valid SID byte length inside the ACE.
    pub(crate) sid_capacity: usize,
    /// SID byte length from its header fields (0 for non-allow ACEs).
    pub(crate) sid_length: usize,
}

/// Parse and bounds-check every ACE in `acl_bytes`.
///
/// `allowed_ace_min_size` and `allowed_sid_offset` come from the real
/// `ACCESS_ALLOWED_ACE` layout (`size_of` / `offset_of!(SidStart)`), keeping
/// the pure parser aligned with the Win32 ABI.
pub(crate) fn parse_acl_aces(
    acl_bytes: &[u8],
    ace_count: u16,
    allowed_ace_min_size: usize,
    allowed_sid_offset: usize,
) -> io::Result<Vec<AceSpan>> {
    if acl_bytes.len() < ACL_HEADER_SIZE {
        return Err(io::Error::other("truncated ACL header"));
    }
    let mut offset = ACL_HEADER_SIZE;
    let mut spans = Vec::with_capacity(ace_count as usize);
    for index in 0..ace_count {
        let header_end = offset
            .checked_add(ACE_HEADER_SIZE)
            .filter(|end| *end <= acl_bytes.len())
            .ok_or_else(|| io::Error::other(format!("truncated ACL entry {index} header")))?;
        let ace_type = acl_bytes[offset];
        let ace_flags = acl_bytes[offset + 1];
        let ace_size = usize::from(u16::from_le_bytes([
            acl_bytes[offset + 2],
            acl_bytes[offset + 3],
        ]));
        if ace_size < ACE_HEADER_SIZE {
            return Err(io::Error::other(format!(
                "ACL entry {index} size is smaller than its header"
            )));
        }
        let end = offset
            .checked_add(ace_size)
            .filter(|end| *end <= acl_bytes.len())
            .ok_or_else(|| io::Error::other(format!("ACL entry {index} exceeds ACL bounds")))?;
        debug_assert!(end >= header_end);
        let (sid_offset, sid_capacity, sid_length) = if ace_type == ACCESS_ALLOWED_ACE_TYPE {
            if ace_size < allowed_ace_min_size || allowed_sid_offset > ace_size {
                return Err(io::Error::other(format!(
                    "ACL entry {index} is too small for an access-allowed ACE"
                )));
            }
            let sid_start = offset
                .checked_add(allowed_sid_offset)
                .filter(|start| *start <= end)
                .ok_or_else(|| {
                    io::Error::other(format!("ACL entry {index} SID offset overflow"))
                })?;
            let sid_bytes = &acl_bytes[sid_start..end];
            let sid_length = validate_sid_bounds(sid_bytes)?;
            (Some(sid_start), sid_bytes.len(), sid_length)
        } else {
            (None, 0, 0)
        };
        spans.push(AceSpan {
            ace_type,
            ace_flags,
            sid_offset,
            sid_capacity,
            sid_length,
        });
        offset = end;
    }
    Ok(spans)
}

/// Validate the SID header and sub-authority array fit inside `sid_bytes`.
fn validate_sid_bounds(sid_bytes: &[u8]) -> io::Result<usize> {
    if sid_bytes.len() < SID_HEADER_SIZE {
        return Err(io::Error::other("truncated SID header"));
    }
    if sid_bytes[0] != 1 {
        return Err(io::Error::other("unsupported SID revision"));
    }
    let sub_authorities = sid_bytes[1];
    if sub_authorities > SID_MAX_SUB_AUTHORITIES {
        return Err(io::Error::other("invalid SID sub-authority count"));
    }
    let length = SID_HEADER_SIZE + usize::from(sub_authorities) * 4;
    if length > sid_bytes.len() {
        return Err(io::Error::other("SID exceeds ACE bounds"));
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(sub_authorities: &[u32]) -> Vec<u8> {
        let mut value = vec![1, sub_authorities.len() as u8, 0, 0, 0, 0, 0, 5];
        for authority in sub_authorities {
            value.extend_from_slice(&authority.to_le_bytes());
        }
        value
    }

    fn allowed_ace(flags: u8, sid_bytes: &[u8]) -> Vec<u8> {
        let size = 8 + sid_bytes.len();
        let mut ace = vec![0, flags];
        ace.extend_from_slice(&(size as u16).to_le_bytes());
        ace.extend_from_slice(&0u32.to_le_bytes());
        ace.extend_from_slice(sid_bytes);
        ace
    }

    fn acl(aces: &[Vec<u8>], ace_count: u16) -> Vec<u8> {
        let total = ACL_HEADER_SIZE + aces.iter().map(Vec::len).sum::<usize>();
        let mut bytes = vec![2, 0, 0, 0, 0, 0, 0, 0];
        bytes[2..4].copy_from_slice(&(total as u16).to_le_bytes());
        bytes[4..6].copy_from_slice(&ace_count.to_le_bytes());
        for ace in aces {
            bytes.extend_from_slice(ace);
        }
        bytes
    }

    #[test]
    fn parses_valid_allow_and_non_allow_aces_within_bounds() {
        let system = sid(&[18]);
        let allow = allowed_ace(0, &system);
        let audit = vec![2, 0, 4, 0];
        let bytes = acl(&[allow.clone(), audit], 2);
        let spans = parse_acl_aces(&bytes, 2, 12, 8).unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].ace_type, 0);
        assert_eq!(spans[0].ace_flags, 0);
        assert_eq!(spans[0].sid_offset, Some(8 + 8));
        assert_eq!(spans[0].sid_capacity, system.len());
        assert_eq!(spans[0].sid_length, system.len());
        assert_eq!(spans[1].ace_type, 2);
        assert_eq!(spans[1].sid_offset, None);
        assert_eq!(spans[1].sid_capacity, 0);
        assert_eq!(spans[1].sid_length, 0);
    }

    #[test]
    fn rejects_truncated_and_malformed_acl_ace_and_sid_layouts() {
        let valid = acl(&[allowed_ace(0, &sid(&[18]))], 1);
        assert!(parse_acl_aces(&valid[..7], 1, 12, 8).is_err());

        // Truncated ACE header (ACL reserved header only).
        let trunc_ace = acl(&[], 1);
        assert!(parse_acl_aces(&trunc_ace, 1, 12, 8).is_err());

        // ACE size smaller than the ACE header.
        let mut small = acl(&[vec![0, 0, 3, 0, 0]], 1);
        assert!(parse_acl_aces(&small, 1, 12, 8).is_err());
        small.truncate(ACL_HEADER_SIZE + 4);
        assert!(parse_acl_aces(&small, 1, 12, 8).is_err());

        // ACE size larger than the ACL bytes.
        let mut overflow = acl(&[allowed_ace(0, &sid(&[18]))], 1);
        overflow.truncate(overflow.len() - 1);
        assert!(parse_acl_aces(&overflow, 1, 12, 8).is_err());

        // Access-allowed ACE smaller than ACCESS_ALLOWED_ACE.
        let too_small_ace = acl(&[vec![0, 0, 8, 0, 0, 0, 0, 0]], 1);
        assert!(parse_acl_aces(&too_small_ace, 1, 12, 8).is_err());

        // SID offset beyond the ACE (invalid layout parameters).
        let valid_ace = acl(&[allowed_ace(0, &sid(&[18]))], 1);
        assert!(parse_acl_aces(&valid_ace, 1, 12, 64).is_err());

        // Truncated SID header.
        let mut short_sid = allowed_ace(0, &sid(&[18]));
        short_sid.truncate(8 + 4);
        short_sid[2..4].copy_from_slice(&(12u16).to_le_bytes());
        let short_acl = acl(&[short_sid], 1);
        assert!(parse_acl_aces(&short_acl, 1, 12, 8).is_err());

        // Unsupported SID revision.
        let mut bad_rev = sid(&[18]);
        bad_rev[0] = 2;
        assert!(parse_acl_aces(&acl(&[allowed_ace(0, &bad_rev)], 1), 1, 12, 8).is_err());

        // Too many SID sub-authorities.
        let mut too_many = sid(&[18]);
        too_many[1] = 16;
        assert!(parse_acl_aces(&acl(&[allowed_ace(0, &too_many)], 1), 1, 12, 8).is_err());

        // SID claims two sub-authorities but only one fits in the ACE.
        let mut bad_len = sid(&[18]);
        bad_len[1] = 2;
        assert!(parse_acl_aces(&acl(&[allowed_ace(0, &bad_len)], 1), 1, 12, 8).is_err());

        // ACE count larger than the bytes present.
        assert!(parse_acl_aces(&valid, 2, 12, 8).is_err());
    }
}
