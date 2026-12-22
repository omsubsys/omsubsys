//! Owner-only AppData under `FOLDERID_LocalAppData`, with explicit access for LOCAL SYSTEM.
//!
//! Atomic writes stage a temporary file in the destination directory before
//! `MoveFileExW` replaces the target.

use std::io;
use std::path::{Component, Path, PathBuf};

/// A per-user application data root created with an owner-only DACL.
#[derive(Debug)]
pub struct AppData {
    root: PathBuf,
}

impl AppData {
    /// Resolve `%LOCALAPPDATA%\<product>` through Known Folders and ensure the
    /// directory exists with an owner-only protected DACL.
    pub fn open(product: &str) -> io::Result<Self> {
        validate_product(product)?;
        let root = local_app_data_dir()?.join(product);
        ensure_private_directory(&root)?;
        Ok(Self { root })
    }

    /// The absolute per-user data root for this product.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Create a directory below the root (and any missing parents) with an
    /// owner-only protected DACL.
    pub fn ensure_dir(&self, relative: impl AsRef<Path>) -> io::Result<PathBuf> {
        let relative = validate_relative(relative.as_ref())?;
        let mut current = self.root.clone();
        for component in relative.components() {
            if let Component::Normal(name) = component {
                current.push(name);
                ensure_private_directory(&current)?;
            }
        }
        Ok(current)
    }

    /// Atomically write a file below the root with an owner-only protected
    /// DACL, creating missing parent directories as owner-only directories.
    pub fn write_file(&self, relative: impl AsRef<Path>, contents: &[u8]) -> io::Result<PathBuf> {
        let relative = validate_relative(relative.as_ref())?;
        let path = resolve_relative(&self.root, &relative)?;
        if let Some(parent) = relative.parent()
            && !parent.as_os_str().is_empty()
        {
            self.ensure_dir(parent)?;
        }
        write_private_file(&path, contents)?;
        Ok(path)
    }

    /// Read a file below the root, rejecting paths that escape the root.
    pub fn read_file(&self, relative: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        let relative = validate_relative(relative.as_ref())?;
        let path = resolve_relative(&self.root, &relative)?;
        std::fs::read(path)
    }
}

/// Resolve and create the owner-only application data root for `product`.
pub fn app_data_root(product: &str) -> io::Result<PathBuf> {
    Ok(AppData::open(product)?.root)
}

/// Resolve `FOLDERID_LocalAppData` for the current user.
#[cfg(windows)]
pub fn local_app_data_dir() -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath};

    let mut pointer: *mut u16 = std::ptr::null_mut();
    // SAFETY: `FOLDERID_LocalAppData` is a valid Known Folder ID and
    // `pointer` is a valid out pointer. The returned string is freed with
    // CoTaskMemFree below.
    let result = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_LocalAppData,
            0,
            std::ptr::null_mut(),
            &mut pointer,
        )
    };
    if result < 0 || pointer.is_null() {
        if !pointer.is_null() {
            // SAFETY: Pointer was allocated by SHGetKnownFolderPath.
            unsafe {
                CoTaskMemFree(pointer.cast());
            }
        }
        return Err(io::Error::other(format!(
            "SHGetKnownFolderPath(FOLDERID_LocalAppData) failed: HRESULT 0x{:08x}",
            result as u32
        )));
    }
    // SAFETY: The returned string is NUL-terminated.
    let mut length = 0usize;
    unsafe {
        while *pointer.add(length) != 0 {
            length += 1;
        }
    }
    // SAFETY: `length` counts UTF-16 units before the NUL terminator.
    let wide = unsafe { std::slice::from_raw_parts(pointer, length) };
    let path = PathBuf::from(OsString::from_wide(wide));
    // SAFETY: Pointer was allocated by SHGetKnownFolderPath.
    unsafe {
        CoTaskMemFree(pointer.cast());
    }
    Ok(path)
}

/// Resolve `FOLDERID_LocalAppData` for the current user.
#[cfg(not(windows))]
pub fn local_app_data_dir() -> io::Result<PathBuf> {
    Err(crate::unsupported("Known Folder resolution"))
}

/// Protect an existing file or directory: set the owner to the current user
/// and replace the DACL with a protected owner-only DACL (current user and
/// LOCAL SYSTEM). Fails closed if ownership or DACL update is denied.
pub fn protect_owner_only(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::acl::apply_owner_only_dacl(path, false)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(crate::unsupported("file ACLs"))
    }
}

/// Protect an SSH private key file with an owner-only protected DACL.
///
/// Reparse points and directories are rejected so the caller cannot be
/// redirected to another object.
pub fn protect_ssh_private_key(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::acl::apply_owner_only_dacl(path, true)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(crate::unsupported("file ACLs"))
    }
}

/// Inspect `path` and return whether it is a regular, non-reparse-point file
/// with an owner-only protected DACL.
///
/// The file must be owned by the current user, have a protected DACL, contain
/// only explicit allow ACEs for the current user and LOCAL SYSTEM, and have no
/// inherited ACEs. Returns `Ok(false)` when the object does not match the
/// policy; returns an error for missing paths or inspection failures. On
/// non-Windows hosts returns `Unsupported`.
pub fn path_has_owner_only_acl(path: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Ok(false);
        }
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(false);
        }
        let summary = crate::acl::inspect_dacl(path)?;
        let current = crate::acl::current_user_sid()?;
        if summary.owner != current || !summary.protected {
            return Ok(false);
        }
        let mut seen_current = false;
        let mut seen_system = false;
        for (sid, ace_type, flags) in &summary.entries {
            // Reject inherited ACEs (0x10) and inherit-only ACEs (0x08).
            if *ace_type != 0 || flags & (0x10 | 0x08) != 0 {
                return Ok(false);
            }
            if sid == &current {
                if seen_current {
                    return Ok(false);
                }
                seen_current = true;
            } else if sid == "S-1-5-18" {
                if seen_system {
                    return Ok(false);
                }
                seen_system = true;
            } else {
                return Ok(false);
            }
        }
        Ok(seen_current && seen_system)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(crate::unsupported("file ACL verification"))
    }
}

/// Return `Ok(())` only when [`path_has_owner_only_acl`] accepts `path`.
pub fn verify_owner_only(path: &Path) -> io::Result<()> {
    if path_has_owner_only_acl(path)? {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file does not have an owner-only protected DACL",
        ))
    }
}

/// Atomically write `contents` to `path` with an owner-only protected DACL
/// and the current user as owner.
///
/// The parent directory must already exist and should itself be an
/// owner-only/AppData directory (for example a root created by [`AppData`]):
/// this function secures the temporary sibling and destination file, but does
/// not tighten the parent. The temporary file is created with an explicit
/// owner-only security descriptor and contains 256 bits of randomness in its
/// name.
pub fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    #[cfg(windows)]
    {
        use crate::sys::{last_error, wide_with_nul, write_all};
        use windows_sys::Win32::Storage::FileSystem::{
            DeleteFileW, FlushFileBuffers, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
            MoveFileExW,
        };

        if path.file_name().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "destination path has no file name",
            ));
        }
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        // Do not follow a reparse point at the parent or destination. Keep
        // the immediate parent open without delete sharing during replacement.
        let _parent = crate::acl::open_private_file_parent(parent)?;
        crate::acl::validate_private_file_target(path)?;
        let target_wide = wide_with_nul(path.as_os_str())?;
        let token = crate::random_token()?;
        let scratch = parent.join(format!(".omsubsys-{}.tmp", token.expose_secret()));
        let scratch_wide = wide_with_nul(scratch.as_os_str())?;

        let handle = crate::acl::create_private_file(&scratch)?;
        let write_result = write_all(handle.raw(), contents).and_then(|()| {
            // SAFETY: `handle` is open for writing.
            let ok = unsafe { FlushFileBuffers(handle.raw()) };
            if ok == 0 { Err(last_error()) } else { Ok(()) }
        });
        // Close the handle before moving the file.
        drop(handle);
        if let Err(error) = write_result {
            // SAFETY: `scratch_wide` is a NUL-terminated path to our scratch file.
            unsafe {
                DeleteFileW(scratch_wide.as_ptr());
            }
            return Err(error);
        }

        // SAFETY: Both paths are NUL-terminated UTF-16 strings. The scratch
        // file lives in the same directory as the target.
        let ok = unsafe {
            MoveFileExW(
                scratch_wide.as_ptr(),
                target_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let error = last_error();
            // SAFETY: Scratch file path is still valid and owned by us.
            unsafe {
                DeleteFileW(scratch_wide.as_ptr());
            }
            return Err(error);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (path, contents);
        Err(crate::unsupported("private file writes"))
    }
}

#[cfg(windows)]
fn ensure_private_directory(path: &Path) -> io::Result<()> {
    crate::acl::create_private_directory(path)
}

#[cfg(not(windows))]
fn ensure_private_directory(_path: &Path) -> io::Result<()> {
    Err(crate::unsupported("private directory creation"))
}

fn validate_product(product: &str) -> io::Result<()> {
    let valid = !product.is_empty()
        && product.len() <= 96
        && product != "."
        && product != ".."
        && product
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "product directory must be a single safe path component",
        ));
    }
    Ok(())
}

fn validate_relative(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path must be relative",
        ));
    }
    let raw = path.to_string_lossy();
    #[cfg(not(windows))]
    if raw.contains('\\') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a forbidden Windows path character",
        ));
    }
    if raw.contains(':') || raw.bytes().any(|byte| byte == 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a forbidden Windows path character",
        ));
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) if valid_relative_name(name) => clean.push(name),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "path must contain only normal relative components",
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path must name a file or directory",
        ));
    }
    Ok(clean)
}

fn valid_relative_name(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    if name.is_empty() || name.ends_with([' ', '.']) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn resolve_relative(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        if let Component::Normal(name) = component {
            current.push(name);
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path escapes the application data root",
            ));
        }
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_names_must_be_one_safe_component() {
        for good in ["omsubsys", "omarchy-launchpad", "Test_Product.v2"] {
            assert!(validate_product(good).is_ok(), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "a\\b", "a:b", "a b", "a*b"] {
            assert!(validate_product(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn relative_paths_cannot_escape_the_root() {
        assert!(validate_relative(Path::new("keys/id_ed25519")).is_ok());
        #[cfg(windows)]
        assert!(validate_relative(Path::new("keys\\id_ed25519")).is_ok());
        for bad in [
            "",
            "/absolute",
            "../escape",
            "keys/../../escape",
            "C:/absolute",
            "./keys",
            "keys/NUL",
            "keys/con.txt",
            "keys/LPT²",
            "keys/name. ",
            "keys/.. /other",
        ] {
            assert!(validate_relative(Path::new(bad)).is_err(), "{bad}");
        }
        #[cfg(not(windows))]
        assert!(validate_relative(Path::new("keys\\id_ed25519")).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn platform_functions_are_unsupported_off_windows() {
        assert_eq!(
            AppData::open("omsubsys").unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            protect_owner_only(Path::new("key")).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            write_private_file(Path::new("key"), b"x")
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            path_has_owner_only_acl(Path::new("key"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            verify_owner_only(Path::new("key")).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use crate::acl::{DaclSummary, inspect_dacl};
        use std::collections::BTreeSet;
        use std::fs;

        struct TempDir(PathBuf);
        impl TempDir {
            fn new() -> Self {
                let token = crate::random_token().unwrap();
                let path = std::env::temp_dir()
                    .join(format!("omsubsys-windows-test-{}", token.expose_secret()));
                fs::create_dir(&path).unwrap();
                crate::acl::apply_owner_only_dacl(&path, true).unwrap();
                Self(path)
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        struct RemoveDirOnDrop(PathBuf);
        impl Drop for RemoveDirOnDrop {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        fn assert_owner_only(summary: &DaclSummary) {
            let current = crate::acl::current_user_sid().unwrap();
            assert_eq!(summary.owner, current, "owner must be the current user");
            assert!(summary.protected, "DACL must be protected");
            assert_eq!(summary.entries.len(), 2, "only user and SYSTEM expected");
            let mut sids = BTreeSet::new();
            for (sid, ace_type, flags) in &summary.entries {
                assert_eq!(*ace_type, 0, "only allow ACEs expected");
                assert_eq!(flags & 0x10, 0, "no inherited ACE expected");
                assert!(sids.insert(sid.clone()));
            }
            let expected: BTreeSet<String> = [current, "S-1-5-18".to_owned()].into_iter().collect();
            assert_eq!(sids, expected, "unexpected principals in DACL");
            for forbidden in ["S-1-1-0", "S-1-5-32-545", "S-1-5-32-544", "S-1-5-11"] {
                assert!(!sids.contains(forbidden), "forbidden SID {forbidden}");
            }
        }

        #[test]
        fn known_folder_root_and_private_files_are_owner_only() {
            let token = crate::random_token().unwrap();
            let product = format!("omsubsys-test-{}", token.expose_secret());
            let app = AppData::open(&product).unwrap();
            let _cleanup = RemoveDirOnDrop(app.root().to_path_buf());

            let local = local_app_data_dir().unwrap();
            assert!(local.is_absolute());
            assert_eq!(app.root(), local.join(&product));
            assert_owner_only(&inspect_dacl(app.root()).unwrap());

            let file = app.write_file("keys/id_ed25519", b"first-key").unwrap();
            let keys_dir = app.root().join("keys");
            assert_owner_only(&inspect_dacl(&keys_dir).unwrap());
            assert_owner_only(&inspect_dacl(&file).unwrap());
            assert_eq!(app.read_file("keys/id_ed25519").unwrap(), b"first-key");

            app.write_file("keys/id_ed25519", b"second-key").unwrap();
            assert_eq!(app.read_file("keys/id_ed25519").unwrap(), b"second-key");
            assert_owner_only(&inspect_dacl(&file).unwrap());
            let entries: Vec<_> = fs::read_dir(&keys_dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(entries, vec![std::ffi::OsString::from("id_ed25519")]);

            let nested = app.ensure_dir("nested/deeper").unwrap();
            assert!(nested.starts_with(app.root()));
            assert_owner_only(&inspect_dacl(&nested).unwrap());
        }

        #[test]
        fn ssh_private_key_acl_is_tightened_and_directories_rejected() {
            let temp = TempDir::new();
            let key = temp.0.join("id_ed25519");
            fs::write(&key, b"private-key-material").unwrap();
            protect_ssh_private_key(&key).unwrap();
            let summary = inspect_dacl(&key).unwrap();
            assert_owner_only(&summary);

            assert_eq!(
                protect_ssh_private_key(&temp.0).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert_eq!(
                protect_owner_only(&temp.0.join("missing"))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::NotFound
            );
            let dir_summary = inspect_dacl(&temp.0).unwrap();
            assert_owner_only(&dir_summary);
        }

        #[test]
        fn owner_only_acl_verifier_accepts_private_and_rejects_permissive_or_inherited() {
            let temp = TempDir::new();
            let inherited = temp.0.join("inherited.txt");
            fs::write(&inherited, b"x").unwrap();
            assert!(
                !path_has_owner_only_acl(&inherited).unwrap(),
                "a plain child file inherits ACEs and must not pass"
            );
            protect_owner_only(&inherited).unwrap();
            assert!(path_has_owner_only_acl(&inherited).unwrap());
            verify_owner_only(&inherited).unwrap();

            let normal = std::env::temp_dir().join(format!(
                "omsubsys-windows-acl-test-{}",
                crate::random_token().unwrap().expose_secret()
            ));
            fs::create_dir(&normal).unwrap();
            let _cleanup = RemoveDirOnDrop(normal.clone());
            let permissive = normal.join("permissive.txt");
            fs::write(&permissive, b"x").unwrap();
            assert!(
                !path_has_owner_only_acl(&permissive).unwrap(),
                "a file with default/permissive ACL must not pass"
            );
            assert_eq!(
                verify_owner_only(&permissive).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            let private = normal.join("private.txt");
            write_private_file(&private, b"x").unwrap();
            assert!(path_has_owner_only_acl(&private).unwrap());
            verify_owner_only(&private).unwrap();

            assert!(
                !path_has_owner_only_acl(&temp.0).unwrap(),
                "directories are not private files"
            );
            assert!(path_has_owner_only_acl(&normal.join("missing")).is_err());
        }
    }
}
