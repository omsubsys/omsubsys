//! Per-run named pipes restricted to the current user.
//!
//! A server uses a fresh 256-bit random pipe name, `FILE_FLAG_FIRST_PIPE_INSTANCE`,
//! a current-user-only protected DACL, and `PIPE_REJECT_REMOTE_CLIENTS`.
//! [PipeEndpoint] describes one shared pipe name and peer-SID expectation so a
//! server loop can bind the first instance, accept one client, and only then
//! bind the next instance. The single-pending-listener contract is enforced by
//! that call sequence: Windows requires the same `nMaxInstances` value on every
//! instance of a pipe and counts all open instances (connected plus listening),
//! so it cannot express a pending-only limit. The
//! unguessable name prevents guessing/squatting, but
//! authorization relies on the DACL plus peer identity validation: after a
//! client connects, the server calls `ImpersonateNamedPipeClient`, reads the
//! impersonation thread token's user SID with `OpenThreadToken`, compares it
//! to the current user, and always calls `RevertToSelf` (including on failure).
//! Any step that fails or any mismatched identity rejects and disconnects the
//! client.

use std::io::{self, Read, Write};

/// A listening named pipe server with a unique per-run name.
pub struct PipeServer {
    name: String,
    #[cfg(windows)]
    handle: crate::sys::OwnedHandle,
    #[cfg(windows)]
    expected_sid: String,
}

// SAFETY: `PipeServer` owns a single named-pipe handle; moving it to another
// thread transfers exclusive ownership and no thread shares access to it.
unsafe impl Send for PipeServer {}

impl PipeServer {
    /// Create a current-user-only pipe with a random name: `\\.\pipe\<prefix>-<token>`.
    pub fn new(prefix: &str) -> io::Result<Self> {
        validate_pipe_prefix(prefix)?;
        let token = crate::random_token()?;
        let name = format_pipe_name(prefix, token.expose_secret());
        debug_assert!(validate_pipe_name(&name).is_ok());
        Self::create(name)
    }

    /// Create the first instance of a multi-client pipe with a random name.
    ///
    /// The first instance keeps `FILE_FLAG_FIRST_PIPE_INSTANCE` to prevent
    /// squatting. Use [`PipeEndpoint`] directly when an accept loop needs to
    /// bind the next listening instance after each accept.
    pub fn new_shared(prefix: &str) -> io::Result<Self> {
        PipeEndpoint::new_shared(prefix)?.bind_first()
    }

    /// The full pipe path clients pass to [`PipeClient::connect`].
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Wait for one client and validate its identity as the current user.
    ///
    /// Validation impersonates the pipe client (`ImpersonateNamedPipeClient`),
    /// inspects the thread token's user SID, and always calls `RevertToSelf`
    /// before returning. Failures fail closed. On identity mismatch the
    /// connection is disconnected and closed and
    /// [`io::ErrorKind::PermissionDenied`] is returned.
    pub fn accept(self) -> io::Result<PipeConnection> {
        #[cfg(windows)]
        {
            accept_windows(self)
        }
        #[cfg(not(windows))]
        {
            let _ = self;
            Err(crate::unsupported("named pipes"))
        }
    }

    #[cfg(windows)]
    fn create(name: String) -> io::Result<Self> {
        create_pipe_config(name, None, 1, true)
    }

    #[cfg(not(windows))]
    fn create(_name: String) -> io::Result<Self> {
        Err(crate::unsupported("named pipes"))
    }

    /// Test-only constructor that expects a different peer SID while keeping
    /// the current-user DACL, for exercising the post-connect rejection path.
    #[cfg(all(windows, any(test, feature = "test-support")))]
    pub fn new_with_expected_sid_for_test(prefix: &str, expected_sid: &str) -> io::Result<Self> {
        validate_pipe_prefix(prefix)?;
        let token = crate::random_token()?;
        let name = format_pipe_name(prefix, token.expose_secret());
        debug_assert!(validate_pipe_name(&name).is_ok());
        create_pipe_config(name, Some(expected_sid), 1, true)
    }
}

/// Shared name and peer-SID expectation for a multi-client pipe.
///
/// The accept loop binds the first instance with [`PipeEndpoint::bind_first`],
/// blocks in [`PipeServer::accept`], and only after it returns binds the next
/// single pending listening instance with [`PipeEndpoint::bind_next`]. This
/// keeps one documented pending listener at a time and avoids relying on
/// unspecified pairing between pre-created instances. Each instance enforces
/// the current-user DACL and peer-SID check.
///
/// Both `bind_first` and `bind_next` use the same `nMaxInstances` value (255)
/// because Windows requires it to match across instances and counts active
/// connected instances too. The one-pending-listener invariant is therefore a
/// sequencing contract of this API, not a kernel-enforced pending limit.
#[derive(Clone)]
pub struct PipeEndpoint {
    name: String,
    #[cfg(windows)]
    expected_sid: String,
}

impl PipeEndpoint {
    /// Generates a random this-user multi-client pipe endpoint.
    pub fn new_shared(prefix: &str) -> io::Result<Self> {
        validate_pipe_prefix(prefix)?;
        let token = crate::random_token()?;
        let name = format_pipe_name(prefix, token.expose_secret());
        debug_assert!(validate_pipe_name(&name).is_ok());
        #[cfg(windows)]
        {
            let expected_sid = crate::acl::current_user_sid()?;
            Ok(Self { name, expected_sid })
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            Err(crate::unsupported("named pipes"))
        }
    }

    /// Full pipe path clients connect to.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Binds the first listening instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`).
    pub fn bind_first(&self) -> io::Result<PipeServer> {
        validate_pipe_name(&self.name)?;
        #[cfg(windows)]
        {
            create_pipe_config(
                self.name.clone(),
                Some(self.expected_sid.as_str()),
                PIPE_UNLIMITED_INSTANCES,
                true,
            )
        }
        #[cfg(not(windows))]
        {
            Err(crate::unsupported("named pipes"))
        }
    }

    /// Binds the next listening instance with the same name and peer check.
    ///
    /// Call only after the previous listener has been accepted (the accept loop
    /// binds one pending listener at a time). `nMaxInstances` stays at 255 for
    /// consistency with the first instance and to leave room for active
    /// connections; see the type-level contract.
    pub fn bind_next(&self) -> io::Result<PipeServer> {
        validate_pipe_name(&self.name)?;
        #[cfg(windows)]
        {
            create_pipe_config(
                self.name.clone(),
                Some(self.expected_sid.as_str()),
                PIPE_UNLIMITED_INSTANCES,
                false,
            )
        }
        #[cfg(not(windows))]
        {
            Err(crate::unsupported("named pipes"))
        }
    }
}

/// A connection returned by [`PipeServer::accept`] or [`PipeClient::connect`].
pub struct PipeConnection {
    #[cfg(windows)]
    file: std::fs::File,
    #[cfg(not(windows))]
    _private: (),
}

impl Read for PipeConnection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            self.file.read(buffer)
        }
        #[cfg(not(windows))]
        {
            let _ = buffer;
            Err(crate::unsupported("named pipes"))
        }
    }
}

impl Write for PipeConnection {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            self.file.write(buffer)
        }
        #[cfg(not(windows))]
        {
            let _ = buffer;
            Err(crate::unsupported("named pipes"))
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        {
            self.file.flush()
        }
        #[cfg(not(windows))]
        {
            Err(crate::unsupported("named pipes"))
        }
    }
}

/// Client end of an omsubsys named pipe.
pub struct PipeClient;

impl PipeClient {
    /// Connect to a pipe created by [`PipeServer`].
    ///
    /// The handle is opened with identification-level impersonation so the
    /// server can verify the client's user without gaining full impersonation
    /// rights.
    pub fn connect(name: &str) -> io::Result<PipeConnection> {
        validate_pipe_name(name)?;
        #[cfg(windows)]
        {
            connect_windows(name)
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            Err(crate::unsupported("named pipes"))
        }
    }

    /// Waits up to `timeout_ms` for a named-pipe instance to become available
    /// (`WaitNamedPipeW`). Useful after a connect fails with `ERROR_PIPE_BUSY`.
    pub fn wait_for_available(name: &str, timeout_ms: u32) -> io::Result<()> {
        validate_pipe_name(name)?;
        #[cfg(windows)]
        {
            use crate::sys::{last_error, wide_with_nul};
            use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

            let wide = wide_with_nul(std::ffi::OsStr::new(name))?;
            // SAFETY: `wide` is a NUL-terminated UTF-16 pipe name.
            let ok = unsafe { WaitNamedPipeW(wide.as_ptr(), timeout_ms) };
            if ok == 0 { Err(last_error()) } else { Ok(()) }
        }
        #[cfg(not(windows))]
        {
            let _ = timeout_ms;
            Err(crate::unsupported("named pipes"))
        }
    }
}

const PIPE_NAME_PREFIX: &str = r"\\.\pipe\";
const PIPE_NAME_MAX_LEN: usize = 200;
const PIPE_TOKEN_HEX_LEN: usize = crate::random::TOKEN_BYTES * 2;
/// Derived from the full-name limit: prefix + `-` + 64-char token must fit.
const PIPE_PREFIX_MAX_LEN: usize =
    PIPE_NAME_MAX_LEN - PIPE_NAME_PREFIX.len() - 1 - PIPE_TOKEN_HEX_LEN;
const _: () = assert!(
    PIPE_NAME_PREFIX.len() + PIPE_PREFIX_MAX_LEN + 1 + PIPE_TOKEN_HEX_LEN <= PIPE_NAME_MAX_LEN
);

fn validate_pipe_prefix(prefix: &str) -> io::Result<()> {
    let valid = !prefix.is_empty()
        && prefix.len() <= PIPE_PREFIX_MAX_LEN
        && prefix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "pipe prefix must be 1-{PIPE_PREFIX_MAX_LEN} ASCII letters, digits, '-', '_' or '.'"
            ),
        ));
    }
    Ok(())
}

fn format_pipe_name(prefix: &str, token: &str) -> String {
    format!("{PIPE_NAME_PREFIX}{prefix}-{token}")
}

fn validate_pipe_name(name: &str) -> io::Result<()> {
    let Some(suffix) = name.strip_prefix(PIPE_NAME_PREFIX) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pipe name must start with \\\\.\\pipe\\",
        ));
    };
    let valid = !suffix.is_empty()
        && name.len() <= PIPE_NAME_MAX_LEN
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pipe name contains invalid characters",
        ));
    }
    Ok(())
}

/// Maximum named-pipe instances per pipe object.
///
/// Windows requires the same value for every instance of a pipe and counts
/// active connections as well as listening instances. Keeping it at 255 lets
/// `bind_next` succeed while previous connections remain open; the
/// one-pending-listener limit is maintained by `PipeEndpoint` sequencing.
#[cfg(windows)]
const PIPE_UNLIMITED_INSTANCES: u32 = 255;

#[cfg(windows)]
fn create_pipe_config(
    name: String,
    expected_override: Option<&str>,
    max_instances: u32,
    first_instance: bool,
) -> io::Result<PipeServer> {
    use crate::acl::{SecurityDescriptor, current_user_sid, pipe_sddl};
    use crate::sys::{OwnedHandle, last_error, wide_with_nul};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    let owner_sid = current_user_sid()?;
    let expected_sid = expected_override
        .map(str::to_owned)
        .unwrap_or_else(|| owner_sid.clone());
    let descriptor = SecurityDescriptor::from_sddl(&pipe_sddl(&owner_sid))?;
    let attributes = descriptor.attributes();
    let wide = wide_with_nul(std::ffi::OsStr::new(&name))?;
    // SAFETY: `wide` is NUL-terminated and `attributes` holds a live security
    // descriptor for the call. FIRST_PIPE_INSTANCE prevents squatting a name.
    let open_mode = if first_instance {
        PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        PIPE_ACCESS_DUPLEX
    };
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            max_instances,
            4096,
            4096,
            0,
            &attributes,
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(last_error());
    }
    Ok(PipeServer {
        name,
        handle: OwnedHandle::new(handle),
        expected_sid,
    })
}

#[cfg(windows)]
fn accept_windows(server: PipeServer) -> io::Result<PipeConnection> {
    use crate::sys::last_error;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe};

    let PipeServer {
        name: _,
        handle,
        expected_sid,
    } = server;
    let raw = handle.into_raw();
    // SAFETY: `raw` is a valid listening named pipe handle.
    let ok = unsafe { ConnectNamedPipe(raw, std::ptr::null_mut()) };
    if ok == 0 {
        let error = last_error();
        if error.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
            // SAFETY: `raw` is owned by us and was not handed to std::fs::File.
            unsafe {
                CloseHandle(raw);
            }
            return Err(error);
        }
    }
    let actual_sid = crate::acl::impersonated_client_sid(raw);
    let valid = matches!(&actual_sid, Ok(sid) if sid == &expected_sid);
    if !valid {
        // SAFETY: `raw` is still owned by us; disconnect the rejected client
        // and close the server handle.
        unsafe {
            DisconnectNamedPipe(raw);
            CloseHandle(raw);
        }
        return match actual_sid {
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "named pipe client is not the current user",
            )),
            Err(error) => Err(error),
        };
    }
    // SAFETY: `raw` is a connected pipe handle and ownership moves into File.
    let file = unsafe { std::fs::File::from_raw_handle(raw as RawHandle) };
    Ok(PipeConnection { file })
}

#[cfg(windows)]
fn connect_windows(name: &str) -> io::Result<PipeConnection> {
    use crate::sys::{last_error, wide_with_nul};
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT,
    };

    let wide = wide_with_nul(std::ffi::OsStr::new(name))?;
    // SAFETY: `wide` is NUL-terminated. SQOS_IDENTIFICATION limits how much
    // the server can impersonate this client.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_READ | FILE_GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(last_error());
    }
    // SAFETY: `handle` is a connected pipe handle and ownership moves into File.
    let file = unsafe { std::fs::File::from_raw_handle(handle as RawHandle) };
    Ok(PipeConnection { file })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_names_and_prefixes_are_validated() {
        assert_eq!(
            format_pipe_name("omsubsys", "abc"),
            r"\\.\pipe\omsubsys-abc"
        );
        for good in ["omsubsys", "omsubsys-test_1.v2"] {
            assert!(validate_pipe_prefix(good).is_ok(), "{good}");
        }
        let max_prefix = "a".repeat(PIPE_PREFIX_MAX_LEN);
        assert!(validate_pipe_prefix(&max_prefix).is_ok());
        let max_name = format_pipe_name(&max_prefix, &"0".repeat(PIPE_TOKEN_HEX_LEN));
        assert!(validate_pipe_name(&max_name).is_ok());
        assert_eq!(max_name.len(), PIPE_NAME_MAX_LEN);
        for bad in [
            "",
            "a b",
            "a/b",
            "a\\b",
            "a:b",
            &"a".repeat(PIPE_PREFIX_MAX_LEN + 1),
        ] {
            assert!(validate_pipe_prefix(bad).is_err(), "{bad}");
        }
        assert!(validate_pipe_name(r"\\.\pipe\omsubsys-abc").is_ok());
        for bad in [
            "",
            "omsubsys-abc",
            r"\\.\pipe\\",
            r"\\.\pipe\a\b",
            r"\\.\pipe\has space",
        ] {
            assert!(validate_pipe_name(bad).is_err(), "{bad}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn pipes_are_unsupported_off_windows() {
        assert_eq!(
            PipeServer::new("omsubsys").err().unwrap().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            PipeClient::connect(r"\\.\pipe\omsubsys-abc")
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::Unsupported
        );
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::io::ErrorKind;
        use std::thread;

        #[test]
        fn per_run_pipe_names_are_unique() {
            let first = PipeServer::new("omsubsys-test").unwrap();
            let second = PipeServer::new("omsubsys-test").unwrap();
            assert_ne!(first.name(), second.name());
            assert!(first.name().starts_with(r"\\.\pipe\omsubsys-test-"));
            assert_eq!(first.name().len(), r"\\.\pipe\omsubsys-test-".len() + 64);
        }

        #[test]
        fn current_user_client_is_accepted_and_round_trips() {
            let server = PipeServer::new("omsubsys-test").unwrap();
            let name = server.name().to_owned();
            let client = thread::spawn(move || {
                let mut connection = PipeClient::connect(&name).unwrap();
                connection.write_all(b"hello").unwrap();
                let mut buffer = [0u8; 5];
                connection.read_exact(&mut buffer).unwrap();
                assert_eq!(&buffer, b"world");
            });
            let mut connection = server.accept().unwrap();
            let mut buffer = [0u8; 5];
            connection.read_exact(&mut buffer).unwrap();
            assert_eq!(&buffer, b"hello");
            connection.write_all(b"world").unwrap();
            client.join().unwrap();
        }

        #[test]
        fn mismatched_peer_identity_is_rejected() {
            // Allow the current user through the pipe DACL but demand a
            // different token user SID; the post-connect identity check must
            // reject and disconnect the client.
            let server =
                PipeServer::new_with_expected_sid_for_test("omsubsys-test", "S-1-5-18").unwrap();
            let name = server.name().to_owned();
            let client = thread::spawn(move || {
                if let Ok(mut connection) = PipeClient::connect(&name) {
                    let _ = connection.write_all(b"untrusted");
                }
            });
            let result = server.accept();
            assert!(
                matches!(&result, Err(error) if error.kind() == ErrorKind::PermissionDenied),
                "expected PermissionDenied, got {:?}",
                result.err().map(|error| error.kind())
            );
            client.join().unwrap();
        }
    }
}
