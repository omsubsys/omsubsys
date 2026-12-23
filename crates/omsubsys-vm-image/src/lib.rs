//! Downloads and verifies signed Omarchy base images.
//!
//! [`BaseImageCache`] resumes partial downloads and verifies the image digest
//! before activating an immutable base VHDX. [`ImageRegistry`] tracks installed
//! versions. [`HttpTransport`] uses OS TLS and requires HTTPS through redirects.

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
