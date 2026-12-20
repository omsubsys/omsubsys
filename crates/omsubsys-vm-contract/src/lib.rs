//! Contracts shared by the Windows client, the Hyper-V backend and the
//! Omarchy guest image for omsubsys local VMs.
//!
//! The crate is deliberately free of platform-specific dependencies so it can
//! be built and tested on macOS, Linux and Windows.
//!
//! * [`manifest`] defines the signed, versioned image manifest and the trusted
//!   Ed25519 key set used to verify it.
//! * [`disk`] defines the immutable base VHDX reference and the per-VM
//!   differencing disk specification.
//! * [`seed`] defines the one-use first-boot seed consumed by the guest, and
//!   [`known_hosts`] turns its Windows-generated guest host key into an
//!   OpenSSH `known_hosts` pin.
//! * [`signal`] defines the guest completion and error signal files.

pub mod canonical;
pub mod disk;
pub mod error;
pub mod known_hosts;
pub mod manifest;
pub mod seed;
pub mod signal;
pub mod ssh;

mod text;

pub use disk::{BaseImageRef, DifferencingDiskSpec, base_image_file_name};
pub use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
pub use error::ContractError;
pub use known_hosts::{HostKeyPin, known_hosts_host_pattern, known_hosts_line_for_seed};
pub use manifest::{
    Architecture, ArchitectureImage, ArchitectureImages, CompatibilityRequirements, Compositor,
    Firmware, MANIFEST_SCHEMA_VERSION, MAX_IMAGE_SIZE_BYTES, MIN_WINDOWS_BUILD, Manifest,
    ManifestSignature, SessionMode, SessionRequirements, SignatureAlgorithm, SignedManifest,
    TrustedKeyEntry, TrustedKeys, TrustedKeysFile, WindowsEdition, canonical_manifest_bytes,
    parse_and_verify_manifest, sign_manifest, verifying_key_hex,
};
pub use seed::{
    FirstBootSeed, GUEST_HOST_KEY_PATH, HostKeyAlgorithm, SEED_HOST_PRIVATE_KEY_FILE,
    SEED_MANIFEST_FILE, SEED_SCHEMA_VERSION, SeedGuest, SeedHostKey, SeedSshd, SeedSudo,
    SudoHashScheme,
};
pub use signal::{
    COMPLETION_SIGNAL_PATH, CompletionSignal, ERROR_SIGNAL_PATH, ErrorSignal,
    SIGNAL_SCHEMA_VERSION, SeedSignal, parse_seed_signal, parse_seed_signal_for,
};
pub use ssh::{
    ParsedEd25519PublicKey, encode_ssh_ed25519_public_key, is_valid_sha256_fingerprint,
    parse_ssh_ed25519_public_key,
};
