//! Resumable, signed and verified Omarchy VM base image delivery.
//!
//! The crate ties the signed manifest contract in `omsubsys-vm-contract` to a
//! concrete delivery pipeline:
//!
//! 1. Fetch and verify the signed manifest ([`fetch_verified_manifest`],
//!    [`parse_verified_manifest`]), apply local anti-rollback/revocation/size
//!    policy ([`ManifestPolicy`]) and select the image for the Windows host
//!    architecture ([`select_image_for_host`]).
//! 2. Stream the image into a resumable staging `.part` file with HTTP Range
//!    resume, retry/backoff, progress callback, cooperative cancellation
//!    (including lock wait, hashing and pre-activation checks), host-architecture
//!    enforcement by default and free space probes before and during download
//!    ([`BaseImageCache::install`]).
//! 3. Verify exact byte size and SHA-256, rejecting tampered or mismatched
//!    downloads, then atomically activate the immutable base at
//!    `<cache>/base/<sha256>.vhdx` using a per-digest lock shared across
//!    threads and processes so concurrent VMs share one base image safely.
//! 4. Persist installed version/SHA-256/path metadata atomically and report
//!    update state ([`ImageRegistry`], [`UpdateState`]), and clean up abandoned
//!    partial downloads by age without touching active or recent staging files.
//!
//! Platform-neutral core logic is unit tested on the macOS host and
//! cross-compiled for Windows x64/aarch64. The Windows-specific pieces are
//! `GetDiskFreeSpaceExW` for free-space probing and native host architecture
//! detection for x64 emulation on Windows ARM64. The production transport
//! ([`HttpTransport::new`], fallible) explicitly installs an operating-system
//! `native-tls` connector (SChannel on Windows, Security.framework on macOS)
//! and remains HTTPS-only across redirects. See `README.md` for the layout,
//! error taxonomy, cancellation points, concurrency model and Windows hardware
//! validation notes.

mod cache;
mod cancel;
mod error;
mod manifest;
mod registry;
mod retry;
mod space;
mod transport;
mod version;

pub use cache::{
    Activation, ActivationPolicy, BaseImageCache, CleanupReport, DEFAULT_BUFFER_BYTES,
    DEFAULT_DISK_HEADROOM_BYTES, DEFAULT_SPACE_CHECK_INTERVAL_BYTES, DigestLock, DownloadOptions,
    InstallOutcome, Progress, ProgressCallback,
};
pub use cancel::CancelToken;
pub use error::ImageError;
pub use manifest::{
    MAX_MANIFEST_BYTES, ManifestPolicy, VerifiedManifest, fetch_verified_manifest,
    native_host_architecture, parse_verified_manifest, select_host_image, select_image,
    select_image_for_host,
};
pub use registry::{
    ImageRegistry, InstalledImage, REGISTRY_FILE_NAME, REGISTRY_SCHEMA_VERSION, UpdateState,
};
pub use retry::RetryPolicy;
pub use space::{SpaceProbe, SystemSpaceProbe};
pub use transport::{
    ContentRange, HttpResponse, HttpTransport, Transport, TransportError, parse_content_range,
};
pub use version::compare_versions;
