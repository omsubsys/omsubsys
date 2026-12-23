//! Windows SID, SDDL and file ACL helpers.
//!
//! Owner-only objects are owned by the current user (`O:<sid>`) and use a
//! protected DACL (`D:P`) with explicit ACEs for the current user and, for
//! files and directories, LOCAL SYSTEM. Existing objects are updated with
//! `OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION |
//! PROTECTED_DACL_SECURITY_INFORMATION`; no inherited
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
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, GetLengthSid, GetSecurityDescriptorControl, IsValidSid, SE_DACL_PROTECTED,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, RevertToSelf, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle, OPEN_EXISTING, READ_CONTROL,
};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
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

    fn apply_dacl(&self, path: &Path) -> io::Result<()> {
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
        let mut owner: PSID = ptr::null_mut();
        let mut owner_defaulted = 0;
        // SAFETY: `self.0` is valid and the out pointers are valid. The owner
        // pointer stays alive inside `self` for the SetNamedSecurityInfoW call.
        let ok = unsafe { GetSecurityDescriptorOwner(self.0, &mut owner, &mut owner_defaulted) };
        if ok == 0 {
            return Err(last_error());
        }
        if owner.is_null() {
            return Err(io::Error::other("security descriptor has no owner"));
        }
        // MSDN requires OWNER_SECURITY_INFORMATION alongside DACL flags when
        // replacing the owner; PROTECTED_DACL_SECURITY_INFORMATION blocks
        // inherited ACEs. Passing the explicit owner makes "owner-only" hold
        // for pre-existing objects too, or fails closed if we lack permission.
        let wide = wide_with_nul(path.as_os_str())?;
        // SAFETY: The path is NUL-terminated and owner and dacl remain live
        // in self. The caller keeps the checked path open without delete sharing.
        let status = unsafe {
            SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION,
                owner,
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

/// Owner plus protected DACL for a directory or file: current user and LOCAL
/// SYSTEM only, with the current user explicitly set as owner.
pub(crate) fn owner_only_sddl(user_sid: &str, directory: bool) -> String {
    let inheritance = if directory { "OICI" } else { "" };
    format!("O:{user_sid}D:P(A;{inheritance};FA;;;SY)(A;{inheritance};FA;;;{user_sid})")
}

/// Owner plus protected DACL for a named pipe: current user only.
pub(crate) fn pipe_sddl(user_sid: &str) -> String {
    format!("O:{user_sid}D:P(A;;GA;;;{user_sid})")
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

struct RevertGuard {
    active: bool,
}

impl RevertGuard {
    fn revert(&mut self) -> io::Result<()> {
        // SAFETY: RevertToSelf ends impersonation on this thread. Calling it
        // when no impersonation is active is harmless.
        let ok = unsafe { RevertToSelf() };
        if ok == 0 {
            return Err(last_error());
        }
        self.active = false;
        Ok(())
    }
}

impl Drop for RevertGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: Best-effort revert on every early-return or unwind path.
            unsafe {
                RevertToSelf();
            }
        }
    }
}

/// Impersonate the connected named pipe client and return its user SID.
///
/// Always calls `RevertToSelf` after successful impersonation and fails
/// closed if impersonation, `OpenThreadToken`, SID lookup, or
/// `RevertToSelf` fails.
pub(crate) fn impersonated_client_sid(pipe: HANDLE) -> io::Result<String> {
    // SAFETY: `pipe` is a connected server-side named pipe handle.
    let ok = unsafe { ImpersonateNamedPipeClient(pipe) };
    if ok == 0 {
        return Err(last_error());
    }
    let mut guard = RevertGuard { active: true };
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: This thread is impersonating the pipe client. OpenAsSelf=TRUE
    // performs the access check against the process context rather than the
    // client's impersonation context, avoiding recursive access failures.
    let ok = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
    if ok == 0 || token.is_null() {
        let error = last_error();
        let _ = guard.revert();
        return Err(error);
    }
    let token = OwnedHandle::new(token);
    let sid = token_user_sid(token.raw());
    // Close the token handle before reverting to self.
    drop(token);
    let reverted = guard.revert();
    match (sid, reverted) {
        (Ok(sid), Ok(())) => Ok(sid),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

fn open_existing(path: &Path, access: u32, share: u32) -> io::Result<(OwnedHandle, u32)> {
    let wide = wide_with_nul(path.as_os_str())?;
    // SAFETY: The NUL-terminated path is live and no optional pointers are used.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            access | FILE_READ_ATTRIBUTES,
            share,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(last_error());
    }
    let handle = OwnedHandle::new(raw);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The object handle and the output structure remain valid during the call.
    if unsafe { GetFileInformationByHandle(handle.raw(), &mut info) } == 0 {
        return Err(last_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to use a reparse point",
        ));
    }
    Ok((handle, info.dwFileAttributes))
}

pub(crate) fn open_private_file_parent(path: &Path) -> io::Result<OwnedHandle> {
    let (handle, attributes) = open_existing(path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
    if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "private file parent is not a directory",
        ));
    }
    Ok(handle)
}

pub(crate) fn validate_private_file_target(path: &Path) -> io::Result<()> {
    match open_existing(
        path,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    ) {
        Ok((_, attributes)) if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            "private file target is a directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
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
    let (_checked, existing) = open_existing(path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
    if existing & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "path exists and is not a directory",
        ));
    }
    descriptor.apply_dacl(path)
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
pub(crate) fn apply_owner_only_dacl(path: &Path, file_only: bool) -> io::Result<()> {
    let (_checked, attributes) = open_existing(path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
    let directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if file_only && directory {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SSH private key must be a regular file",
        ));
    }
    let user_sid = current_user_sid()?;
    let descriptor = SecurityDescriptor::from_sddl(&owner_only_sddl(&user_sid, directory))?;
    descriptor.apply_dacl(path)
}

/// Owner, protected flag, and explicit ACEs of a path's security descriptor.
pub(crate) struct DaclSummary {
    pub(crate) owner: String,
    pub(crate) protected: bool,
    pub(crate) entries: Vec<(String, u8, u8)>,
}

pub(crate) fn inspect_dacl(path: &Path) -> io::Result<DaclSummary> {
    let (handle, _) = open_existing(
        path,
        READ_CONTROL,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )?;
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut owner: PSID = ptr::null_mut();
    // SAFETY: The object handle and all out pointers are live for the call.
    let status = unsafe {
        GetSecurityInfo(
            handle.raw(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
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
            if !self.0.is_null() {
                // SAFETY: Descriptor was allocated by GetSecurityInfo.
                unsafe {
                    LocalFree(self.0 as HLOCAL);
                }
            }
        }
    }
    // Free the descriptor on every later error path (missing owner, SID
    // conversion or malformed ACL failures).
    let _guard = FreeDescriptor(descriptor);
    if owner.is_null() {
        return Err(io::Error::other("security descriptor has no owner"));
    }
    // SAFETY: `owner` is the owner SID pointer inside the live descriptor.
    if unsafe { IsValidSid(owner) } == 0 {
        return Err(io::Error::other(
            "security descriptor owner is not a valid SID",
        ));
    }
    let owner = sid_to_string(owner)?;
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
    // SAFETY: `dacl` points to an ACL inside the descriptor allocation and
    // its `AclSize` describes the bytes available for that ACL.
    let acl = unsafe { &*dacl };
    let acl_size = acl.AclSize as usize;
    if acl_size < size_of::<ACL>() {
        return Err(io::Error::other("truncated ACL header"));
    }
    let base = dacl as *const u8;
    // SAFETY: `dacl` points to a live ACL allocation of `AclSize` bytes; all
    // ACE/SID offsets are bounds-checked below before any further pointer use.
    let acl_bytes = unsafe { slice::from_raw_parts(base, acl_size) };
    let spans = crate::acl_bounds::parse_acl_aces(
        acl_bytes,
        acl.AceCount,
        size_of::<ACCESS_ALLOWED_ACE>(),
        std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart),
    )?;
    let mut entries = Vec::with_capacity(spans.len());
    for span in spans {
        let sid_string = match span.sid_offset {
            Some(offset) => {
                if offset >= acl_bytes.len() {
                    return Err(io::Error::other("ACL SID offset exceeds ACL bounds"));
                }
                // SAFETY: `parse_acl_aces` verified that the SID (including
                // its header, sub-authority array and capacity) fits inside
                // this ACL allocation.
                let sid = acl_bytes[offset..].as_ptr() as PSID;
                // SAFETY: `sid` is a validated pointer within `acl_bytes`.
                if unsafe { IsValidSid(sid) } == 0 {
                    return Err(io::Error::other("ACL entry contains an invalid SID"));
                }
                // SAFETY: `IsValidSid` succeeded for a SID within bounds.
                let sid_length = unsafe { GetLengthSid(sid) } as usize;
                if sid_length == 0
                    || sid_length != span.sid_length
                    || sid_length > span.sid_capacity
                {
                    return Err(io::Error::other("ACL entry SID exceeds ACE bounds"));
                }
                sid_to_string(sid)?
            }
            None => String::new(),
        };
        entries.push((sid_string, span.ace_type, span.ace_flags));
    }
    Ok(DaclSummary {
        owner,
        protected,
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sddl_is_protected_and_limited_to_expected_principals() {
        let dir = owner_only_sddl("S-1-5-21-1", true);
        assert_eq!(
            dir,
            "O:S-1-5-21-1D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;S-1-5-21-1)"
        );
        let file = owner_only_sddl("S-1-5-21-1", false);
        assert_eq!(file, "O:S-1-5-21-1D:P(A;;FA;;;SY)(A;;FA;;;S-1-5-21-1)");
        let pipe = pipe_sddl("S-1-5-21-1");
        assert_eq!(pipe, "O:S-1-5-21-1D:P(A;;GA;;;S-1-5-21-1)");
        for sddl in [dir, file, pipe] {
            assert!(sddl.starts_with("O:S-1-5-21-1D:P"));
            assert!(!sddl.contains(";;;WD)"));
            assert!(!sddl.contains(";;;BU)"));
            assert!(!sddl.contains(";;;AU)"));
        }
    }
}
