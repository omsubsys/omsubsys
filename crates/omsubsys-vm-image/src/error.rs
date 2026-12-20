//! Structured errors for manifest verification, download, verification and
//! activation of VM base images.

use std::fmt;
use std::path::PathBuf;

use omsubsys_vm_contract::Architecture;

/// Failure modes of VM base image delivery.
///
/// Every failure before activation leaves either no file or a resumable
/// `.part` staging file; the errors below identify whether retrying can help
/// and whether local state needs attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    /// The manifest was not valid JSON or violated the contract validation
    /// rules (schema version, fields, URL rules, compatibility, duplicate or
    /// missing architecture entries).
    InvalidManifest(String),
    /// The Ed25519 signature over the canonical manifest bytes did not verify.
    InvalidSignature,
    /// The manifest signature names a key id that is not in the trusted store.
    UnknownKey(String),
    /// The requested architecture does not match the Windows host architecture.
    WrongArchitecture {
        requested: Architecture,
        host: Architecture,
    },
    /// The host architecture is not one of the contract architectures.
    UnsupportedArchitecture(String),
    /// The manifest was validly signed but rejected by the local policy
    /// (anti-rollback minimum version, revoked version/hash or size cap).
    ManifestPolicyViolation(String),
    /// A `BaseImageRef` (or cache path input) failed contract validation.
    InvalidBaseImage(String),
    /// An HTTP or transport error occurred. `status` is `Some` when a server
    /// responded with an unexpected status and `None` for transport failures.
    Http {
        status: Option<u16>,
        message: String,
    },
    /// Local filesystem or space-probe I/O failed.
    Io(String),
    /// The downloaded bytes did not match the manifest SHA-256. The corrupt
    /// staging file has been removed and nothing was activated.
    ChecksumMismatch { expected: String, actual: String },
    /// The received content length or body size differs from the manifest
    /// `size_bytes`. Nothing was activated.
    SizeMismatch { expected: u64, actual: u64 },
    /// The image exceeds the configured maximum download size cap.
    ExceedsMaximumSize { size_bytes: u64, max_bytes: u64 },
    /// The filesystem does not have enough free space for the remaining
    /// download plus configured headroom.
    InsufficientDiskSpace { required: u64, available: u64 },
    /// The caller cancelled the operation. A resumable partial may remain.
    Cancelled,
    /// Transient network failures exhausted the retry policy.
    RetryExhausted { attempts: u32, last: String },
    /// The immutable destination already exists and strict activation was
    /// requested. The existing image was verified and left untouched.
    AlreadyActivated(PathBuf),
    /// No activated immutable base exists at the expected content-addressed
    /// path.
    NotActivated(PathBuf),
    /// An existing file at the content-addressed base path failed size or
    /// SHA-256 verification. It is never overwritten in place.
    CachedImageCorrupt { path: PathBuf, reason: String },
    /// The persisted installed-image registry was malformed.
    InvalidRegistry(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidManifest(reason) => write!(f, "invalid image manifest: {reason}"),
            Self::InvalidSignature => {
                write!(f, "image manifest signature verification failed")
            }
            Self::UnknownKey(key_id) => {
                write!(f, "image manifest signing key `{key_id}` is not trusted")
            }
            Self::WrongArchitecture { requested, host } => write!(
                f,
                "image architecture `{requested}` does not match host architecture `{host}`"
            ),
            Self::UnsupportedArchitecture(arch) => {
                write!(f, "host architecture `{arch}` is not supported")
            }
            Self::ManifestPolicyViolation(reason) => {
                write!(f, "image manifest rejected by policy: {reason}")
            }
            Self::InvalidBaseImage(reason) => write!(f, "invalid base image reference: {reason}"),
            Self::Http { status, message } => match status {
                Some(status) => write!(f, "HTTP error {status}: {message}"),
                None => write!(f, "HTTP transport error: {message}"),
            },
            Self::Io(message) => write!(f, "I/O error: {message}"),
            Self::ChecksumMismatch { expected, actual } => write!(
                f,
                "image SHA-256 mismatch: expected {expected}, got {actual}"
            ),
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "image size mismatch: expected {expected} bytes, got {actual} bytes"
                )
            }
            Self::ExceedsMaximumSize {
                size_bytes,
                max_bytes,
            } => write!(
                f,
                "image size {size_bytes} bytes exceeds maximum download size {max_bytes} bytes"
            ),
            Self::InsufficientDiskSpace {
                required,
                available,
            } => write!(
                f,
                "insufficient disk space: need {required} bytes, {available} available"
            ),
            Self::Cancelled => write!(f, "image download cancelled"),
            Self::RetryExhausted { attempts, last } => {
                write!(f, "download failed after {attempts} attempts: {last}")
            }
            Self::AlreadyActivated(path) => {
                write!(f, "base image is already activated at {}", path.display())
            }
            Self::NotActivated(path) => {
                write!(f, "base image is not activated at {}", path.display())
            }
            Self::CachedImageCorrupt { path, reason } => {
                write!(
                    f,
                    "activated base image {} failed verification: {reason}",
                    path.display()
                )
            }
            Self::InvalidRegistry(reason) => {
                write!(f, "invalid installed image registry: {reason}")
            }
        }
    }
}

impl std::error::Error for ImageError {}
