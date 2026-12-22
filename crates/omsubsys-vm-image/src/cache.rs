//! Cache layout, digest locking, resumable download, verification, atomic
//! activation, installed registry access and stale partial cleanup.
//!
//! On-disk layout below a caller-provided cache root:
//!
//! ```text
//! <cache>/base/<sha256>.vhdx    immutable activated base image
//! <cache>/staging/<sha256>.part resumable download staging file
//! <cache>/locks/<sha256>.lock   per-digest exclusive lock (thread + process)
//! <cache>/locks/registry.lock   installed registry lock
//! <cache>/state/installed.json  atomically written installed-image metadata
//! ```
//!
//! The base directory contains only content-addressed, fully verified files.
//! Activation uses a same-filesystem hard link from the verified staging file
//! to the destination (creating it atomically only if absent) followed by
//! unlinking the staging name, so a partial file is never visible as a base
//! and an existing immutable base is never overwritten.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use omsubsys_vm_contract::{BaseImageRef, MAX_IMAGE_SIZE_BYTES, base_image_file_name};

use crate::cancel::CancelToken;
use crate::error::ImageError;
use crate::manifest::native_host_architecture;
use crate::registry::{ImageRegistry, InstalledImage, REGISTRY_FILE_NAME, now_unix_secs};
use crate::retry::{RetryPolicy, is_transient_status, sleep_cancellable};
use crate::space::SpaceProbe;
use crate::transport::{Transport, parse_content_range};

/// Default disk headroom kept free beyond the remaining download bytes.
pub const DEFAULT_DISK_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;
/// Default interval between mid-download free-space probes.
pub const DEFAULT_SPACE_CHECK_INTERVAL_BYTES: u64 = 16 * 1024 * 1024;
/// Default streaming/read chunk size.
pub const DEFAULT_BUFFER_BYTES: usize = 64 * 1024;

/// One download progress event.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    /// Bytes currently durable in the staging `.part` file.
    pub downloaded: u64,
    /// Expected total image size from the verified manifest.
    pub total: u64,
    /// Offset the current/last HTTP attempt resumed from (`0` for a fresh
    /// download).
    pub resumed_from: u64,
    /// Average transfer rate over this install call, including retry waits.
    pub rate_bytes_per_sec: f64,
}

/// Progress callback invoked on the downloading thread after chunks are
/// written and at the start of each HTTP attempt.
pub type ProgressCallback = Arc<dyn Fn(Progress) + Send + Sync>;

/// Tuning for resumable installation.
#[derive(Clone)]
pub struct DownloadOptions {
    /// Retry/backoff policy for transient network failures.
    pub retry: RetryPolicy,
    /// Optional progress callback.
    pub progress: Option<ProgressCallback>,
    /// Free space that must remain available beyond the remaining image bytes.
    pub disk_headroom_bytes: u64,
    /// Probe free space during download every this many received bytes. `0`
    /// checks before writing every chunk.
    pub space_check_interval_bytes: u64,
    /// Read/write buffer size.
    pub buffer_bytes: usize,
    /// Hard cap on the manifest image size accepted for download; defaults to
    /// the contract maximum (`MAX_IMAGE_SIZE_BYTES`).
    pub max_download_bytes: u64,
    /// Require `base.architecture` to match [`native_host_architecture()`]
    /// before downloading/activating (defaults to `true`). Set to `false`
    /// only for explicit cross-architecture tooling/tests.
    pub require_host_architecture: bool,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            retry: RetryPolicy::default(),
            progress: None,
            disk_headroom_bytes: DEFAULT_DISK_HEADROOM_BYTES,
            space_check_interval_bytes: DEFAULT_SPACE_CHECK_INTERVAL_BYTES,
            buffer_bytes: DEFAULT_BUFFER_BYTES,
            max_download_bytes: MAX_IMAGE_SIZE_BYTES,
            require_host_architecture: true,
        }
    }
}

impl fmt::Debug for DownloadOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DownloadOptions")
            .field("retry", &self.retry)
            .field("progress", &self.progress.as_ref().map(|_| "<callback>"))
            .field("disk_headroom_bytes", &self.disk_headroom_bytes)
            .field(
                "space_check_interval_bytes",
                &self.space_check_interval_bytes,
            )
            .field("buffer_bytes", &self.buffer_bytes)
            .field("max_download_bytes", &self.max_download_bytes)
            .field("require_host_architecture", &self.require_host_architecture)
            .finish()
    }
}

/// Behaviour when the immutable content-addressed destination already exists
/// with valid contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationPolicy {
    /// Reuse the existing verified base (concurrent VMs sharing one base).
    ReuseExisting,
    /// Fail with [`ImageError::AlreadyActivated`] after verifying it.
    RejectExisting,
}

/// Result of activating a verified staging file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activation {
    pub path: PathBuf,
    /// True when a pre-existing verified base was reused.
    pub already_activated: bool,
}

/// Result of installing a base image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub path: PathBuf,
    pub base: BaseImageRef,
    /// True when an existing verified immutable base was reused without a new
    /// download.
    pub reused: bool,
}

/// Result of removing abandoned partial downloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub removed: Vec<PathBuf>,
    pub kept: usize,
    pub bytes_reclaimed: u64,
}

/// Exclusive per-digest lock held for the duration of download/activation.
/// Dropping it unlocks the underlying file; other threads or processes using
/// the same cache root block until then.
pub struct DigestLock {
    file: File,
}

impl fmt::Debug for DigestLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DigestLock").finish_non_exhaustive()
    }
}

impl Drop for DigestLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Handle to a base-image cache rooted at a caller-provided directory (on
/// Windows this should live below the owner-only `omsubsys` AppData root).
#[derive(Debug, Clone)]
pub struct BaseImageCache {
    root: PathBuf,
}

impl BaseImageCache {
    /// Open (creating if needed) the cache layout under `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, ImageError> {
        let cache = Self { root: root.into() };
        cache.ensure_layout()?;
        Ok(cache)
    }

    /// Open an existing cache without creating directories. Missing layout is
    /// treated as an empty cache by read/cleanup operations, but install and
    /// registry writes create it.
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn base_dir(&self) -> PathBuf {
        self.root.join("base")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.root.join("staging")
    }

    pub fn locks_dir(&self) -> PathBuf {
        self.root.join("locks")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    pub fn registry_path(&self) -> PathBuf {
        self.state_dir().join(REGISTRY_FILE_NAME)
    }

    fn lock_path(&self, sha256: &str) -> PathBuf {
        self.locks_dir().join(format!("{sha256}.lock"))
    }

    fn registry_lock_path(&self) -> PathBuf {
        self.locks_dir().join("registry.lock")
    }

    pub(crate) fn ensure_layout(&self) -> Result<(), ImageError> {
        for directory in [
            self.root.clone(),
            self.base_dir(),
            self.staging_dir(),
            self.locks_dir(),
            self.state_dir(),
        ] {
            fs::create_dir_all(&directory).map_err(|error| {
                ImageError::Io(format!(
                    "creating cache directory {}: {error}",
                    directory.display()
                ))
            })?;
        }
        Ok(())
    }

    /// Immutable destination path `<cache>/base/<sha256>.vhdx`.
    pub fn base_path(&self, sha256: &str) -> Result<PathBuf, ImageError> {
        let file_name = base_image_file_name(sha256)
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        Ok(self.base_dir().join(file_name))
    }

    /// Resumable staging path `<cache>/staging/<sha256>.part`.
    pub fn staging_path(&self, sha256: &str) -> Result<PathBuf, ImageError> {
        let _ = base_image_file_name(sha256)
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        Ok(self.staging_dir().join(format!("{sha256}.part")))
    }

    /// Immutable destination path for a validated base reference.
    pub fn base_path_for(&self, base: &BaseImageRef) -> Result<PathBuf, ImageError> {
        base.validate()
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        self.base_path(&base.sha256)
    }

    /// Acquire the exclusive per-digest lock (blocks across threads and
    /// processes using this cache root).
    pub fn acquire_digest_lock(&self, sha256: &str) -> Result<DigestLock, ImageError> {
        let _ = base_image_file_name(sha256)
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        self.ensure_layout()?;
        let path = self.lock_path(sha256);
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                ImageError::Io(format!("opening image lock {}: {error}", path.display()))
            })?;
        file.lock().map_err(|error| {
            ImageError::Io(format!("locking image lock {}: {error}", path.display()))
        })?;
        Ok(DigestLock { file })
    }

    /// Acquire the exclusive per-digest lock, polling with short sleeps and
    /// returning [`ImageError::Cancelled`] if `cancel` is set while waiting or
    /// immediately after the lock is granted. Used by install/activation so a
    /// cancellation during lock wait never proceeds to verification/linking.
    pub fn acquire_digest_lock_cancellable(
        &self,
        sha256: &str,
        cancel: &CancelToken,
    ) -> Result<DigestLock, ImageError> {
        check_cancel(cancel)?;
        let _ = base_image_file_name(sha256)
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        self.ensure_layout()?;
        let path = self.lock_path(sha256);
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                ImageError::Io(format!("opening image lock {}: {error}", path.display()))
            })?;
        loop {
            check_cancel(cancel)?;
            match file.try_lock() {
                Ok(()) => {
                    if cancel.is_cancelled() {
                        let _ = file.unlock();
                        return Err(ImageError::Cancelled);
                    }
                    return Ok(DigestLock { file });
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    if cancel.is_cancelled() {
                        return Err(ImageError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(ImageError::Io(format!(
                        "locking image lock {}: {error}",
                        path.display()
                    )));
                }
            }
        }
    }

    fn lock_registry(&self) -> Result<File, ImageError> {
        self.ensure_layout()?;
        let path = self.registry_lock_path();
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                ImageError::Io(format!("opening registry lock {}: {error}", path.display()))
            })?;
        file.lock().map_err(|error| {
            ImageError::Io(format!("locking registry lock {}: {error}", path.display()))
        })?;
        Ok(file)
    }

    /// Load the persisted installed-image registry. Returns an empty registry
    /// when no image has been installed yet.
    pub fn registry(&self) -> Result<ImageRegistry, ImageError> {
        self.ensure_layout()?;
        let _lock = self.lock_registry()?;
        ImageRegistry::load(&self.registry_path())
    }

    /// Currently installed image for an architecture, if any.
    pub fn installed_image(
        &self,
        architecture: omsubsys_vm_contract::Architecture,
    ) -> Result<Option<InstalledImage>, ImageError> {
        Ok(self.registry()?.current_for(architecture).cloned())
    }

    fn record_install(
        &self,
        base: &BaseImageRef,
        path: &Path,
    ) -> Result<InstalledImage, ImageError> {
        let _lock = self.lock_registry()?;
        let registry_path = self.registry_path();
        let mut registry = ImageRegistry::load(&registry_path)?;
        let installed = registry.record(base, path, now_unix_secs());
        registry.save(&registry_path)?;
        Ok(installed)
    }

    /// Check the base image's size and SHA-256 before creating a differencing disk.
    /// Returns [`ImageError::CachedImageCorrupt`] on mismatch or
    /// [`ImageError::NotActivated`] when absent.
    pub fn verify_base(&self, base: &BaseImageRef) -> Result<PathBuf, ImageError> {
        self.verify_base_cancellable(base, &CancelToken::new())
    }

    /// Cancellation-aware variant of [`Self::verify_base`]: hashing checks
    /// `cancel` between 64 KiB chunks and returns [`ImageError::Cancelled`]
    /// without modifying the base file.
    pub fn verify_base_cancellable(
        &self,
        base: &BaseImageRef,
        cancel: &CancelToken,
    ) -> Result<PathBuf, ImageError> {
        check_cancel(cancel)?;
        base.validate()
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        let path = self.base_path(&base.sha256)?;
        match fs::metadata(&path) {
            Ok(_) => {
                verify_existing_base(&path, base, cancel)?;
                check_cancel(cancel)?;
                Ok(path)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(ImageError::NotActivated(path))
            }
            Err(error) => Err(ImageError::Io(format!(
                "reading base image metadata {}: {error}",
                path.display()
            ))),
        }
    }

    /// Install the base image described by `base`:
    ///
    /// 1. Serialize on the per-digest lock.
    /// 2. Reuse and re-verify an already activated immutable base.
    /// 3. Reject oversized partials, check free space, download/resume with
    ///    Range requests and retry transient failures.
    /// 4. Verify exact size and SHA-256 (removing corrupt partials).
    /// 5. Atomically activate at `<cache>/base/<sha256>.vhdx` and persist
    ///    registry metadata.
    ///
    /// Cancellation and network exhaustion leave a resumable `.part` and no
    /// activated image unless a valid base was already present.
    #[allow(clippy::too_many_arguments)]
    pub fn install(
        &self,
        base: &BaseImageRef,
        transport: &dyn Transport,
        space: &dyn SpaceProbe,
        options: &DownloadOptions,
        cancel: &CancelToken,
    ) -> Result<InstallOutcome, ImageError> {
        check_cancel(cancel)?;
        base.validate()
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        if options.require_host_architecture {
            let host = native_host_architecture().ok_or_else(|| {
                ImageError::UnsupportedArchitecture(std::env::consts::ARCH.to_owned())
            })?;
            if base.architecture != host {
                return Err(ImageError::WrongArchitecture {
                    requested: base.architecture,
                    host,
                });
            }
        }
        if base.size_bytes > options.max_download_bytes {
            return Err(ImageError::ExceedsMaximumSize {
                size_bytes: base.size_bytes,
                max_bytes: options.max_download_bytes,
            });
        }
        check_cancel(cancel)?;
        self.ensure_layout()?;
        let digest_lock = self.acquire_digest_lock_cancellable(&base.sha256, cancel)?;
        check_cancel(cancel)?;
        let destination = self.base_path(&base.sha256)?;

        if destination.exists() {
            verify_existing_base(&destination, base, cancel)?;
            check_cancel(cancel)?;
            let staging = self.staging_path(&base.sha256)?;
            let _ = remove_file_if_exists(&staging);
            check_cancel(cancel)?;
            let _ = self.record_install(base, &destination)?;
            drop(digest_lock);
            return Ok(InstallOutcome {
                path: destination,
                base: base.clone(),
                reused: true,
            });
        }

        let staging = self.staging_path(&base.sha256)?;
        let mut partial_len = file_len_opt(&staging)?;
        if partial_len > base.size_bytes {
            remove_file_if_exists(&staging)?;
            partial_len = 0;
        }

        if partial_len == base.size_bytes {
            check_cancel(cancel)?;
            let actual = sha256_file_cancellable(&staging, cancel)?;
            check_cancel(cancel)?;
            if actual != base.sha256 {
                let _ = remove_file_if_exists(&staging);
                return Err(ImageError::ChecksumMismatch {
                    expected: base.sha256.clone(),
                    actual,
                });
            }
            check_cancel(cancel)?;
            let activation = self.activate_locked(base, ActivationPolicy::ReuseExisting, cancel)?;
            self.record_install(base, &activation.path)?;
            drop(digest_lock);
            return Ok(InstallOutcome {
                path: activation.path,
                base: base.clone(),
                reused: activation.already_activated,
            });
        }

        check_cancel(cancel)?;
        let probe_path = self.staging_dir();
        let available = space.available_bytes(&probe_path)?;
        let required = base
            .size_bytes
            .saturating_sub(partial_len)
            .saturating_add(options.disk_headroom_bytes);
        if available < required {
            return Err(ImageError::InsufficientDiskSpace {
                required,
                available,
            });
        }

        let mut buffer = vec![0u8; options.buffer_bytes.max(1)];
        let mut tracker = ProgressTracker::start();
        let max_attempts = options.retry.max_attempts();
        let mut best_len = partial_len;
        let mut failures = 0u32;
        let mut restarted_range = false;

        loop {
            check_cancel(cancel)?;
            match self.run_attempt(
                base,
                &staging,
                &probe_path,
                transport,
                space,
                options,
                cancel,
                &mut tracker,
                &mut buffer,
            ) {
                Ok(Attempt::Complete) => {
                    check_cancel(cancel)?;
                    break;
                }
                Ok(Attempt::Retry {
                    message,
                    current_len,
                    reset_budget,
                }) => {
                    if current_len > best_len {
                        best_len = current_len;
                        failures = 0;
                    } else if reset_budget && !restarted_range {
                        // Allow one stale Range restart. Repeated restarts
                        // without new progress consume the normal budget.
                        failures = 0;
                    } else {
                        failures += 1;
                    }
                    restarted_range |= reset_budget;
                    if failures >= max_attempts {
                        return Err(ImageError::RetryExhausted {
                            attempts: max_attempts,
                            last: message,
                        });
                    }
                    let delay = options.retry.backoff_for(failures.max(1));
                    if !sleep_cancellable(delay, cancel) {
                        return Err(ImageError::Cancelled);
                    }
                }
                Err(error) => return Err(error),
            }
        }

        check_cancel(cancel)?;
        let metadata = fs::metadata(&staging).map_err(|error| {
            ImageError::Io(format!(
                "reading staging metadata {}: {error}",
                staging.display()
            ))
        })?;
        check_cancel(cancel)?;
        if metadata.len() != base.size_bytes {
            let actual = metadata.len();
            let _ = remove_file_if_exists(&staging);
            return Err(ImageError::SizeMismatch {
                expected: base.size_bytes,
                actual,
            });
        }
        check_cancel(cancel)?;
        let actual = sha256_file_cancellable(&staging, cancel)?;
        check_cancel(cancel)?;
        if actual != base.sha256 {
            let _ = remove_file_if_exists(&staging);
            return Err(ImageError::ChecksumMismatch {
                expected: base.sha256.clone(),
                actual,
            });
        }
        check_cancel(cancel)?;
        // `activate_locked` checks cancellation immediately before the atomic
        // hard_link; once linked, activation + registry recording complete.
        let activation = self.activate_locked(base, ActivationPolicy::ReuseExisting, cancel)?;
        self.record_install(base, &activation.path)?;
        drop(digest_lock);
        Ok(InstallOutcome {
            path: activation.path,
            base: base.clone(),
            reused: activation.already_activated,
        })
    }

    /// Verify the staging file for `base` (size and SHA-256) and atomically
    /// activate it at the immutable content-addressed path. The caller does
    /// not need to hold the digest lock; this method acquires it.
    pub fn activate_verified(
        &self,
        base: &BaseImageRef,
        policy: ActivationPolicy,
    ) -> Result<Activation, ImageError> {
        self.activate_verified_cancellable(base, policy, &CancelToken::new())
    }

    /// Cancellation-aware variant of [`Self::activate_verified`]. Cancellation
    /// is checked at entry, while waiting for the digest lock, between hash
    /// chunks, and immediately before the atomic hard_link; it returns
    /// [`ImageError::Cancelled`] without linking/activating or removing the
    /// verified staging partial.
    pub fn activate_verified_cancellable(
        &self,
        base: &BaseImageRef,
        policy: ActivationPolicy,
        cancel: &CancelToken,
    ) -> Result<Activation, ImageError> {
        check_cancel(cancel)?;
        base.validate()
            .map_err(|error| ImageError::InvalidBaseImage(error.to_string()))?;
        check_cancel(cancel)?;
        self.ensure_layout()?;
        let _lock = self.acquire_digest_lock_cancellable(&base.sha256, cancel)?;
        check_cancel(cancel)?;
        let destination = self.base_path(&base.sha256)?;
        if destination.exists() {
            verify_existing_base(&destination, base, cancel)?;
            check_cancel(cancel)?;
            return match policy {
                ActivationPolicy::RejectExisting => Err(ImageError::AlreadyActivated(destination)),
                ActivationPolicy::ReuseExisting => {
                    let staging = self.staging_path(&base.sha256)?;
                    check_cancel(cancel)?;
                    let _ = remove_file_if_exists(&staging);
                    Ok(Activation {
                        path: destination,
                        already_activated: true,
                    })
                }
            };
        }
        let staging = self.staging_path(&base.sha256)?;
        let metadata = match fs::metadata(&staging) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ImageError::NotActivated(destination));
            }
            Err(error) => {
                return Err(ImageError::Io(format!(
                    "reading staging metadata {}: {error}",
                    staging.display()
                )));
            }
        };
        check_cancel(cancel)?;
        if metadata.len() != base.size_bytes {
            let actual = metadata.len();
            let _ = remove_file_if_exists(&staging);
            return Err(ImageError::SizeMismatch {
                expected: base.size_bytes,
                actual,
            });
        }
        check_cancel(cancel)?;
        let actual = sha256_file_cancellable(&staging, cancel)?;
        check_cancel(cancel)?;
        if actual != base.sha256 {
            let _ = remove_file_if_exists(&staging);
            return Err(ImageError::ChecksumMismatch {
                expected: base.sha256.clone(),
                actual,
            });
        }
        check_cancel(cancel)?;
        self.activate_locked(base, policy, cancel)
    }

    /// Activate the already-verified staging file. Caller must hold the digest
    /// lock and have verified the staging file. Cancellation is checked before
    /// any verification/link so a cancelled call returns `Cancelled` and
    /// leaves the staging partial unnamed as a base.
    fn activate_locked(
        &self,
        base: &BaseImageRef,
        policy: ActivationPolicy,
        cancel: &CancelToken,
    ) -> Result<Activation, ImageError> {
        check_cancel(cancel)?;
        let destination = self.base_path(&base.sha256)?;
        let staging = self.staging_path(&base.sha256)?;
        if destination.exists() {
            verify_existing_base(&destination, base, cancel)?;
            check_cancel(cancel)?;
            return match policy {
                ActivationPolicy::RejectExisting => Err(ImageError::AlreadyActivated(destination)),
                ActivationPolicy::ReuseExisting => {
                    check_cancel(cancel)?;
                    let _ = remove_file_if_exists(&staging);
                    Ok(Activation {
                        path: destination,
                        already_activated: true,
                    })
                }
            };
        }
        check_cancel(cancel)?;
        match fs::hard_link(&staging, &destination) {
            Ok(()) => {
                let _ = remove_file_if_exists(&staging);
                Ok(Activation {
                    path: destination,
                    already_activated: false,
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                verify_existing_base(&destination, base, cancel)?;
                check_cancel(cancel)?;
                match policy {
                    ActivationPolicy::RejectExisting => {
                        Err(ImageError::AlreadyActivated(destination))
                    }
                    ActivationPolicy::ReuseExisting => {
                        check_cancel(cancel)?;
                        let _ = remove_file_if_exists(&staging);
                        Ok(Activation {
                            path: destination,
                            already_activated: true,
                        })
                    }
                }
            }
            Err(error) => Err(ImageError::Io(format!(
                "activating base image at {}: {error}",
                destination.display()
            ))),
        }
    }

    /// Remove abandoned staging `.part` files older than `max_age`.
    ///
    /// A partial is skipped when it was modified more recently than `max_age`
    /// or when another thread/process currently holds the digest lock (an
    /// active download). Only `<64-hex>.part` regular files under the staging
    /// directory are considered; base images and lock files are never touched.
    pub fn cleanup_stale_partials(&self, max_age: Duration) -> Result<CleanupReport, ImageError> {
        self.ensure_layout()?;
        let staging_dir = self.staging_dir();
        let entries = fs::read_dir(&staging_dir).map_err(|error| {
            ImageError::Io(format!(
                "reading staging directory {}: {error}",
                staging_dir.display()
            ))
        })?;
        let now = SystemTime::now();
        let mut report = CleanupReport {
            removed: Vec::new(),
            kept: 0,
            bytes_reclaimed: 0,
        };
        for entry in entries {
            let entry = entry.map_err(|error| {
                ImageError::Io(format!(
                    "reading staging directory {}: {error}",
                    staging_dir.display()
                ))
            })?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                report.kept += 1;
                continue;
            };
            let Some(sha256) = name.strip_suffix(".part") else {
                report.kept += 1;
                continue;
            };
            if base_image_file_name(sha256).is_err() {
                report.kept += 1;
                continue;
            }
            let path = entry.path();
            if stale_partial(&path, now, max_age)?.is_none() {
                report.kept += 1;
                continue;
            }
            let lock_path = self.lock_path(sha256);
            let lock_file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(&lock_path)
                .map_err(|error| {
                    ImageError::Io(format!(
                        "opening image lock {}: {error}",
                        lock_path.display()
                    ))
                })?;
            match lock_file.try_lock() {
                Ok(()) => {
                    // An installer could have updated the partial before
                    // releasing this lock. Decide from the current metadata.
                    let Some(metadata) = stale_partial(&path, now, max_age)? else {
                        report.kept += 1;
                        continue;
                    };
                    match fs::remove_file(&path) {
                        Ok(()) => {
                            report.bytes_reclaimed =
                                report.bytes_reclaimed.saturating_add(metadata.len());
                            report.removed.push(path);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => {
                            let _ = lock_file.unlock();
                            return Err(ImageError::Io(format!(
                                "removing stale staging file {}: {error}",
                                path.display()
                            )));
                        }
                    }
                    let _ = lock_file.unlock();
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    report.kept += 1;
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(ImageError::Io(format!(
                        "probing image lock {}: {error}",
                        lock_path.display()
                    )));
                }
            }
        }
        report.removed.sort();
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_attempt(
        &self,
        base: &BaseImageRef,
        staging: &Path,
        probe_path: &Path,
        transport: &dyn Transport,
        space: &dyn SpaceProbe,
        options: &DownloadOptions,
        cancel: &CancelToken,
        tracker: &mut ProgressTracker,
        buffer: &mut [u8],
    ) -> Result<Attempt, ImageError> {
        check_cancel(cancel)?;
        let expected = base.size_bytes;
        let mut partial_len = file_len_opt(staging)?;
        if partial_len > expected {
            remove_file_if_exists(staging)?;
            partial_len = 0;
        }
        if partial_len == expected {
            return Ok(Attempt::Complete);
        }
        check_cancel(cancel)?;
        let range = if partial_len > 0 {
            Some(partial_len)
        } else {
            None
        };
        let response = match transport.get(&base.download_url, range) {
            Ok(response) => response,
            Err(error) if error.is_transient() => {
                return Ok(Attempt::Retry {
                    message: error.to_string(),
                    current_len: partial_len,
                    reset_budget: false,
                });
            }
            Err(error) => {
                return Err(ImageError::Http {
                    status: None,
                    message: error.to_string(),
                });
            }
        };
        check_cancel(cancel)?;
        let status = response.status;
        let content_length = response.content_length;
        let content_range = response.content_range;
        let mut body = response.body;

        let (mut file, current_len_start, resumed_from) = match status {
            200 => {
                check_cancel(cancel)?;
                if let Some(length) = content_length
                    && length != expected
                {
                    return Err(ImageError::SizeMismatch {
                        expected,
                        actual: length,
                    });
                }
                let file = File::create(staging).map_err(|error| {
                    ImageError::Io(format!(
                        "creating staging file {}: {error}",
                        staging.display()
                    ))
                })?;
                (file, 0u64, 0u64)
            }
            206 => {
                check_cancel(cancel)?;
                let Some(requested_start) = range else {
                    return Err(ImageError::Http {
                        status: Some(206),
                        message: "server returned 206 without a range request".into(),
                    });
                };
                let Some(header) = content_range.as_deref() else {
                    return Err(ImageError::Http {
                        status: Some(206),
                        message: "206 response is missing Content-Range".into(),
                    });
                };
                let Some(parsed) = parse_content_range(header) else {
                    return Err(ImageError::Http {
                        status: Some(206),
                        message: format!("malformed Content-Range `{header}`"),
                    });
                };
                if let Some(total) = parsed.total
                    && total != expected
                {
                    return Err(ImageError::SizeMismatch {
                        expected,
                        actual: total,
                    });
                }
                if parsed.start != requested_start {
                    return Err(ImageError::Http {
                        status: Some(206),
                        message: format!(
                            "Content-Range starts at {} but requested offset {requested_start}",
                            parsed.start
                        ),
                    });
                }
                if parsed.end < parsed.start || parsed.end >= expected {
                    return Err(ImageError::Http {
                        status: Some(206),
                        message: format!(
                            "Content-Range `{header}` exceeds expected image size {expected}"
                        ),
                    });
                }
                if let Some(length) = content_length {
                    let range_len = parsed.end - parsed.start + 1;
                    if length != range_len {
                        return Err(ImageError::Http {
                            status: Some(206),
                            message: format!(
                                "Content-Length {length} does not match Content-Range length {range_len}"
                            ),
                        });
                    }
                }
                let mut file = OpenOptions::new()
                    .write(true)
                    .open(staging)
                    .map_err(|error| {
                        ImageError::Io(format!(
                            "opening staging file {}: {error}",
                            staging.display()
                        ))
                    })?;
                file.seek(SeekFrom::Start(requested_start))
                    .map_err(|error| {
                        ImageError::Io(format!(
                            "seeking staging file {}: {error}",
                            staging.display()
                        ))
                    })?;
                (file, requested_start, requested_start)
            }
            416 if partial_len > 0 => {
                check_cancel(cancel)?;
                remove_file_if_exists(staging)?;
                return Ok(Attempt::Retry {
                    message: "HTTP 416 Range Not Satisfiable; restarting from zero".into(),
                    current_len: 0,
                    // The partial was discarded; reset the retry progress
                    // budget so the restart is not treated as stale.
                    reset_budget: true,
                });
            }
            status if is_transient_status(status) => {
                return Ok(Attempt::Retry {
                    message: format!("HTTP {status}"),
                    current_len: partial_len,
                    reset_budget: false,
                });
            }
            status => {
                return Err(ImageError::Http {
                    status: Some(status),
                    message: format!("unexpected HTTP status {status}"),
                });
            }
        };

        let mut current_len = current_len_start;
        let mut since_space_check = 0u64;
        if let Some(callback) = &options.progress {
            callback(Progress {
                downloaded: current_len,
                total: expected,
                resumed_from,
                rate_bytes_per_sec: tracker.rate(),
            });
        }

        loop {
            if cancel.is_cancelled() {
                let _ = file.sync_data();
                return Err(ImageError::Cancelled);
            }
            let read = match body.read(buffer) {
                Ok(0) => {
                    if cancel.is_cancelled() {
                        let _ = file.sync_data();
                        return Err(ImageError::Cancelled);
                    }
                    if current_len == expected {
                        file.sync_all().map_err(|error| {
                            ImageError::Io(format!(
                                "syncing staging file {}: {error}",
                                staging.display()
                            ))
                        })?;
                        if cancel.is_cancelled() {
                            return Err(ImageError::Cancelled);
                        }
                        return Ok(Attempt::Complete);
                    }
                    let _ = file.sync_data();
                    return Ok(Attempt::Retry {
                        message: format!(
                            "connection closed after {current_len} of {expected} bytes"
                        ),
                        current_len,
                        reset_budget: false,
                    });
                }
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    let _ = file.sync_data();
                    if cancel.is_cancelled() {
                        return Err(ImageError::Cancelled);
                    }
                    return Ok(Attempt::Retry {
                        message: format!("download interrupted: {error}"),
                        current_len,
                        reset_budget: false,
                    });
                }
            };
            if cancel.is_cancelled() {
                let _ = file.sync_data();
                return Err(ImageError::Cancelled);
            }
            let read = read as u64;
            let new_len = current_len.saturating_add(read);
            if new_len > expected {
                drop(file);
                let _ = remove_file_if_exists(staging);
                return Err(ImageError::SizeMismatch {
                    expected,
                    actual: new_len,
                });
            }
            let checked_space =
                since_space_check.saturating_add(read) >= options.space_check_interval_bytes;
            if checked_space {
                let available = space.available_bytes(probe_path)?;
                let required = expected
                    .saturating_sub(current_len)
                    .saturating_add(options.disk_headroom_bytes);
                if available < required {
                    let _ = file.sync_data();
                    return Err(ImageError::InsufficientDiskSpace {
                        required,
                        available,
                    });
                }
            }
            if let Err(error) = file.write_all(&buffer[..read as usize]) {
                let _ = file.set_len(current_len);
                return Err(ImageError::Io(format!(
                    "writing staging file {}: {error}",
                    staging.display()
                )));
            }
            current_len = new_len;
            since_space_check = if checked_space {
                0
            } else {
                since_space_check.saturating_add(read)
            };
            tracker.transferred = tracker.transferred.saturating_add(read);
            if let Some(callback) = &options.progress {
                callback(Progress {
                    downloaded: current_len,
                    total: expected,
                    resumed_from,
                    rate_bytes_per_sec: tracker.rate(),
                });
            }
        }
    }
}

enum Attempt {
    Complete,
    Retry {
        message: String,
        current_len: u64,
        reset_budget: bool,
    },
}

struct ProgressTracker {
    started: Instant,
    transferred: u64,
}

impl ProgressTracker {
    fn start() -> Self {
        Self {
            started: Instant::now(),
            transferred: 0,
        }
    }

    fn rate(&self) -> f64 {
        if self.transferred == 0 {
            return 0.0;
        }
        let elapsed = self.started.elapsed().as_secs_f64().max(1e-6);
        self.transferred as f64 / elapsed
    }
}

fn file_len_opt(path: &Path) -> Result<u64, ImageError> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(ImageError::Io(format!(
            "reading staging metadata {}: {error}",
            path.display()
        ))),
    }
}

fn stale_partial(
    path: &Path,
    now: SystemTime,
    max_age: Duration,
) -> Result<Option<fs::Metadata>, ImageError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ImageError::Io(format!(
                "reading staging metadata {}: {error}",
                path.display()
            )));
        }
    };
    let old = metadata
        .modified()
        .ok()
        .is_some_and(|modified| now.duration_since(modified).is_ok_and(|age| age >= max_age));
    Ok((metadata.is_file() && old).then_some(metadata))
}

fn remove_file_if_exists(path: &Path) -> Result<(), ImageError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ImageError::Io(format!(
            "removing file {}: {error}",
            path.display()
        ))),
    }
}

fn check_cancel(cancel: &CancelToken) -> Result<(), ImageError> {
    if cancel.is_cancelled() {
        Err(ImageError::Cancelled)
    } else {
        Ok(())
    }
}

fn verify_existing_base(
    path: &Path,
    base: &BaseImageRef,
    cancel: &CancelToken,
) -> Result<(), ImageError> {
    check_cancel(cancel)?;
    let metadata = fs::metadata(path).map_err(|error| {
        ImageError::Io(format!(
            "reading base image metadata {}: {error}",
            path.display()
        ))
    })?;
    check_cancel(cancel)?;
    if !metadata.is_file() {
        return Err(ImageError::CachedImageCorrupt {
            path: path.to_path_buf(),
            reason: "destination is not a regular file".into(),
        });
    }
    if metadata.len() != base.size_bytes {
        return Err(ImageError::CachedImageCorrupt {
            path: path.to_path_buf(),
            reason: format!(
                "size mismatch: expected {} bytes, got {} bytes",
                base.size_bytes,
                metadata.len()
            ),
        });
    }
    let actual = sha256_file_cancellable(path, cancel)?;
    check_cancel(cancel)?;
    if actual != base.sha256 {
        return Err(ImageError::CachedImageCorrupt {
            path: path.to_path_buf(),
            reason: format!("SHA-256 mismatch: expected {}, got {actual}", base.sha256),
        });
    }
    Ok(())
}

/// Streaming SHA-256 of a file, checking cancellation before opening and
/// between 64 KiB chunks. On cancellation returns [`ImageError::Cancelled`]
/// immediately and never modifies or deletes the file.
pub(crate) fn sha256_file_cancellable(
    path: &Path,
    cancel: &CancelToken,
) -> Result<String, ImageError> {
    use sha2::{Digest, Sha256};

    check_cancel(cancel)?;
    let mut file = File::open(path)
        .map_err(|error| ImageError::Io(format!("opening {}: {error}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        check_cancel(cancel)?;
        let read = file
            .read(&mut buffer)
            .map_err(|error| ImageError::Io(format!("reading {}: {error}", path.display())))?;
        if read == 0 {
            break;
        }
        check_cancel(cancel)?;
        hasher.update(&buffer[..read]);
    }
    check_cancel(cancel)?;
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(64);
    for byte in digest {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(encoded)
}
