//! Windows SID, SDDL and file ACL helpers.
//!
//! Owner-only objects use a protected DACL (`D:P`) with explicit ACEs for the
//! current user and, for files and directories, LOCAL SYSTEM. No inherited
//! Users/Everyone/Authenticated Users access remains.

use crate::sys::{OwnedHandle, last_error, wide_with_nul};
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr;
use std::slice;
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE, HLOCAL,
    INVALID_HANDLE_VALUE, LocalFree,
};
#[cfg(test)]
use windows_sys::Win32::Security::Authorization::GetNamedSecurityInfoW;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
#[cfg(test)]
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, GetSecurityDescriptorControl, SE_DACL_PROTECTED,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_WRITE, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// A security descriptor allocated by SDDL conversion and freed with `LocalFree`.
pub(crate) struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    pub(crate) fn from_sddl(sddl: &str) -> io::Result<Self> {
        let wide = wide_with_nul(std::ffi::OsStr::new(sddl))?;
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `wide` is a NUL-terminated UTF-16 SDDL string and
        // `descriptor` is a valid out pointer. The returned descriptor is
        // owned by this wrapper and released with LocalFree.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if ok == 0 || descriptor.is_null() {
            return Err(last_error());
        }
        Ok(Self(descriptor))
    }

    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }

    pub(crate) fn apply_dacl_to_path(&self, path: &Path) -> io::Result<()> {
        let mut present = 0;
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut defaulted = 0;
        // SAFETY: `self.0` is a valid security descriptor owned by self.
        let ok =
            unsafe { GetSecurityDescriptorDacl(self.0, &mut present, &mut dacl, &mut defaulted) };
        if ok == 0 {
            return Err(last_error());
        }
        if present == 0 || dacl.is_null() {
            return Err(io::Error::other("security descriptor has no DACL"));
        }
        let wide = wide_with_nul(path.as_os_str())?;
        // SAFETY: `wide` is NUL-terminated and `dacl` remains alive in
        // `self` for the duration of the call.
        let status = unsafe {
            SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(())
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by SDDL conversion and is owned
            // exclusively by this wrapper.
            unsafe {
                LocalFree(self.0 as HLOCAL);
            }
        }
    }
}

/// Protected DACL for a directory or file: current user and LOCAL SYSTEM only.
pub(crate) fn owner_only_sddl(user_sid: &str, directory: bool) -> String {
    let inheritance = if directory { "OICI" } else { "" };
    format!("D:P(A;{inheritance};FA;;;SY)(A;{inheritance};FA;;;{user_sid})")
}

/// Protected DACL for a named pipe: current user only.
pub(crate) fn pipe_sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;{user_sid})")
}

pub(crate) fn current_user_sid() -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle and `token` is a
    // valid out pointer.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 || token.is_null() {
        return Err(last_error());
    }
    let token = OwnedHandle::new(token);
    token_user_sid(token.raw())
}

fn token_user_sid(token: HANDLE) -> io::Result<String> {
    let mut needed = 0u32;
    // SAFETY: First call queries the required buffer size only.
    let ok = unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
    if ok == 0 {
        let error = last_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
    }
    if needed == 0 {
        return Err(io::Error::other("GetTokenInformation returned no size"));
    }
    let words = (needed as usize).div_ceil(size_of::<usize>());
    let mut buffer = vec![0usize; words];
    // SAFETY: `buffer` is aligned and has at least `needed` writable bytes.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    // SAFETY: On success `buffer` contains a TOKEN_USER followed by its SID.
    let token_user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    if token_user.User.Sid.is_null() {
        return Err(io::Error::other("token user has no SID"));
    }
    sid_to_string(token_user.User.Sid)
}

pub(crate) fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut pointer = ptr::null_mut();
    // SAFETY: `sid` is a valid SID and `pointer` is a valid out pointer. The
    // returned string is released with LocalFree below.
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut pointer) };
    if ok == 0 || pointer.is_null() {
        return Err(last_error());
    }
    // SAFETY: `pointer` is a NUL-terminated UTF-16 string.
    let mut length = 0usize;
    unsafe {
        while *pointer.add(length) != 0 {
            length += 1;
        }
    }
    // SAFETY: We just measured `length` UTF-16 code units before the NUL.
    let value = OsString::from_wide(unsafe { slice::from_raw_parts(pointer, length) })
        .to_string_lossy()
        .into_owned();
    // SAFETY: `pointer` was allocated by ConvertSidToStringSidW.
    unsafe {
        LocalFree(pointer as HLOCAL);
    }
    Ok(value)
}

/// Resolve the user SID of the process connected to the client end of a pipe.
pub(crate) fn client_process_sid(pipe: HANDLE) -> io::Result<String> {
    let mut process_id = 0u32;
    // SAFETY: `pipe` is a connected server-side named pipe handle and
    // `process_id` is a valid out pointer.
    let ok = unsafe { GetNamedPipeClientProcessId(pipe, &mut process_id) };
    if ok == 0 || process_id == 0 {
        return Err(last_error());
    }
    // SAFETY: OpenProcess only requests query rights and returns NULL on
    // failure; the handle is wrapped and closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process.is_null() {
        return Err(last_error());
    }
    let process = OwnedHandle::new(process);
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `process` is a valid process handle and `token` is a valid out
    // pointer.
    let ok = unsafe { OpenProcessToken(process.raw(), TOKEN_QUERY, &mut token) };
    if ok == 0 || token.is_null() {
        return Err(last_error());
    }
    let token = OwnedHandle::new(token);
    token_user_sid(token.raw())
}

fn existing_attributes(path: &Path) -> io::Result<Option<u32>> {
    let wide = wide_with_nul(path.as_os_str())?;
    // SAFETY: `wide` is a NUL-terminated path.
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        let error = last_error();
        if error.kind() == io::ErrorKind::NotFound {
            return Ok(None);
        }
        return Err(error);
    }
    Ok(Some(attributes))
}

/// Create `path` as a directory with an owner-only protected DACL, or tighten
/// the DACL if it already exists. Reparse points are rejected.
pub(crate) fn create_private_directory(path: &Path) -> io::Result<()> {
    let user_sid = current_user_sid()?;
    let descriptor = SecurityDescriptor::from_sddl(&owner_only_sddl(&user_sid, true))?;
    let attributes = descriptor.attributes();
    let wide = wide_with_nul(path.as_os_str())?;
    // SAFETY: `wide` is NUL-terminated and `attributes` holds a live security
    // descriptor for the duration of the call.
    let ok = unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) };
    if ok != 0 {
        return Ok(());
    }
    let error = last_error();
    if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
        return Err(error);
    }
    let Some(existing) = existing_attributes(path)? else {
        return Err(error);
    };
    if existing & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "path exists and is not a directory",
        ));
    }
    if existing & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to use a reparse point as a private directory",
        ));
    }
    descriptor.apply_dacl_to_path(path)
}

/// Create a brand-new file with an owner-only protected DACL.
pub(crate) fn create_private_file(path: &Path) -> io::Result<OwnedHandle> {
    let user_sid = current_user_sid()?;
    let descriptor = SecurityDescriptor::from_sddl(&owner_only_sddl(&user_sid, false))?;
    let attributes = descriptor.attributes();
    let wide = wide_with_nul(path.as_os_str())?;
    // SAFETY: `wide` is NUL-terminated and `attributes` holds a live security
    // descriptor for the duration of the call.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_WRITE,
            0,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(last_error());
    }
    Ok(OwnedHandle::new(handle))
}

/// Reject reparse points and apply an owner-only protected DACL to an object.
pub(crate) fn apply_owner_only_dacl(path: &Path) -> io::Result<()> {
    let Some(attributes) = existing_attributes(path)? else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "path does not exist",
        ));
    };
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to protect a reparse point",
        ));
    }
    let directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let user_sid = current_user_sid()?;
    let descriptor = SecurityDescriptor::from_sddl(&owner_only_sddl(&user_sid, directory))?;
    descriptor.apply_dacl_to_path(path)
}

/// Test helper: inspect the protected flag and explicit ACEs of a path's DACL.
#[cfg(test)]
pub(crate) struct DaclSummary {
    pub(crate) protected: bool,
    pub(crate) entries: Vec<(String, u8, u8)>,
}

#[cfg(test)]
pub(crate) fn inspect_dacl(path: &Path) -> io::Result<DaclSummary> {
    let wide = wide_with_nul(path.as_os_str())?;
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and all out pointers are valid.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    struct FreeDescriptor(PSECURITY_DESCRIPTOR);
    impl Drop for FreeDescriptor {
        fn drop(&mut self) {
            // SAFETY: Descriptor was allocated by GetNamedSecurityInfoW.
            unsafe {
                LocalFree(self.0 as HLOCAL);
            }
        }
    }
    let _guard = FreeDescriptor(descriptor);
    let mut control = 0u16;
    let mut revision = 0u32;
    // SAFETY: `descriptor` is a valid security descriptor.
    let ok = unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) };
    if ok == 0 {
        return Err(last_error());
    }
    let protected = control & SE_DACL_PROTECTED != 0;
    if dacl.is_null() {
        return Err(io::Error::other("security descriptor has no DACL"));
    }
    // SAFETY: `dacl` points to a valid ACL inside the descriptor allocation.
    let acl = unsafe { &*dacl };
    let base = dacl as *const u8;
    let acl_size = acl.AclSize as usize;
    let mut offset = size_of::<ACL>();
    let mut entries = Vec::with_capacity(acl.AceCount as usize);
    for _ in 0..acl.AceCount {
        if offset + size_of::<ACE_HEADER>() > acl_size {
            return Err(io::Error::other("truncated ACL entry"));
        }
        // SAFETY: Bounds were checked against AclSize and `base` points to
        // the ACL allocation.
        let header = unsafe { &*(base.add(offset) as *const ACE_HEADER) };
        let ace_size = header.AceSize as usize;
        if ace_size < size_of::<ACE_HEADER>() || offset + ace_size > acl_size {
            return Err(io::Error::other("invalid ACL entry size"));
        }
        let sid = if header.AceType == 0 {
            // SAFETY: ACCESS_ALLOWED_ACE_TYPE (0) has an ACCESS_ALLOWED_ACE
            // layout with the SID at SidStart.
            let ace = unsafe { &*(base.add(offset) as *const ACCESS_ALLOWED_ACE) };
            &ace.SidStart as *const u32 as PSID
        } else {
            ptr::null_mut()
        };
        let sid_string = if sid.is_null() {
            String::new()
        } else {
            sid_to_string(sid)?
        };
        entries.push((sid_string, header.AceType, header.AceFlags));
        offset += ace_size;
    }
    Ok(DaclSummary { protected, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sddl_is_protected_and_limited_to_expected_principals() {
        let dir = owner_only_sddl("S-1-5-21-1", true);
        assert_eq!(dir, "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;S-1-5-21-1)");
        let file = owner_only_sddl("S-1-5-21-1", false);
        assert_eq!(file, "D:P(A;;FA;;;SY)(A;;FA;;;S-1-5-21-1)");
        let pipe = pipe_sddl("S-1-5-21-1");
        assert_eq!(pipe, "D:P(A;;GA;;;S-1-5-21-1)");
        for sddl in [dir, file, pipe] {
            assert!(!sddl.contains(";;;WD)"));
            assert!(!sddl.contains(";;;BU)"));
            assert!(!sddl.contains(";;;AU)"));
        }
    }
}
