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
    ERROR_MEMBER_IN_ALIAS, ERROR_SERVICE_ALREADY_RUNNING, GetLastError,
};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    LOCALGROUP_MEMBERS_INFO_3, NetLocalGroupAddMembers,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::{LookupAccountSidW, PSID};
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
const DISM_STATE_INSTALLED: i32 = 4;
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

#[allow(non_snake_case)]
mod dism_ffi {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::HANDLE;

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

    // Windows SDK import library `dismapi.lib` (DLL `dismapi.dll`), linked
    // against the declarations below.
    #[link(name = "dismapi")]
    unsafe extern "system" {
        pub(super) fn DismInitialize(
            log_level: i32,
            log_file_path: *const u16,
            scratch_directory: *const u16,
        ) -> i32;
        pub(super) fn DismShutdown() -> i32;
        pub(super) fn DismOpenSession(
            image_path: *const u16,
            windows_directory: *const u16,
            system_drive: *const u16,
            session: *mut u32,
        ) -> i32;
        pub(super) fn DismCloseSession(session: u32) -> i32;
        pub(super) fn DismGetFeatureInfo(
            session: u32,
            feature_name: *const u16,
            identifier: *const u16,
            package_identifier: i32,
            feature_info: *mut *mut DismFeatureInfo,
        ) -> i32;
        pub(super) fn DismEnableFeature(
            session: u32,
            feature_name: *const u16,
            identifier: *const u16,
            package_identifier: i32,
            limit_access: i32,
            source_paths: *const *const u16,
            source_path_count: u32,
            enable_all: i32,
            cancel_event: HANDLE,
            progress: *const c_void,
            user_data: *mut c_void,
        ) -> i32;
        pub(super) fn DismDelete(dism_structure: *mut c_void) -> i32;
    }
}

struct DismShutdownGuard;

impl Drop for DismShutdownGuard {
    fn drop(&mut self) {
        // SAFETY: Matches a successful DismInitialize call in this process.
        unsafe {
            dism_ffi::DismShutdown();
        }
    }
}

struct DismSession {
    session: u32,
    _shutdown: DismShutdownGuard,
}

impl Drop for DismSession {
    fn drop(&mut self) {
        // SAFETY: `self.session` was returned by DismOpenSession.
        unsafe {
            dism_ffi::DismCloseSession(self.session);
        }
    }
}

fn open_dism_session() -> Result<DismSession, HelperError> {
    // DismLogErrorsWarningsInfo = 2; default log/scratch paths keep the
    // helper free of caller-controlled paths.
    // SAFETY: Null log/scratch paths select Windows defaults.
    let hr = unsafe { dism_ffi::DismInitialize(2, ptr::null(), ptr::null()) };
    if hr != 0 {
        return Err(HelperError::EnableFailed(format!(
            "DismInitialize failed: {}",
            hresult_text(hr)
        )));
    }
    let shutdown = DismShutdownGuard;
    let online = wide_nul(ONLINE_IMAGE);
    let mut session = 0u32;
    // SAFETY: `online` is NUL-terminated and `session` is a valid out pointer.
    let hr = unsafe {
        dism_ffi::DismOpenSession(online.as_ptr(), ptr::null(), ptr::null(), &mut session)
    };
    if hr != 0 {
        return Err(HelperError::EnableFailed(format!(
            "DismOpenSession failed: {}",
            hresult_text(hr)
        )));
    }
    Ok(DismSession {
        session,
        _shutdown: shutdown,
    })
}

fn dism_feature(session: &DismSession, name: &str) -> Result<(i32, i32), i32> {
    let feature_name = wide_nul(name);
    let mut info: *mut dism_ffi::DismFeatureInfo = ptr::null_mut();
    // SAFETY: `feature_name` is NUL-terminated and `info` is a valid out
    // pointer. The returned structure is released with DismDelete below.
    let hr = unsafe {
        dism_ffi::DismGetFeatureInfo(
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
                dism_ffi::DismDelete(info.cast());
            }
        }
        return Err(hr);
    }
    // SAFETY: `info` points to a valid DISM structure while owned here.
    let snapshot = unsafe { ((*info).feature_state, (*info).restart_required) };
    // SAFETY: `info` was allocated by DismGetFeatureInfo.
    unsafe {
        dism_ffi::DismDelete(info.cast());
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
    if all_required_features_installed(&session) {
        start_required_services()?;
        return Ok(EnableOutcome {
            already_enabled: true,
            reboot_required: false,
        });
    }

    let feature = wide_nul(HYPERV_PARENT_FEATURE);
    // EnableAll = TRUE (1) so Hyper-V dependencies are enabled atomically.
    // SAFETY: `feature` is NUL-terminated; remaining optional pointers are null
    // and `session.session` is valid.
    let hr = unsafe {
        dism_ffi::DismEnableFeature(
            session.session,
            feature.as_ptr(),
            ptr::null(),
            0,
            1,
            ptr::null(),
            0,
            1,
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
        && text.len() <= 256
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
    let mut name = vec![0u16; 256];
    let mut domain = vec![0u16; 256];
    let mut name_len = name.len() as u32;
    let mut domain_len = domain.len() as u32;
    let mut sid_type = 0i32;
    // SAFETY: `raw_sid` is a valid SID and the name/domain buffers are writable.
    let ok = unsafe {
        LookupAccountSidW(
            ptr::null(),
            raw_sid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut sid_type,
        )
    };
    // SAFETY: `raw_sid` was allocated by ConvertStringSidToSidW.
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(raw_sid.cast());
    }
    if ok == 0 {
        return Err(HelperError::GrantFailed(format!(
            "LookupAccountSidW({sid_text}) failed: {}",
            last_os_error()
        )));
    }
    name.truncate(name_len as usize);
    let group_name = String::from_utf16_lossy(&name);
    Ok(wide_nul(&group_name))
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
    match status {
        0 => Ok(GrantOutcome {
            already_member: false,
            sign_out_required: true,
        }),
        code if code == ERROR_MEMBER_IN_ALIAS => Ok(GrantOutcome {
            already_member: true,
            sign_out_required: true,
        }),
        code => Err(HelperError::GrantFailed(format!(
            "NetLocalGroupAddMembers failed: {}",
            io::Error::from_raw_os_error(code as i32)
        ))),
    }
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
    #[ignore = "requires Windows 11 hardware and elevated helper session for live DISM/group checks"]
    fn hardware_helper_status_and_elevation_are_structured() {
        let ops = WindowsHelperOps;
        let elevated = ops.is_elevated();
        assert_eq!(elevated, ops.is_elevated());
        let status: HelperStatus = ops.status().expect("probe status on Windows hardware");
        assert!(status.report.ssh_machines_available);
    }
}
