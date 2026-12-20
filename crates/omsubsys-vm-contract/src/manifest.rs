//! Signed, versioned VM image manifest contract.
//!
//! A manifest file is a JSON envelope with two fields: `manifest`, the signed
//! document, and `signature`, an Ed25519 signature over the canonical JSON
//! bytes of `manifest` ([`canonical_manifest_bytes`]). The signature names a
//! `key_id` looked up in the host's [`TrustedKeys`]. Fixture keys shipped in
//! this repository are test-only and are never production trust anchors.

use std::collections::BTreeMap;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::canonical::canonical_json_bytes;
use crate::error::ContractError;
use crate::text::{
    decode_lower_hex_fixed, encode_lower_hex, is_valid_image_version, is_valid_key_id,
    validate_release_notes, validate_sha256,
};

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Maximum accepted factory VHDX size (512 GiB), guarding size arithmetic.
pub const MAX_IMAGE_SIZE_BYTES: u64 = 512 * 1024 * 1024 * 1024;
/// Minimum supported Windows build (Windows 10 2004 / 19041).
pub const MIN_WINDOWS_BUILD: u32 = 19_041;
const MAX_RELEASE_NOTES_LEN: usize = 16 * 1024;

/// Supported Windows host architectures for the local VM image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Architecture {
    #[serde(rename = "x86_64")]
    X86_64,
    #[serde(rename = "aarch64")]
    Aarch64,
}

impl Architecture {
    pub const ALL: [Self; 2] = [Self::X86_64, Self::Aarch64];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    /// The running host architecture when it is one of the contract values.
    pub fn host() -> Option<Self> {
        match std::env::consts::ARCH {
            "x86_64" => Some(Self::X86_64),
            "aarch64" => Some(Self::Aarch64),
            _ => None,
        }
    }
}

impl fmt::Display for Architecture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Map of architecture names to image entries that rejects duplicate keys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArchitectureImages(BTreeMap<Architecture, ArchitectureImage>);

impl ArchitectureImages {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(
        &mut self,
        architecture: Architecture,
        image: ArchitectureImage,
    ) -> Result<(), ContractError> {
        if self.0.contains_key(&architecture) {
            return Err(ContractError::DuplicateArchitecture(
                architecture.as_str().into(),
            ));
        }
        self.0.insert(architecture, image);
        Ok(())
    }

    pub fn get(&self, architecture: Architecture) -> Option<&ArchitectureImage> {
        self.0.get(&architecture)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = Architecture> + '_ {
        self.0.keys().copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Architecture, &ArchitectureImage)> + '_ {
        self.0.iter().map(|(arch, image)| (*arch, image))
    }
}

impl Serialize for ArchitectureImages {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (architecture, image) in &self.0 {
            map.serialize_entry(architecture.as_str(), image)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ArchitectureImages {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ArchitectureImagesVisitor;

        impl<'de> Visitor<'de> for ArchitectureImagesVisitor {
            type Value = ArchitectureImages;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of architecture image entries")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut images = BTreeMap::new();
                while let Some(key) = map.next_key::<Architecture>()? {
                    if images.contains_key(&key) {
                        return Err(de::Error::custom(format!(
                            "duplicate architecture key `{}`",
                            key.as_str()
                        )));
                    }
                    let value = map.next_value::<ArchitectureImage>()?;
                    images.insert(key, value);
                }
                Ok(ArchitectureImages(images))
            }
        }

        deserializer.deserialize_map(ArchitectureImagesVisitor)
    }
}

/// The signed, versioned image manifest document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub image_version: String,
    pub release_notes: String,
    pub architectures: ArchitectureImages,
}

impl Manifest {
    /// Validate schema version, image version, release notes and every
    /// architecture entry.
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(ContractError::UnsupportedSchemaVersion {
                found: self.schema_version,
                expected: MANIFEST_SCHEMA_VERSION,
            });
        }
        if !is_valid_image_version(&self.image_version) {
            return Err(ContractError::InvalidField {
                field: "image_version",
                reason:
                    "expected 1-64 ASCII characters from [A-Za-z0-9.+_-], starting alphanumeric"
                        .into(),
            });
        }
        validate_release_notes(&self.release_notes, MAX_RELEASE_NOTES_LEN)?;
        for architecture in Architecture::ALL {
            let image = self
                .architectures
                .get(architecture)
                .ok_or_else(|| ContractError::MissingArchitecture(architecture.as_str().into()))?;
            image.validate(architecture)?;
        }
        Ok(())
    }

    /// Return the image entry for an architecture or a structured error.
    pub fn image_for(
        &self,
        architecture: Architecture,
    ) -> Result<&ArchitectureImage, ContractError> {
        self.architectures
            .get(architecture)
            .ok_or_else(|| ContractError::MissingArchitecture(architecture.as_str().into()))
    }

    /// Return the image entry for the architecture this process is running on.
    pub fn image_for_host(&self) -> Result<(Architecture, &ArchitectureImage), ContractError> {
        let host = Architecture::host()
            .ok_or_else(|| ContractError::UnsupportedArchitecture(std::env::consts::ARCH.into()))?;
        Ok((host, self.image_for(host)?))
    }
}

/// One architecture-specific image download entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchitectureImage {
    pub download_url: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub compatibility: CompatibilityRequirements,
}

impl ArchitectureImage {
    pub fn validate(&self, architecture: Architecture) -> Result<(), ContractError> {
        validate_download_url(&self.download_url)?;
        validate_image_size(self.size_bytes)?;
        validate_sha256(&self.sha256)?;
        self.compatibility.validate().map_err(|reason| {
            ContractError::InvalidCompatibility(format!("{architecture}: {reason}"))
        })?;
        Ok(())
    }
}

/// Host and guest requirements for an image entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompatibilityRequirements {
    /// Must be 2 (Hyper-V generation 2).
    pub hyperv_generation: u32,
    /// Must be `uefi` (generation-2 UEFI firmware).
    pub firmware: Firmware,
    /// Minimum Windows host build (19041 or later).
    pub min_windows_build: u32,
    /// Windows editions that may host this image; non-empty and unique.
    pub windows_editions: Vec<WindowsEdition>,
    /// Hyper-V integration services must be present and enabled.
    pub integration_services: bool,
    /// Headless Hyprland/Xwayland requirements.
    pub session: SessionRequirements,
}

impl CompatibilityRequirements {
    pub fn validate(&self) -> Result<(), String> {
        if self.hyperv_generation != 2 {
            return Err(format!(
                "hyperv_generation must be 2, got {}",
                self.hyperv_generation
            ));
        }
        if self.firmware != Firmware::Uefi {
            return Err("firmware must be uefi".into());
        }
        if self.min_windows_build < MIN_WINDOWS_BUILD {
            return Err(format!(
                "min_windows_build must be at least {MIN_WINDOWS_BUILD}, got {}",
                self.min_windows_build
            ));
        }
        if self.windows_editions.is_empty() {
            return Err("windows_editions must not be empty".into());
        }
        for (index, edition) in self.windows_editions.iter().enumerate() {
            if self.windows_editions[..index].contains(edition) {
                return Err(format!("windows_editions contains duplicate `{edition}`"));
            }
        }
        if !self.integration_services {
            return Err("integration_services must be true".into());
        }
        self.session.validate()
    }
}

/// Firmware type required for the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Firmware {
    #[serde(rename = "uefi")]
    Uefi,
}

/// Windows editions that can host the Hyper-V local VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WindowsEdition {
    #[serde(rename = "professional")]
    Professional,
    #[serde(rename = "enterprise")]
    Enterprise,
    #[serde(rename = "education")]
    Education,
}

impl fmt::Display for WindowsEdition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Professional => "professional",
            Self::Enterprise => "enterprise",
            Self::Education => "education",
        })
    }
}

/// Guest session requirements for the image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRequirements {
    pub mode: SessionMode,
    pub compositor: Compositor,
    pub xwayland: bool,
    pub software_rendering: bool,
}

impl SessionRequirements {
    pub fn validate(&self) -> Result<(), String> {
        if self.mode != SessionMode::Headless {
            return Err("session.mode must be headless".into());
        }
        if self.compositor != Compositor::Hyprland {
            return Err("session.compositor must be hyprland".into());
        }
        if !self.xwayland {
            return Err("session.xwayland must be true".into());
        }
        if !self.software_rendering {
            return Err("session.software_rendering must be true".into());
        }
        Ok(())
    }
}

/// Session mode. The local VM runs a headless compositor session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionMode {
    #[serde(rename = "headless")]
    Headless,
}

/// Supported compositor for the local VM image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compositor {
    #[serde(rename = "hyprland")]
    Hyprland,
}

/// Signature algorithm. Only Ed25519 is defined by schema version 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignatureAlgorithm {
    #[serde(rename = "ed25519")]
    Ed25519,
}

/// Signature envelope field of a signed manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestSignature {
    pub algorithm: SignatureAlgorithm,
    pub key_id: String,
    /// 64-byte Ed25519 signature as 128 lowercase hex characters.
    pub signature_hex: String,
}

impl ManifestSignature {
    pub fn validate(&self) -> Result<(), ContractError> {
        if !is_valid_key_id(&self.key_id) {
            return Err(ContractError::InvalidField {
                field: "signature.key_id",
                reason: "expected 1-64 ASCII characters from [A-Za-z0-9._-], starting alphanumeric"
                    .into(),
            });
        }
        decode_lower_hex_fixed::<64>(&self.signature_hex, "signature.signature_hex")?;
        Ok(())
    }

    fn signature_bytes(&self) -> Result<[u8; 64], ContractError> {
        decode_lower_hex_fixed::<64>(&self.signature_hex, "signature.signature_hex")
    }
}

/// Signed manifest envelope as stored on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedManifest {
    pub manifest: Manifest,
    pub signature: ManifestSignature,
}

impl SignedManifest {
    /// Parse JSON, rejecting unknown fields, duplicate architecture keys and
    /// out-of-range numbers. This does not verify the signature; call
    /// [`Self::verify`] or use [`parse_and_verify_manifest`].
    pub fn parse(json: &[u8]) -> Result<Self, ContractError> {
        serde_json::from_slice(json)
            .map_err(|error| ContractError::MalformedJson(error.to_string()))
    }

    /// Validate the manifest and verify its Ed25519 signature over the exact
    /// canonical manifest bytes against `trusted`.
    pub fn verify(&self, trusted: &TrustedKeys) -> Result<(), ContractError> {
        self.manifest.validate()?;
        self.signature.validate()?;
        let verifying_key = trusted
            .verifying_key(&self.signature.key_id)
            .ok_or_else(|| ContractError::UnknownSigningKey(self.signature.key_id.clone()))?;
        let payload = canonical_manifest_bytes(&self.manifest)?;
        let signature = Signature::from_bytes(&self.signature.signature_bytes()?);
        verifying_key
            .verify_strict(&payload, &signature)
            .map_err(|_| ContractError::SignatureVerificationFailed)
    }

    /// Serialize the envelope as pretty JSON for fixture/authoring tools.
    pub fn to_json_pretty(&self) -> Result<String, ContractError> {
        serde_json::to_string_pretty(self)
            .map_err(|error| ContractError::MalformedJson(error.to_string()))
    }
}

/// Parse a signed manifest and verify it in one step, returning the manifest.
pub fn parse_and_verify_manifest(
    json: &[u8],
    trusted: &TrustedKeys,
) -> Result<Manifest, ContractError> {
    let signed = SignedManifest::parse(json)?;
    signed.verify(trusted)?;
    Ok(signed.manifest)
}

/// Canonical JSON bytes of the `manifest` value; these are the bytes signed by
/// Ed25519. The `signature` envelope is not part of the payload.
pub fn canonical_manifest_bytes(manifest: &Manifest) -> Result<Vec<u8>, ContractError> {
    let value = serde_json::to_value(manifest)
        .map_err(|error| ContractError::MalformedJson(error.to_string()))?;
    Ok(canonical_json_bytes(&value))
}

/// Sign a manifest with `signing_key`. The manifest is validated first.
pub fn sign_manifest(
    manifest: &Manifest,
    key_id: &str,
    signing_key: &SigningKey,
) -> Result<SignedManifest, ContractError> {
    manifest.validate()?;
    let signature = ManifestSignature {
        algorithm: SignatureAlgorithm::Ed25519,
        key_id: key_id.to_owned(),
        signature_hex: String::new(),
    };
    if !is_valid_key_id(key_id) {
        return Err(ContractError::InvalidField {
            field: "signature.key_id",
            reason: "expected 1-64 ASCII characters from [A-Za-z0-9._-], starting alphanumeric"
                .into(),
        });
    }
    let payload = canonical_manifest_bytes(manifest)?;
    let ed25519_signature: Signature = signing_key.sign(&payload);
    Ok(SignedManifest {
        manifest: manifest.clone(),
        signature: ManifestSignature {
            signature_hex: encode_lower_hex(&ed25519_signature.to_bytes()),
            ..signature
        },
    })
}

/// Public key hex for a signing key, useful when creating trusted key entries.
pub fn verifying_key_hex(signing_key: &SigningKey) -> String {
    encode_lower_hex(signing_key.verifying_key().as_bytes())
}

/// One trusted manifest signing key entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedKeyEntry {
    pub key_id: String,
    pub algorithm: SignatureAlgorithm,
    /// 32-byte Ed25519 public key as 64 lowercase hex characters.
    pub public_key_hex: String,
}

/// On-disk trusted key set format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedKeysFile {
    pub schema_version: u32,
    pub keys: Vec<TrustedKeyEntry>,
}

/// Trusted Ed25519 public keys indexed by key id.
#[derive(Debug, Clone)]
pub struct TrustedKeys {
    keys: BTreeMap<String, VerifyingKey>,
}

impl Default for TrustedKeys {
    fn default() -> Self {
        Self::new()
    }
}

impl TrustedKeys {
    pub fn new() -> Self {
        Self {
            keys: BTreeMap::new(),
        }
    }

    /// Add one key from hex. Duplicate key ids and malformed or weak public
    /// keys are rejected.
    pub fn insert(&mut self, key_id: &str, public_key_hex: &str) -> Result<(), ContractError> {
        if !is_valid_key_id(key_id) {
            return Err(ContractError::InvalidTrustedKey(format!(
                "invalid key_id `{key_id}`"
            )));
        }
        if self.keys.contains_key(key_id) {
            return Err(ContractError::InvalidTrustedKey(format!(
                "duplicate trusted key_id `{key_id}`"
            )));
        }
        let bytes =
            decode_lower_hex_fixed::<32>(public_key_hex, "public_key_hex").map_err(|_| {
                ContractError::InvalidTrustedKey(
                    "public_key_hex must be 64 lowercase hexadecimal characters".into(),
                )
            })?;
        let verifying_key = VerifyingKey::from_bytes(&bytes).map_err(|_| {
            ContractError::InvalidTrustedKey("public key is not a valid Ed25519 point".into())
        })?;
        if verifying_key.is_weak() {
            return Err(ContractError::InvalidTrustedKey(
                "public key is a small-order weak Ed25519 point".into(),
            ));
        }
        self.keys.insert(key_id.to_owned(), verifying_key);
        Ok(())
    }

    pub fn insert_entry(&mut self, entry: &TrustedKeyEntry) -> Result<(), ContractError> {
        let _ = entry.algorithm;
        self.insert(&entry.key_id, &entry.public_key_hex)
    }

    /// Parse a trusted key set JSON document.
    pub fn from_json(json: &[u8]) -> Result<Self, ContractError> {
        let file: TrustedKeysFile = serde_json::from_slice(json)
            .map_err(|error| ContractError::MalformedJson(error.to_string()))?;
        if file.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(ContractError::UnsupportedSchemaVersion {
                found: file.schema_version,
                expected: MANIFEST_SCHEMA_VERSION,
            });
        }
        let mut keys = Self::new();
        for entry in &file.keys {
            keys.insert_entry(entry)?;
        }
        Ok(keys)
    }

    pub fn key_ids(&self) -> impl Iterator<Item = &str> {
        self.keys.keys().map(String::as_str)
    }

    pub fn contains(&self, key_id: &str) -> bool {
        self.keys.contains_key(key_id)
    }

    fn verifying_key(&self, key_id: &str) -> Option<&VerifyingKey> {
        self.keys.get(key_id)
    }
}

/// Validate an HTTPS image download URL without using a URL-parsing crate.
///
/// Rules: ASCII printable, `https://` scheme only, no userinfo, non-empty
/// DNS/IPv4/bracketed-IPv6 host, optional valid port, a path other than `/`,
/// optional query, no fragment, at most 2048 bytes.
pub(crate) fn validate_download_url(value: &str) -> Result<(), ContractError> {
    let invalid = |reason: &str| ContractError::InvalidDownloadUrl(reason.into());
    if value.is_empty() || value.len() > 2048 {
        return Err(invalid("must be 1-2048 bytes"));
    }
    if value.trim() != value {
        return Err(invalid("must not have leading or trailing whitespace"));
    }
    if !value.is_ascii() {
        return Err(invalid("must contain only ASCII characters"));
    }
    if value
        .bytes()
        .any(|byte| !(0x21..=0x7e).contains(&byte) || byte == b'\\' || byte == b'#')
    {
        return Err(invalid(
            "must be printable ASCII without whitespace, backslash or fragment",
        ));
    }
    let rest = value
        .strip_prefix("https://")
        .ok_or_else(|| invalid("must use the https:// scheme"))?;
    if rest.is_empty() {
        return Err(invalid("missing host"));
    }
    let (authority, path_and_query) = match rest.find(['/', '?']) {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err(invalid("must not include userinfo"));
    }
    if authority.is_empty() {
        return Err(invalid("missing host"));
    }
    parse_authority(authority).map_err(|reason| invalid(&reason))?;
    let path = path_and_query.split('?').next().unwrap_or("");
    if !path_and_query.starts_with('/') || path == "/" || path.is_empty() {
        return Err(invalid("must include a non-root path"));
    }
    if path.contains("//")
        || path
            .split('/')
            .any(|segment| segment == ".." || segment == ".")
    {
        return Err(invalid("path must not contain empty, `.` or `..` segments"));
    }
    if let Some((_, query)) = path_and_query.split_once('?')
        && (query.is_empty() || query.contains('?'))
    {
        return Err(invalid("query must be non-empty and not contain `?`"));
    }
    Ok(())
}

fn parse_authority(authority: &str) -> Result<(), String> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err("unterminated bracketed IPv6 host".into());
        };
        Ipv6Addr::from_str(host).map_err(|_| "invalid bracketed IPv6 host".to_string())?;
        let port = if after.is_empty() {
            None
        } else if let Some(port) = after.strip_prefix(':') {
            Some(port)
        } else {
            return Err("unexpected characters after bracketed IPv6 host".into());
        };
        (host, port)
    } else {
        let mut parts = authority.split(':');
        let host = parts.next().unwrap_or("");
        let port = parts.next();
        if parts.next().is_some() {
            return Err("IPv6 hosts must be bracketed".into());
        }
        if host.is_empty() {
            return Err("missing host".into());
        }
        if host.parse::<Ipv4Addr>().is_err() && !is_valid_dns_host(host) {
            return Err(format!("invalid host `{host}`"));
        }
        (host, port)
    };
    if host.is_empty() {
        return Err("missing host".into());
    }
    if let Some(port) = port {
        if port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("invalid port".into());
        }
        match port.parse::<u16>() {
            Ok(0) | Err(_) => return Err("port must be between 1 and 65535".into()),
            Ok(_) => {}
        }
    }
    Ok(())
}

fn is_valid_dns_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

pub(crate) fn validate_image_size(size_bytes: u64) -> Result<(), ContractError> {
    if size_bytes == 0 {
        return Err(ContractError::InvalidImageSize(
            "must be greater than zero".into(),
        ));
    }
    if size_bytes > MAX_IMAGE_SIZE_BYTES {
        return Err(ContractError::InvalidImageSize(format!(
            "must be at most {MAX_IMAGE_SIZE_BYTES} bytes"
        )));
    }
    Ok(())
}
