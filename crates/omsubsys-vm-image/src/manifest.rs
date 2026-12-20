//! Signed manifest fetching, verification, policy checks and architecture
//! selection. Contract validation/signature semantics live in
//! `omsubsys-vm-contract`; this module only adds delivery-level checks.

use std::io::Read;

use omsubsys_vm_contract::{
    Architecture, BaseImageRef, ContractError, MAX_IMAGE_SIZE_BYTES, Manifest, SignedManifest,
    TrustedKeys,
};

use crate::cancel::CancelToken;
use crate::error::ImageError;
use crate::retry::{RetryPolicy, is_transient_status, sleep_cancellable};
use crate::transport::Transport;
use crate::version::compare_versions;

/// Maximum accepted signed manifest document size (release notes are capped at
/// 16 KiB by the contract; 256 KiB leaves generous room for formatting).
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;

/// Delivery-side manifest policy: anti-rollback floor, revocation lists and a
/// download size cap. Trusted keys themselves are supplied separately via the
/// contract [`TrustedKeys`] store, which is the root of key rotation/revocation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ManifestPolicy {
    /// Reject manifests whose `image_version` sorts below this version.
    pub minimum_image_version: Option<String>,
    /// Reject manifests whose `image_version` equals any listed value.
    pub revoked_image_versions: Vec<String>,
    /// Reject manifests whose architecture entries include any listed SHA-256.
    pub revoked_sha256: Vec<String>,
    /// Maximum accepted per-image `size_bytes`; defaults to the contract cap
    /// (`MAX_IMAGE_SIZE_BYTES`, 512 GiB) when `None`.
    pub max_image_bytes: Option<u64>,
}

impl ManifestPolicy {
    fn check(&self, manifest: &Manifest) -> Result<(), ImageError> {
        if let Some(minimum) = &self.minimum_image_version
            && !minimum.is_empty()
            && compare_versions(&manifest.image_version, minimum).is_lt()
        {
            return Err(ImageError::ManifestPolicyViolation(format!(
                "image_version `{}` is older than minimum accepted `{minimum}`",
                manifest.image_version
            )));
        }
        if self
            .revoked_image_versions
            .iter()
            .any(|version| version == &manifest.image_version)
        {
            return Err(ImageError::ManifestPolicyViolation(format!(
                "image_version `{}` is revoked",
                manifest.image_version
            )));
        }
        let max_bytes = self
            .max_image_bytes
            .unwrap_or(MAX_IMAGE_SIZE_BYTES)
            .min(MAX_IMAGE_SIZE_BYTES);
        for (architecture, image) in manifest.architectures.iter() {
            if self
                .revoked_sha256
                .iter()
                .any(|sha256| sha256 == &image.sha256)
            {
                return Err(ImageError::ManifestPolicyViolation(format!(
                    "{architecture} image sha256 `{}` is revoked",
                    image.sha256
                )));
            }
            if image.size_bytes > max_bytes {
                return Err(ImageError::ManifestPolicyViolation(format!(
                    "{architecture} image size {} bytes exceeds policy maximum {max_bytes} bytes",
                    image.size_bytes
                )));
            }
        }
        Ok(())
    }
}

/// A manifest whose Ed25519 signature and contract validation passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedManifest {
    manifest: Manifest,
    key_id: String,
}

impl VerifiedManifest {
    /// Parse and verify signed manifest JSON against `trusted`, then apply
    /// `policy`.
    pub fn from_json(
        json: &[u8],
        trusted: &TrustedKeys,
        policy: &ManifestPolicy,
    ) -> Result<Self, ImageError> {
        let signed = SignedManifest::parse(json).map_err(map_contract_error)?;
        signed.verify(trusted).map_err(map_contract_error)?;
        policy.check(&signed.manifest)?;
        Ok(Self {
            manifest: signed.manifest,
            key_id: signed.signature.key_id,
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Trusted key id that signed this manifest.
    pub fn signing_key_id(&self) -> &str {
        &self.key_id
    }

    pub fn image_version(&self) -> &str {
        &self.manifest.image_version
    }

    /// Select and pin the base image for a contract architecture without a
    /// host architecture check (used for explicit cross-architecture tooling).
    pub fn select_image(&self, architecture: Architecture) -> Result<BaseImageRef, ImageError> {
        select_image(&self.manifest, architecture)
    }

    /// Select the base image for the host architecture, rejecting a requested
    /// architecture that does not match the Windows host architecture.
    pub fn select_for_host(&self, requested: Architecture) -> Result<BaseImageRef, ImageError> {
        select_image_for_host(&self.manifest, requested)
    }

    /// Select the base image for the detected host architecture.
    pub fn select_host_image(&self) -> Result<BaseImageRef, ImageError> {
        select_host_image(&self.manifest)
    }
}

/// Parse, verify and policy-check signed manifest JSON.
pub fn parse_verified_manifest(
    json: &[u8],
    trusted: &TrustedKeys,
    policy: &ManifestPolicy,
) -> Result<VerifiedManifest, ImageError> {
    VerifiedManifest::from_json(json, trusted, policy)
}

/// Fetch a signed manifest over `transport`, verify its signature and apply
/// `policy`. Transient transport errors and transient HTTP statuses are
/// retried with backoff; cancellation stops before the next attempt.
pub fn fetch_verified_manifest(
    transport: &dyn Transport,
    url: &str,
    trusted: &TrustedKeys,
    policy: &ManifestPolicy,
    retry: &RetryPolicy,
    cancel: &CancelToken,
) -> Result<VerifiedManifest, ImageError> {
    let max_attempts = retry.max_attempts();
    let mut failures = 0u32;
    loop {
        if cancel.is_cancelled() {
            return Err(ImageError::Cancelled);
        }
        match fetch_manifest_once(transport, url, cancel) {
            Ok(FetchAttempt::Complete(json)) => {
                return VerifiedManifest::from_json(&json, trusted, policy);
            }
            Ok(FetchAttempt::Retry(message)) => {
                failures += 1;
                if failures >= max_attempts {
                    return Err(ImageError::RetryExhausted {
                        attempts: max_attempts,
                        last: message,
                    });
                }
                if !sleep_cancellable(retry.backoff_for(failures), cancel) {
                    return Err(ImageError::Cancelled);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

enum FetchAttempt {
    Complete(Vec<u8>),
    Retry(String),
}

fn fetch_manifest_once(
    transport: &dyn Transport,
    url: &str,
    cancel: &CancelToken,
) -> Result<FetchAttempt, ImageError> {
    let response = match transport.get(url, None) {
        Ok(response) => response,
        Err(error) if error.is_transient() => {
            return Ok(FetchAttempt::Retry(error.to_string()));
        }
        Err(error) => {
            return Err(ImageError::Http {
                status: None,
                message: error.to_string(),
            });
        }
    };
    if response.status == 200 {
        // Read below.
    } else if is_transient_status(response.status) {
        return Ok(FetchAttempt::Retry(format!(
            "HTTP {} while fetching manifest",
            response.status
        )));
    } else {
        return Err(ImageError::Http {
            status: Some(response.status),
            message: format!("HTTP {} while fetching manifest", response.status),
        });
    }

    let mut body = response.body;
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(ImageError::Cancelled);
        }
        match body.read(&mut buffer) {
            Ok(0) => return Ok(FetchAttempt::Complete(bytes)),
            Ok(read) => {
                if bytes.len().saturating_add(read) > MAX_MANIFEST_BYTES {
                    return Err(ImageError::InvalidManifest(format!(
                        "manifest exceeds {MAX_MANIFEST_BYTES} bytes"
                    )));
                }
                bytes.extend_from_slice(&buffer[..read]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Ok(FetchAttempt::Retry(format!(
                    "manifest read interrupted: {error}"
                )));
            }
        }
    }
}

/// Select and validate the base image reference for `architecture`.
pub fn select_image(
    manifest: &Manifest,
    architecture: Architecture,
) -> Result<BaseImageRef, ImageError> {
    BaseImageRef::from_manifest(manifest, architecture).map_err(map_contract_error)
}

/// Select the base image only when `requested` matches the host architecture.
pub fn select_image_for_host(
    manifest: &Manifest,
    requested: Architecture,
) -> Result<BaseImageRef, ImageError> {
    let host = native_host_architecture()
        .ok_or_else(|| ImageError::UnsupportedArchitecture(std::env::consts::ARCH.to_owned()))?;
    if requested != host {
        return Err(ImageError::WrongArchitecture { requested, host });
    }
    select_image(manifest, requested)
}

/// Detect the host architecture and select its base image.
pub fn select_host_image(manifest: &Manifest) -> Result<BaseImageRef, ImageError> {
    let host = native_host_architecture()
        .ok_or_else(|| ImageError::UnsupportedArchitecture(std::env::consts::ARCH.to_owned()))?;
    select_image(manifest, host)
}

/// Native Windows host architecture.
///
/// On Windows an x64 process running under ARM64 emulation sees
/// `std::env::consts::ARCH == "x86_64"`, but Hyper-V can only boot the ARM64
/// guest. `PROCESSOR_ARCHITEW6432` / `PROCESSOR_ARCHITECTURE` report the
/// native machine architecture, so prefer those values on Windows.
pub fn native_host_architecture() -> Option<Architecture> {
    #[cfg(windows)]
    {
        for variable in ["PROCESSOR_ARCHITEW6432", "PROCESSOR_ARCHITECTURE"] {
            if let Ok(value) = std::env::var(variable) {
                match value.to_ascii_uppercase().as_str() {
                    "ARM64" | "ARM64EC" => return Some(Architecture::Aarch64),
                    "AMD64" | "X86_64" => return Some(Architecture::X86_64),
                    _ => {}
                }
            }
        }
    }
    Architecture::host()
}

fn map_contract_error(error: ContractError) -> ImageError {
    match error {
        ContractError::SignatureVerificationFailed => ImageError::InvalidSignature,
        ContractError::UnknownSigningKey(key_id) => ImageError::UnknownKey(key_id),
        other => ImageError::InvalidManifest(other.to_string()),
    }
}
