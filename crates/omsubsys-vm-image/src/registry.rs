//! Persisted registry of installed immutable base images.
//!
//! Records the installed image version, architecture, SHA-256, size, absolute
//! cache path and install time so the UI can show the installed version and
//! whether a newer verified manifest offers an update. Registry updates are
//! read-modify-write under a dedicated lock file followed by atomic
//! write-and-rename, so concurrent installs of different images cannot lose
//! metadata.

use std::cmp::Ordering;
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{SystemTime, UNIX_EPOCH};

use omsubsys_vm_contract::{Architecture, BaseImageRef, Manifest};
use serde::{Deserialize, Serialize};

use crate::error::ImageError;
use crate::manifest::select_image;
use crate::version::compare_versions;

/// Registry file schema version.
pub const REGISTRY_SCHEMA_VERSION: u32 = 1;
/// Registry file name under `<cache>/state/`.
pub const REGISTRY_FILE_NAME: &str = "installed.json";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Metadata for one verified, activated immutable base image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledImage {
    pub image_version: String,
    pub architecture: Architecture,
    pub sha256: String,
    pub size_bytes: u64,
    /// Absolute path to `<cache>/base/<sha256>.vhdx`.
    pub path: String,
    /// Unix timestamp (seconds) when this image was activated/recorded.
    pub installed_at_unix_secs: u64,
}

/// Update availability comparing the current installed image for an
/// architecture with a verified manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    /// No base image has been installed for this architecture.
    NotInstalled,
    /// The installed image matches the manifest version and SHA-256.
    UpToDate {
        image_version: String,
        sha256: String,
    },
    /// The manifest offers a different/newer image; installing it keeps the
    /// old immutable base for existing VMs until they are recreated.
    UpdateAvailable {
        installed_version: String,
        installed_sha256: String,
        available_version: String,
        available_sha256: String,
    },
    /// The installed image is newer than the manifest (for example a stale or
    /// rolled-back manifest); anti-rollback policy should reject downgrades.
    InstalledNewer {
        installed_version: String,
        available_version: String,
    },
}

/// Persisted installed-image metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageRegistry {
    pub schema_version: u32,
    pub images: Vec<InstalledImage>,
}

impl Default for ImageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageRegistry {
    pub fn new() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            images: Vec::new(),
        }
    }

    pub fn installed(&self) -> &[InstalledImage] {
        &self.images
    }

    /// Current (highest version, then most recently installed) image for an
    /// architecture. Older verified bases may remain in `images` because
    /// existing differencing VHDX files still reference them.
    pub fn current_for(&self, architecture: Architecture) -> Option<&InstalledImage> {
        self.images
            .iter()
            .filter(|image| image.architecture == architecture)
            .max_by(|left, right| {
                compare_versions(&left.image_version, &right.image_version)
                    .then_with(|| {
                        left.installed_at_unix_secs
                            .cmp(&right.installed_at_unix_secs)
                    })
                    .then_with(|| left.sha256.cmp(&right.sha256))
            })
    }

    /// Record an activated base image. Idempotent for the same
    /// `(architecture, sha256)` pair.
    pub fn record(
        &mut self,
        base: &BaseImageRef,
        path: &Path,
        installed_at_unix_secs: u64,
    ) -> InstalledImage {
        let installed_at_unix_secs = self
            .images
            .iter()
            .find(|image| image.architecture == base.architecture && image.sha256 == base.sha256)
            .map_or(installed_at_unix_secs, |image| image.installed_at_unix_secs);
        self.images.retain(|image| {
            !(image.architecture == base.architecture && image.sha256 == base.sha256)
        });
        let image = InstalledImage {
            image_version: base.image_version.clone(),
            architecture: base.architecture,
            sha256: base.sha256.clone(),
            size_bytes: base.size_bytes,
            path: path.to_string_lossy().into_owned(),
            installed_at_unix_secs,
        };
        self.images.push(image.clone());
        image
    }

    /// Compare the installed image for `architecture` with a manifest's entry.
    pub fn update_state(
        &self,
        manifest: &Manifest,
        architecture: Architecture,
    ) -> Result<UpdateState, ImageError> {
        let available = select_image(manifest, architecture)?;
        let Some(installed) = self.current_for(architecture) else {
            return Ok(UpdateState::NotInstalled);
        };
        if installed.image_version == available.image_version
            && installed.sha256 == available.sha256
        {
            return Ok(UpdateState::UpToDate {
                image_version: installed.image_version.clone(),
                sha256: installed.sha256.clone(),
            });
        }
        match compare_versions(&installed.image_version, &available.image_version) {
            Ordering::Greater => Ok(UpdateState::InstalledNewer {
                installed_version: installed.image_version.clone(),
                available_version: available.image_version,
            }),
            Ordering::Equal | Ordering::Less => Ok(UpdateState::UpdateAvailable {
                installed_version: installed.image_version.clone(),
                installed_sha256: installed.sha256.clone(),
                available_version: available.image_version,
                available_sha256: available.sha256,
            }),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), ImageError> {
        if self.schema_version != REGISTRY_SCHEMA_VERSION {
            return Err(ImageError::InvalidRegistry(format!(
                "unsupported registry schema_version {}, expected {REGISTRY_SCHEMA_VERSION}",
                self.schema_version
            )));
        }
        Ok(())
    }

    pub(crate) fn load(path: &Path) -> Result<Self, ImageError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new());
            }
            Err(error) => {
                return Err(ImageError::Io(format!(
                    "reading image registry {}: {error}",
                    path.display()
                )));
            }
        };
        let registry: Self = serde_json::from_slice(&bytes).map_err(|error| {
            ImageError::InvalidRegistry(format!("parsing registry {}: {error}", path.display()))
        })?;
        registry.validate()?;
        Ok(registry)
    }

    /// Atomically write the registry through a private temp sibling, fsync and
    /// rename over the destination.
    pub(crate) fn save(&self, path: &Path) -> Result<(), ImageError> {
        let parent = path.parent().ok_or_else(|| {
            ImageError::Io(format!("registry path {} has no parent", path.display()))
        })?;
        fs::create_dir_all(parent)
            .map_err(|error| ImageError::Io(format!("creating {}: {error}", parent.display())))?;
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| {
            ImageError::InvalidRegistry(format!("serializing registry: {error}"))
        })?;
        let mut temp = None;
        for _ in 0..16 {
            let nonce = TEMP_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let candidate = parent.join(format!(
                ".installed-{}-{}-{nonce}.tmp",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0)
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => {
                    temp = Some((candidate, file));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(ImageError::Io(format!(
                        "creating registry temp file {}: {error}",
                        candidate.display()
                    )));
                }
            }
        }
        let Some((temp_path, mut file)) = temp else {
            return Err(ImageError::Io(
                "could not allocate a unique registry temp file".into(),
            ));
        };
        let write_result = (|| -> std::io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(ImageError::Io(format!(
                "writing registry temp file {}: {error}",
                temp_path.display()
            )));
        }
        if let Err(error) = fs::rename(&temp_path, path) {
            let _ = fs::remove_file(&temp_path);
            return Err(ImageError::Io(format!(
                "replacing registry {}: {error}",
                path.display()
            )));
        }
        #[cfg(unix)]
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    }
}

/// Current Unix timestamp in seconds.
pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}
