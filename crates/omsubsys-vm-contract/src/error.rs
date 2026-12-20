use std::fmt;

/// Validation and verification failures for VM contracts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    /// The input was not valid JSON or did not match the schema (including
    /// unknown fields, duplicate architecture keys and out-of-range numbers).
    MalformedJson(String),
    /// A programmatic insert tried to add the same architecture twice.
    DuplicateArchitecture(String),
    /// The document uses a schema version this crate does not understand.
    UnsupportedSchemaVersion { found: u32, expected: u32 },
    /// A named field failed a contract rule.
    InvalidField { field: &'static str, reason: String },
    /// A required architecture entry is absent.
    MissingArchitecture(String),
    /// The requested architecture is not supported by this contract.
    UnsupportedArchitecture(String),
    /// The image download URL failed the HTTPS/URL rules.
    InvalidDownloadUrl(String),
    /// The image size was zero or exceeded the contract maximum.
    InvalidImageSize(String),
    /// The SHA-256 value was not 64 lowercase hexadecimal characters.
    InvalidSha256(String),
    /// A compatibility requirement is not satisfied.
    InvalidCompatibility(String),
    /// The manifest names a signing key that is not in the trusted key set.
    UnknownSigningKey(String),
    /// The Ed25519 signature did not verify over the canonical manifest bytes.
    SignatureVerificationFailed,
    /// The trusted key store or one of its entries is invalid.
    InvalidTrustedKey(String),
    /// An OpenSSH public key failed parsing or validation.
    InvalidSshKey { field: &'static str, reason: String },
    /// The provisioning id is not a canonical lowercase UUID v4.
    InvalidProvisioningId(String),
    /// The requested pin host or port cannot form an OpenSSH host pattern.
    InvalidHostPattern(String),
    /// The base/differencing disk specification violates the contract.
    InvalidDiskSpec(String),
    /// A completion/error signal failed parsing or validation.
    InvalidSignal(String),
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedJson(reason) => write!(f, "malformed contract JSON: {reason}"),
            Self::DuplicateArchitecture(arch) => {
                write!(f, "duplicate architecture entry `{arch}`")
            }
            Self::UnsupportedSchemaVersion { found, expected } => {
                write!(f, "unsupported schema_version {found}, expected {expected}")
            }
            Self::InvalidField { field, reason } => write!(f, "invalid `{field}`: {reason}"),
            Self::MissingArchitecture(arch) => {
                write!(f, "manifest is missing architecture `{arch}`")
            }
            Self::UnsupportedArchitecture(arch) => {
                write!(f, "architecture `{arch}` is not supported by this host")
            }
            Self::InvalidDownloadUrl(reason) => write!(f, "invalid download_url: {reason}"),
            Self::InvalidImageSize(reason) => write!(f, "invalid size_bytes: {reason}"),
            Self::InvalidSha256(reason) => write!(f, "invalid sha256: {reason}"),
            Self::InvalidCompatibility(reason) => {
                write!(f, "unsatisfied compatibility requirement: {reason}")
            }
            Self::UnknownSigningKey(key_id) => {
                write!(f, "manifest signing key `{key_id}` is not trusted")
            }
            Self::SignatureVerificationFailed => {
                write!(f, "manifest Ed25519 signature verification failed")
            }
            Self::InvalidTrustedKey(reason) => write!(f, "invalid trusted key: {reason}"),
            Self::InvalidSshKey { field, reason } => {
                write!(f, "invalid SSH public key in `{field}`: {reason}")
            }
            Self::InvalidProvisioningId(reason) => {
                write!(f, "invalid provisioning_id: {reason}")
            }
            Self::InvalidHostPattern(reason) => write!(f, "invalid known_hosts host: {reason}"),
            Self::InvalidDiskSpec(reason) => write!(f, "invalid disk specification: {reason}"),
            Self::InvalidSignal(reason) => write!(f, "invalid seed signal: {reason}"),
        }
    }
}

impl std::error::Error for ContractError {}
