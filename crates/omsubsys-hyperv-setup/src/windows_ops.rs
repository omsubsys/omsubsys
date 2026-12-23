//! Elevated Windows helper implementation.
//!
//! Only this module (compiled into the helper binary) performs privileged
//! mutations: enabling the fixed Hyper-V optional feature through the DISM API
//! and adding the interactive session user to the built-in Hyper-V
//! Administrators group. Nothing here installs a persistent service, task or
//! startup entry, and no caller-supplied paths or commands are accepted.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_MEMBER_IN_ALIAS, ERROR_NO_SUCH_ALIAS, ERROR_NO_SUCH_USER, ERROR_SERVICE_ALREADY_RUNNING,
    GetLastError, LocalFree,
};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    LOCALGROUP_MEMBERS_INFO_3, NERR_GroupNotFound, NERR_UserNotFound, NetLocalGroupAddMembers,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::PSID;
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTSDomainName, WTSFreeMemory,
    WTSQuerySessionInformationW, WTSUserName,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT, SERVICE_START,
    StartServiceW,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

use crate::evaluate::evaluate_host;
use crate::helper::{EnableOutcome, GrantOutcome, HelperError, HelperOperations, HelperStatus};
use crate::model::{CapabilityReport, HYPERV_ADMIN_GROUP_SID, REQUIRED_HYPERV_FEATURES};
use crate::probe::{ProbeError, probe_host};

const ONLINE_IMAGE: &str = "DISM_{53BFAE52-B167-4E2F-A258-0A37B57FF845}";
const HYPERV_PARENT_FEATURE: &str = "Microsoft-Hyper-V";
const DISM_PACKAGE_NONE: i32 = 0;
const DISM_STATE_INSTALLED: i32 = 4;
const DISM_STATE_INSTALL_PENDING: i32 = 5;
/// `HRESULT_FROM_WIN32(ERROR_SUCCESS_REBOOT_REQUIRED)` (3010).
const HRESULT_REBOOT_REQUIRED: i32 = 0x8007_0BC2_u32 as i32;

fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_os_error() -> io::Error {
    // SAFETY: GetLastError has no preconditions.
    let code = unsafe { GetLastError() };
    io::Error::from_raw_os_error(code as i32)
}

fn hresult_text(hr: i32) -> String {
    format!("HRESULT 0x{:08x}", hr as u32)
}

mod dism_ffi {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, FARPROC, FreeLibrary, HANDLE, HMODULE,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    use crate::helper::HelperError;

    #[repr(C)]
    pub(super) struct DismFeatureInfo {
        pub feature_name: *const u16,
        pub feature_state: i32,
        pub display_name: *const u16,
        pub description: *const u16,
        pub restart_required: i32,
        pub custom_property: *const c_void,
        pub custom_property_count: u32,
    }

    pub(super) type DismInitializeFn =
        unsafe extern "system" fn(i32, *const u16, *const u16) -> i32;
    pub(super) type DismShutdownFn = unsafe extern "system" fn() -> i32;
    pub(super) type DismOpenSessionFn =
        unsafe extern "system" fn(*const u16, *const u16, *const u16, *mut u32) -> i32;
    pub(super) type DismCloseSessionFn = unsafe extern "system" fn(u32) -> i32;
    pub(super) type DismGetFeatureInfoFn = unsafe extern "system" fn(
        u32,
        *const u16,
        *const u16,
        i32,
        *mut *mut DismFeatureInfo,
    ) -> i32;
    pub(super) type DismEnableFeatureFn = unsafe extern "system" fn(
        u32,
        *const u16,
        *const u16,
        i32,
        i32,
        *const *const u16,
        u32,
        i32,
        HANDLE,
        *const c_void,
        *mut c_void,
    ) -> i32;
    pub(super) type DismDeleteFn = unsafe extern "system" fn(*mut c_void) -> i32;

    /// Runtime-resolved `dismapi.dll` entry points.
    ///
    /// The module handle is kept loaded for the whole process lifetime (the
    /// `OnceLock` value is never dropped/freed), so every function pointer is
    /// valid whenever it is called. This avoids any `dismapi.lib` link-time
    /// dependency, which standard Windows build images may not provide.
    pub(super) struct DismApi {
        _library: HMODULE,
        pub(super) initialize: DismInitializeFn,
        pub(super) shutdown: DismShutdownFn,
        pub(super) open_session: DismOpenSessionFn,
        pub(super) close_session: DismCloseSessionFn,
        pub(super) get_feature_info: DismGetFeatureInfoFn,
        pub(super) enable_feature: DismEnableFeatureFn,
        pub(super) delete: DismDeleteFn,
    }

    // SAFETY: `HMODULE` is a process-wide module handle kept loaded until
    // process exit; all function pointers are plain code addresses from that
    // module and the DISM API functions are safe to call across threads.
    unsafe impl Send for DismApi {}
    unsafe impl Sync for DismApi {}

    fn load_symbol<T: Copy>(module: HMODULE, name: &'static [u8]) -> Result<T, String> {
        debug_assert_eq!(name.last(), Some(&0));
        // SAFETY: `module` is a live module handle and `name` is a static
        // NUL-terminated ASCII symbol name.
        let symbol: FARPROC = unsafe { GetProcAddress(module, name.as_ptr()) };
        let Some(symbol) = symbol else {
            let readable = String::from_utf8_lossy(&name[..name.len().saturating_sub(1)]);
            return Err(format!(
                "dismapi.dll is missing required export `{readable}`"
            ));
        };
        if size_of::<T>() != size_of::<FARPROC>() {
            return Err("dismapi.dll symbol pointer size mismatch".to_owned());
        }
        // SAFETY: Callers only instantiate `T` with the exact
        // `unsafe extern "system" fn(...)` signature documented for the named
        // DISM export, and `symbol` is a non-null code pointer from the loaded
        // module whose size was checked above.
        Ok(unsafe { std::mem::transmute_copy::<unsafe extern "system" fn() -> isize, T>(&symbol) })
    }

    pub(super) fn system32_dismapi_path() -> Result<Vec<u16>, HelperError> {
        let mut capacity = 260usize;
        loop {
            let mut buffer = vec![0u16; capacity];
            // SAFETY: `buffer` is writable for `capacity` UTF-16 units.
            let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), capacity as u32) };
            if len == 0 {
                return Err(HelperError::EnableFailed(format!(
                    "GetSystemDirectoryW failed: {}",
                    super::last_os_error()
                )));
            }
            let len = len as usize;
            if len < capacity {
                buffer.truncate(len);
                buffer.extend("\\dismapi.dll".encode_utf16());
                buffer.push(0);
                return Ok(buffer);
            }
            capacity = len.saturating_add(1);
            if capacity > 32_768 {
                return Err(HelperError::EnableFailed(
                    "GetSystemDirectoryW returned an oversized path".to_owned(),
                ));
            }
        }
    }

    fn load_api() -> Result<DismApi, HelperError> {
        let library_name = system32_dismapi_path()?;
        // Restrict the DLL search to System32 with an explicit full path; never
        // load dismapi.dll from CWD or PATH in this elevated helper.
        // SAFETY: `library_name` is a NUL-terminated full System32 path;
        // LOAD_LIBRARY_SEARCH_SYSTEM32 prevents CWD/PATH resolution.
        let module = unsafe {
            LoadLibraryExW(
                library_name.as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            let error = super::last_os_error();
            let message = format!(
                "could not load dismapi.dll from System32 (Windows DISM servicing API unavailable or blocked): {error}"
            );
            if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
                return Err(HelperError::PolicyBlocked(message));
            }
            return Err(HelperError::EnableFailed(message));
        }
        let resolved = (|| -> Result<DismApi, String> {
            Ok(DismApi {
                _library: module,
                initialize: load_symbol(module, b"DismInitialize\0")?,
                shutdown: load_symbol(module, b"DismShutdown\0")?,
                open_session: load_symbol(module, b"DismOpenSession\0")?,
                close_session: load_symbol(module, b"DismCloseSession\0")?,
                get_feature_info: load_symbol(module, b"DismGetFeatureInfo\0")?,
                enable_feature: load_symbol(module, b"DismEnableFeature\0")?,
                delete: load_symbol(module, b"DismDelete\0")?,
            })
        })();
        match resolved {
            Ok(api) => Ok(api),
            Err(message) => {
                // SAFETY: `module` was loaded above and has not been published.
                unsafe {
                    FreeLibrary(module);
                }
                Err(HelperError::EnableFailed(message))
            }
        }
    }

    /// Load and cache the DISM API for the process lifetime.
    pub(super) fn api() -> Result<&'static DismApi, HelperError> {
        static DISM_API: OnceLock<Result<DismApi, HelperError>> = OnceLock::new();
        match DISM_API.get_or_init(load_api) {
            Ok(api) => Ok(api),
            Err(error) => Err(error.clone()),
        }
    }
}

struct DismShutdownGuard {
    api: &'static dism_ffi::DismApi,
}

impl Drop for DismShutdownGuard {
    fn drop(&mut self) {
        // SAFETY: Matches a successful DismInitialize call in this process;
        // `self.api` is retained for the process lifetime.
        unsafe {
            (self.api.shutdown)();
        }
    }
}

struct DismSession {
    session: u32,
    api: &'static dism_ffi::DismApi,
    _shutdown: DismShutdownGuard,
}

impl Drop for DismSession {
    fn drop(&mut self) {
        // SAFETY: `self.session` was returned by DismOpenSession and
        // `self.api` is retained for the process lifetime.
        unsafe {
            (self.api.close_session)(self.session);
        }
    }
}

fn open_dism_session() -> Result<DismSession, HelperError> {
    let api = dism_ffi::api()?;
    // DismLogErrorsWarningsInfo = 2; default log/scratch paths keep the
    // helper free of caller-controlled paths.
    // SAFETY: Null log/scratch paths select Windows defaults and `api` is the
    // process-lifetime resolved function table.
    let hr = unsafe { (api.initialize)(2, ptr::null(), ptr::null()) };
    if hr != 0 {
        return Err(HelperError::EnableFailed(format!(
            "DismInitialize failed: {}",
            hresult_text(hr)
        )));
    }
    let shutdown = DismShutdownGuard { api };
    let online = wide_nul(ONLINE_IMAGE);
    let mut session = 0u32;
    // SAFETY: `online` is NUL-terminated, `session` is a valid out pointer and
    // `api` is the process-lifetime resolved function table.
    let hr = unsafe { (api.open_session)(online.as_ptr(), ptr::null(), ptr::null(), &mut session) };
    if hr != 0 {
        return Err(HelperError::EnableFailed(format!(
            "DismOpenSession failed: {}",
            hresult_text(hr)
        )));
    }
    Ok(DismSession {
        session,
        api,
        _shutdown: shutdown,
    })
}

fn dism_feature(session: &DismSession, name: &str) -> Result<(i32, i32), i32> {
    let feature_name = wide_nul(name);
    let mut info: *mut dism_ffi::DismFeatureInfo = ptr::null_mut();
    // SAFETY: `feature_name` is NUL-terminated, `info` is a valid out pointer
    // and `session.api` is the process-lifetime resolved function table. The
    // returned structure is released with DismDelete below.
    let hr = unsafe {
        (session.api.get_feature_info)(
            session.session,
            feature_name.as_ptr(),
            ptr::null(),
            0,
            &mut info,
        )
    };
    if hr != 0 || info.is_null() {
        if !info.is_null() {
            // SAFETY: `info` was allocated by DismGetFeatureInfo.
            unsafe {
                (session.api.delete)(info.cast());
            }
        }
        return Err(hr);
    }
    // SAFETY: `info` points to a valid DISM structure while owned here.
    let snapshot = unsafe { ((*info).feature_state, (*info).restart_required) };
    // SAFETY: `info` was allocated by DismGetFeatureInfo.
    unsafe {
        (session.api.delete)(info.cast());
    }
    Ok(snapshot)
}

fn all_required_features_installed(session: &DismSession) -> bool {
    REQUIRED_HYPERV_FEATURES.iter().all(|name| {
        matches!(dism_feature(session, name), Ok((state, _)) if state == DISM_STATE_INSTALLED)
    })
}

fn enable_hyperv_native() -> Result<EnableOutcome, HelperError> {
    let session = open_dism_session()?;
    let mut all_installed = true;
    let mut needs_enable = false;
    let mut pending_reboot = false;
    for name in REQUIRED_HYPERV_FEATURES {
        let (state, restart_required) = dism_feature(&session, name).map_err(|hr| {
            HelperError::EnableFailed(format!("DismGetFeatureInfo({name}): {}", hresult_text(hr)))
        })?;
        match state {
            DISM_STATE_INSTALLED => {
                if restart_required != 0 {
                    pending_reboot = true;
                }
            }
            DISM_STATE_INSTALL_PENDING => {
                all_installed = false;
                pending_reboot = true;
            }
            _ => {
                all_installed = false;
                needs_enable = true;
            }
        }
    }
    if !needs_enable && pending_reboot {
        return Ok(EnableOutcome {
            already_enabled: true,
            reboot_required: true,
        });
    }
    if all_installed {
        start_required_services()?;
        return Ok(EnableOutcome {
            already_enabled: true,
            reboot_required: false,
        });
    }

    let feature = wide_nul(HYPERV_PARENT_FEATURE);
    // EnableAll = TRUE (1) so Hyper-V dependencies are enabled atomically.
    // SAFETY: `feature` is NUL-terminated; remaining optional pointers are null
    // and `session.session` and `session.api` are valid for the process
    // lifetime.
    let hr = unsafe {
        (session.api.enable_feature)(
            session.session,
            feature.as_ptr(),
            ptr::null(),       // Identifier
            DISM_PACKAGE_NONE, // DismPackageIdentifier
            1,                 // LimitAccess
            ptr::null(),       // SourcePaths
            0,                 // SourcePathCount
            1,                 // EnableAll
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
        )
    };
    if hr != 0 && hr != HRESULT_REBOOT_REQUIRED {
        return Err(HelperError::EnableFailed(format!(
            "DismEnableFeature({HYPERV_PARENT_FEATURE}) failed: {}",
            hresult_text(hr)
        )));
    }
    let reboot_required = hr == HRESULT_REBOOT_REQUIRED
        || !all_required_features_installed(&session)
        || match dism_feature(&session, HYPERV_PARENT_FEATURE) {
            Ok((state, restart_required)) => state != DISM_STATE_INSTALLED || restart_required != 0,
            Err(_) => true,
        };
    if !reboot_required {
        start_required_services()?;
    }
    Ok(EnableOutcome {
        already_enabled: false,
        reboot_required,
    })
}

struct ScHandle(windows_sys::Win32::System::Services::SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a live service/SCM handle owned by self.
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

fn start_required_services() -> Result<(), HelperError> {
    // SAFETY: SC_MANAGER_CONNECT has no preconditions.
    let manager = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err(HelperError::EnableFailed(format!(
            "OpenSCManagerW failed: {}",
            last_os_error()
        )));
    }
    let manager = ScHandle(manager);
    for name in crate::model::REQUIRED_HYPERV_SERVICES {
        let wide = wide_nul(name);
        // SAFETY: `manager.0` is valid and `wide` is NUL-terminated.
        let service = unsafe {
            OpenServiceW(
                manager.0,
                wide.as_ptr(),
                SERVICE_START | windows_sys::Win32::System::Services::SERVICE_QUERY_STATUS,
            )
        };
        if service.is_null() {
            return Err(HelperError::EnableFailed(format!(
                "OpenServiceW({name}) failed: {}",
                last_os_error()
            )));
        }
        let service = ScHandle(service);
        // SAFETY: `service.0` is a valid service handle; no service args.
        let ok = unsafe { StartServiceW(service.0, 0, ptr::null()) };
        if ok == 0 {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { GetLastError() };
            if code != ERROR_SERVICE_ALREADY_RUNNING {
                return Err(HelperError::EnableFailed(format!(
                    "StartServiceW({name}) failed: {}",
                    io::Error::from_raw_os_error(code as i32)
                )));
            }
        }
    }
    Ok(())
}

fn query_wts_string(
    session_id: u32,
    info_class: windows_sys::Win32::System::RemoteDesktop::WTS_INFO_CLASS,
) -> Result<String, HelperError> {
    let mut buffer: *mut u16 = ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: `buffer` and `bytes` are valid out pointers for the WTS API.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session_id,
            info_class,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 || buffer.is_null() {
        if !buffer.is_null() {
            // SAFETY: buffer was allocated by WTSQuerySessionInformationW.
            unsafe {
                WTSFreeMemory(buffer.cast());
            }
        }
        return Err(HelperError::GrantFailed(format!(
            "WTSQuerySessionInformationW failed: {}",
            last_os_error()
        )));
    }
    let max_units = (bytes as usize) / 2;
    let mut length = 0usize;
    while length < max_units {
        // SAFETY: WTS returned `bytes` readable bytes at `buffer`.
        if unsafe { *buffer.add(length) } == 0 {
            break;
        }
        length += 1;
    }
    // SAFETY: `length` units are readable before the terminator.
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(buffer, length) });
    // SAFETY: buffer was allocated by WTSQuerySessionInformationW.
    unsafe {
        WTSFreeMemory(buffer.cast());
    }
    Ok(text)
}

/// Resolve the account of the interactive session hosting the helper process.
///
/// Precondition: the helper is launched from the user's interactive session.
/// WTS reports that session's logged-in console user, not alternate
/// administrator credentials typed into an over-the-shoulder UAC prompt.
fn interactive_session_user() -> Result<String, HelperError> {
    let mut session_id = 0u32;
    // SAFETY: GetCurrentProcessId has no preconditions and `session_id` is a
    // valid out pointer.
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) };
    if ok == 0 {
        return Err(HelperError::GrantFailed(format!(
            "ProcessIdToSessionId failed: {}",
            last_os_error()
        )));
    }
    let user = query_wts_string(session_id, WTSUserName)?;
    let domain = query_wts_string(session_id, WTSDomainName)?;
    if !valid_account_component(&user) || !valid_account_component(&domain) && !domain.is_empty() {
        return Err(HelperError::GrantFailed(
            "interactive session user or domain is invalid".to_owned(),
        ));
    }
    if domain.is_empty() {
        Ok(user)
    } else {
        Ok(format!("{domain}\\{user}"))
    }
}

fn valid_account_component(text: &str) -> bool {
    !text.is_empty()
        && text.encode_utf16().count() <= 256
        && !text
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\\' | '/' | '\0'))
}

fn localized_group_name(sid_text: &str) -> Result<Vec<u16>, HelperError> {
    let sid_wide = wide_nul(sid_text);
    let mut raw_sid: PSID = ptr::null_mut();
    // SAFETY: `sid_wide` is NUL-terminated and `raw_sid` is a valid out pointer.
    let ok = unsafe { ConvertStringSidToSidW(sid_wide.as_ptr(), &mut raw_sid) };
    if ok == 0 || raw_sid.is_null() {
        return Err(HelperError::GrantFailed(format!(
            "ConvertStringSidToSidW failed: {}",
            last_os_error()
        )));
    }
    // SAFETY: raw_sid is live until LocalFree below.
    let result = unsafe { crate::probe::group_name_from_sid(raw_sid) };
    // SAFETY: raw_sid was allocated by ConvertStringSidToSidW. LocalFree only
    // returns a non-null handle on failure, and this transient SID has no
    // recovery path, so the return value is intentionally ignored.
    unsafe {
        let _ = LocalFree(raw_sid.cast());
    }
    result.map_err(|error| HelperError::GrantFailed(error.to_string()))
}

fn grant_status_outcome(status: u32, user: &str) -> Result<GrantOutcome, HelperError> {
    match status {
        0 => Ok(GrantOutcome {
            already_member: false,
            sign_out_required: true,
        }),
        ERROR_MEMBER_IN_ALIAS => Ok(GrantOutcome {
            already_member: true,
            sign_out_required: true,
        }),
        code if code == ERROR_NO_SUCH_ALIAS || code == NERR_GroupNotFound => {
            Err(HelperError::GrantFailed(
                "Hyper-V Administrators group is unavailable. Enable Hyper-V and finish any pending restart before granting access.".to_owned(),
            ))
        }
        code if code == ERROR_NO_SUCH_USER || code == NERR_UserNotFound => {
            Err(HelperError::GrantFailed(format!(
                "Windows could not resolve the interactive session account `{user}` as a local account when adding it to Hyper-V Administrators. Microsoft account and Azure AD session names may not be valid local SAM names; add the account to Hyper-V Administrators manually or sign in with a local/domain account, then sign out and back in."
            )))
        }
        code => Err(HelperError::GrantFailed(format!(
            "NetLocalGroupAddMembers failed: {}",
            io::Error::from_raw_os_error(code as i32)
        ))),
    }
}

fn grant_user_native() -> Result<GrantOutcome, HelperError> {
    let user = interactive_session_user()?;
    let group_name = localized_group_name(HYPERV_ADMIN_GROUP_SID)?;
    let mut user_wide = wide_nul(&user);
    let info = LOCALGROUP_MEMBERS_INFO_3 {
        lgrmi3_domainandname: user_wide.as_mut_ptr(),
    };
    // SAFETY: `group_name` is the localized built-in Hyper-V Administrators
    // group name, `info` points to a live wide user name and totalentries = 1.
    let status = unsafe {
        NetLocalGroupAddMembers(
            ptr::null(),
            group_name.as_ptr(),
            3,
            (&info as *const LOCALGROUP_MEMBERS_INFO_3).cast(),
            1,
        )
    };
    grant_status_outcome(status, &user)
}

fn probe_error(error: ProbeError) -> HelperError {
    HelperError::ProbeFailed(error.to_string())
}

/// Native helper operations used by the `omsubsys-hyperv-helper` binary.
pub struct WindowsHelperOps;

impl HelperOperations for WindowsHelperOps {
    fn is_elevated(&self) -> bool {
        crate::probe::is_process_elevated()
    }

    fn status(&self) -> Result<HelperStatus, HelperError> {
        let snapshot = probe_host().map_err(probe_error)?;
        let report = evaluate_host(&snapshot);
        Ok(HelperStatus { snapshot, report })
    }

    fn probe_report(&self) -> Result<CapabilityReport, HelperError> {
        let snapshot = probe_host().map_err(probe_error)?;
        Ok(evaluate_host(&snapshot))
    }

    fn enable_hyperv(&self) -> Result<EnableOutcome, HelperError> {
        enable_hyperv_native()
    }

    fn grant_user(&self) -> Result<GrantOutcome, HelperError> {
        grant_user_native()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helper::{HelperOperations, HelperStatus};

    #[test]
    fn account_component_validation_rejects_separators_and_controls() {
        assert!(valid_account_component("alice"));
        assert!(valid_account_component("AzureAD"));
        assert!(!valid_account_component(""));
        assert!(!valid_account_component("DOMAIN\\user"));
        assert!(!valid_account_component("DOMAIN/user"));
        assert!(!valid_account_component("bad\nuser"));
    }

    #[test]
    fn dism_reboot_hresult_matches_win32_3010() {
        assert_eq!(HRESULT_REBOOT_REQUIRED, 0x8007_0BC2_u32 as i32);
    }

    #[test]
    fn grant_status_mapping_distinguishes_group_and_account_failures() {
        assert_eq!(
            grant_status_outcome(0, "DOMAIN\\user").unwrap(),
            GrantOutcome {
                already_member: false,
                sign_out_required: true
            }
        );
        assert_eq!(
            grant_status_outcome(ERROR_MEMBER_IN_ALIAS, "DOMAIN\\user").unwrap(),
            GrantOutcome {
                already_member: true,
                sign_out_required: true
            }
        );
        for code in [ERROR_NO_SUCH_ALIAS, NERR_GroupNotFound] {
            let error = grant_status_outcome(code, "DOMAIN\\user").unwrap_err();
            assert!(matches!(error, HelperError::GrantFailed(_)));
            assert!(error.to_string().contains("group is unavailable"));
        }
        for code in [ERROR_NO_SUCH_USER, NERR_UserNotFound] {
            let error =
                grant_status_outcome(code, "MicrosoftAccount\\user@example.com").unwrap_err();
            assert!(matches!(error, HelperError::GrantFailed(_)));
            let message = error.to_string();
            assert!(message.contains("MicrosoftAccount\\user@example.com"));
            assert!(message.contains("Microsoft account"));
        }
    }

    #[test]
    fn system32_dismapi_path_is_absolute() {
        let path = dism_ffi::system32_dismapi_path().expect("System32 directory resolves");
        let text = String::from_utf16_lossy(&path[..path.len() - 1]);
        assert!(
            text.to_ascii_lowercase()
                .ends_with("\\system32\\dismapi.dll")
        );
    }

    #[test]
    fn dismapi_dll_loads_at_runtime_and_exports_resolve() {
        // No link-time import library is used; this exercises LoadLibraryW and
        // GetProcAddress on real Windows without requiring elevation.
        let api = dism_ffi::api().expect("dismapi.dll and its exports resolve at runtime");
        let _ = (
            api.initialize,
            api.shutdown,
            api.open_session,
            api.close_session,
            api.get_feature_info,
            api.enable_feature,
            api.delete,
        );
    }

    #[test]
    #[ignore = "requires Windows 11 hardware and elevated helper session for live DISM/group checks"]
    fn hardware_helper_status_and_elevation_are_structured() {
        let ops = WindowsHelperOps;
        let elevated = ops.is_elevated();
        assert_eq!(elevated, ops.is_elevated());
        let status: HelperStatus = ops.status().expect("probe status on Windows hardware");
        assert!(status.report.ssh_machines_available);
    }
}
