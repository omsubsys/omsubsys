//! Immutable base VHDX and per-VM differencing disk contract.
//!
//! The downloaded factory image is stored once under a content-addressed
//! immutable name (`<sha256>.vhdx`). Each VM owns a separate differencing
//! VHDX whose parent is that immutable base. Neither this crate nor its
//! consumers may write to, truncate, rename in place, mount read-write or
//! otherwise mutate the base file; the base is re-verified against its
//! manifest SHA-256 before a differencing disk is created.

use serde::{Deserialize, Serialize};

use crate::error::ContractError;
use crate::manifest::{Architecture, Manifest, validate_download_url, validate_image_size};
use crate::text::{is_valid_image_version, validate_sha256};

/// Immutable base image file name for a SHA-256 digest.
///
/// The base cache layout is `<cache>/base/<sha256>.vhdx`.
pub fn base_image_file_name(sha256: &str) -> Result<String, ContractError> {
    validate_sha256(sha256)?;
    Ok(format!("{sha256}.vhdx"))
}

/// Identity of the immutable base VHDX pinned from a verified manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseImageRef {
    pub image_version: String,
    pub architecture: Architecture,
    pub download_url: String,
    pub size_bytes: u64,
    pub sha256: String,
}

impl BaseImageRef {
    /// Pin the base image identity from a validated manifest entry.
    pub fn from_manifest(
        manifest: &Manifest,
        architecture: Architecture,
    ) -> Result<Self, ContractError> {
        manifest.validate()?;
        let image = manifest.image_for(architecture)?;
        Ok(Self {
            image_version: manifest.image_version.clone(),
            architecture,
            download_url: image.download_url.clone(),
            size_bytes: image.size_bytes,
            sha256: image.sha256.clone(),
        })
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        if !is_valid_image_version(&self.image_version) {
            return Err(ContractError::InvalidDiskSpec(
                "base image_version is invalid".into(),
            ));
        }
        validate_download_url(&self.download_url)?;
        validate_image_size(self.size_bytes)?;
        validate_sha256(&self.sha256)?;
        Ok(())
    }

    /// Expected immutable cache file name for this base.
    pub fn file_name(&self) -> Result<String, ContractError> {
        base_image_file_name(&self.sha256)
    }
}

/// Per-VM differencing disk that points at an immutable base VHDX.
///
/// The base file is never named as the child path, and the parent identity
/// must match the verified [`BaseImageRef`] exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DifferencingDiskSpec {
    pub vm_id: String,
    pub child_path: String,
    pub parent_path: String,
    pub parent_sha256: String,
    pub parent_size_bytes: u64,
}

impl DifferencingDiskSpec {
    /// Validate self-consistency without a base manifest reference.
    pub fn validate(&self) -> Result<(), ContractError> {
        if !is_valid_vm_id(&self.vm_id) {
            return Err(ContractError::InvalidDiskSpec(
                "vm_id must be 1-64 ASCII characters from [A-Za-z0-9._-], starting alphanumeric"
                    .into(),
            ));
        }
        validate_absolute_path("parent_path", &self.parent_path)?;
        validate_absolute_path("child_path", &self.child_path)?;
        validate_sha256(&self.parent_sha256)?;
        validate_image_size(self.parent_size_bytes)?;
        let parent_name = self.parent_path.rsplit(['/', '\\']).next().unwrap_or("");
        let expected_parent = base_image_file_name(&self.parent_sha256)?;
        if parent_name != expected_parent {
            return Err(ContractError::InvalidDiskSpec(format!(
                "parent_path file name must be `{expected_parent}`, got `{parent_name}`"
            )));
        }
        let child_name = self.child_path.rsplit(['/', '\\']).next().unwrap_or("");
        if child_name.is_empty() {
            return Err(ContractError::InvalidDiskSpec(
                "child_path must name a VHDX file".into(),
            ));
        }
        if normalized_path_eq(&self.child_path, &self.parent_path) {
            return Err(ContractError::InvalidDiskSpec(
                "child_path must not be the immutable base parent_path".into(),
            ));
        }
        if child_name.eq_ignore_ascii_case(&expected_parent) {
            return Err(ContractError::InvalidDiskSpec(
                "child_path must use a per-VM file name, not the immutable base file name".into(),
            ));
        }
        if !child_name.to_ascii_lowercase().ends_with(".vhdx") {
            return Err(ContractError::InvalidDiskSpec(
                "child_path must end in .vhdx".into(),
            ));
        }
        Ok(())
    }

    /// Validate the spec against the pinned base image it must use as parent.
    /// Parent paths use the canonical lowercase digest file name on every
    /// platform, matching the image cache layout.
    pub fn validate_against(&self, base: &BaseImageRef) -> Result<(), ContractError> {
        base.validate()?;
        self.validate()?;
        if self.parent_sha256 != base.sha256 {
            return Err(ContractError::InvalidDiskSpec(format!(
                "parent_sha256 does not match the pinned base (expected `{}`)",
                base.sha256
            )));
        }
        if self.parent_size_bytes != base.size_bytes {
            return Err(ContractError::InvalidDiskSpec(format!(
                "parent_size_bytes does not match the pinned base (expected {})",
                base.size_bytes
            )));
        }
        let expected_parent = base.file_name()?;
        let parent_name = self.parent_path.rsplit(['/', '\\']).next().unwrap_or("");
        if parent_name != expected_parent {
            return Err(ContractError::InvalidDiskSpec(format!(
                "parent_path must reference the immutable base `{expected_parent}`"
            )));
        }
        Ok(())
    }
}

fn is_valid_vm_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && matches!(bytes[0], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9')
        && bytes.iter().all(
            |byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'),
        )
}

fn validate_absolute_path(field: &'static str, path: &str) -> Result<(), ContractError> {
    let invalid = |reason: &str| ContractError::InvalidDiskSpec(format!("{field}: {reason}"));
    if path.is_empty() || path.len() > 4096 {
        return Err(invalid("must be 1-4096 bytes"));
    }
    if path.chars().any(char::is_control) {
        return Err(invalid("must not contain control characters"));
    }
    let normalized = path.replace('\\', "/");
    if normalized.starts_with("//?/") || normalized.starts_with("//./") {
        return Err(invalid("must not use a Windows device namespace"));
    }
    if !is_absolute_any(path) {
        return Err(invalid("must be an absolute path"));
    }
    if path
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .any(|segment| segment == "." || segment == "..")
    {
        return Err(invalid("must not contain `.` or `..` segments"));
    }
    Ok(())
}

/// Absolute path on either POSIX or Windows path syntax (the contract crate is
/// platform-neutral, while the Hyper-V backend runs on Windows).
fn is_absolute_any(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.first() == Some(&b'/') {
        return true;
    }
    if bytes.starts_with(b"\\\\") {
        return true;
    }
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn normalized_path_eq(left: &str, right: &str) -> bool {
    let normalize = |path: &str| {
        path.replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    normalize(left) == normalize(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn base() -> BaseImageRef {
        BaseImageRef {
            image_version: "2026.12.0".into(),
            architecture: Architecture::X86_64,
            download_url: "https://images.omsubsys.example/omarchy-2026.12.0-x86_64.vhdx".into(),
            size_bytes: 4_294_967_296,
            sha256: SHA.into(),
        }
    }

    fn spec() -> DifferencingDiskSpec {
        DifferencingDiskSpec {
            vm_id: "workspace-001".into(),
            child_path: r"C:\Users\scott\AppData\Local\omsubsys\vms\workspace-001\disk.vhdx".into(),
            parent_path: format!(r"C:\Users\scott\AppData\Local\omsubsys\base\{SHA}.vhdx"),
            parent_sha256: SHA.into(),
            parent_size_bytes: 4_294_967_296,
        }
    }

    #[test]
    fn valid_spec_matches_base() {
        let base = base();
        let spec = spec();
        assert_eq!(base_image_file_name(SHA).unwrap(), format!("{SHA}.vhdx"));
        base.validate().unwrap();
        spec.validate_against(&base).unwrap();
    }

    #[test]
    fn rejects_parent_mismatch_and_child_as_base() {
        let base = base();
        let mut bad_hash = spec();
        bad_hash.parent_sha256 = "f".repeat(64);
        assert!(bad_hash.validate_against(&base).is_err());

        let mut bad_size = spec();
        bad_size.parent_size_bytes += 1;
        assert!(bad_size.validate_against(&base).is_err());

        let mut child_is_base = spec();
        child_is_base.child_path = child_is_base.parent_path.clone();
        assert!(child_is_base.validate_against(&base).is_err());

        let mut trailing_slash = spec();
        trailing_slash.child_path.push('/');
        assert!(trailing_slash.validate_against(&base).is_err());
    }

    #[test]
    fn rejects_relative_or_traversal_paths() {
        let base = base();
        for path in [
            "relative/disk.vhdx",
            r"C:\vms\..\base\disk.vhdx",
            "/vms/./disk.vhdx",
        ] {
            let mut spec = spec();
            spec.child_path = path.into();
            assert!(
                spec.validate_against(&base).is_err(),
                "expected path rejection for {path}"
            );
        }
    }
}
