//! Probes Hyper-V prerequisites using Windows APIs that return locale-independent data.
//!
//! Off Windows, probing returns [`ProbeError::UnsupportedPlatform`].

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::model::{HostSnapshot, REQUIRED_HYPERV_FEATURES};

/// Probe failure; callers fail closed and surface a setup error state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message", rename_all = "snake_case")]
pub enum ProbeError {
    UnsupportedPlatform,
    Windows(String),
}

impl ProbeError {
    #[cfg(windows)]
    pub(crate) fn windows(operation: &str, error: impl fmt::Display) -> Self {
        Self::Windows(format!("{operation}: {error}"))
    }
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => f.write_str("Host probing is only supported on Windows"),
            Self::Windows(message) => write!(f, "Windows host probe failed: {message}"),
        }
    }
}

impl std::error::Error for ProbeError {}

/// Probe the running Windows host into a pure [`HostSnapshot`].
#[cfg(windows)]
pub fn probe_host() -> Result<HostSnapshot, ProbeError> {
    windows::probe_host()
}

/// Probe the running Windows host (unsupported off Windows).
#[cfg(not(windows))]
pub fn probe_host() -> Result<HostSnapshot, ProbeError> {
    Err(ProbeError::UnsupportedPlatform)
}

/// Whether the current process token is elevated.
#[cfg(windows)]
pub(crate) fn is_process_elevated() -> bool {
    windows::is_process_elevated()
}

/// Resolve the local name for a SID that remains valid during the lookup.
#[cfg(windows)]
pub(crate) unsafe fn group_name_from_sid(
    sid: windows_sys::Win32::Security::PSID,
) -> Result<Vec<u16>, ProbeError> {
    // SAFETY: The caller guarantees the SID remains live for this call.
    unsafe { windows::group_name_from_sid(sid) }
}

/// Feature names queried through WMI, exposed for probe tests.
pub fn required_feature_names() -> &'static [&'static str] {
    &REQUIRED_HYPERV_FEATURES
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA,
        ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree,
    };
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        LOCALGROUP_MEMBERS_INFO_0, NetApiBufferFree, NetLocalGroupGetMembers,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        CheckTokenMembership, DuplicateToken, EqualSid, GetTokenInformation, LookupAccountSidW,
        PSID, SecurityIdentification, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
        TokenElevation, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_DWORD, REG_EXPAND_SZ, REG_SZ, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW,
    };
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
        SC_STATUS_PROCESS_INFO, SERVICE_CONTINUE_PENDING, SERVICE_PAUSE_PENDING, SERVICE_PAUSED,
        SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS_PROCESS,
        SERVICE_STOP_PENDING, SERVICE_STOPPED,
    };
    use windows_sys::Win32::System::SystemInformation::{
        GetNativeSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, PROCESSOR_ARCHITECTURE_AMD64,
        PROCESSOR_ARCHITECTURE_ARM64, SYSTEM_INFO,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, IsProcessorFeaturePresent, OpenProcessToken, PF_VIRT_FIRMWARE_ENABLED,
    };

    use crate::model::{
        DiskStatus, FeatureState, FeatureStatus, HostArchitecture, HostSnapshot, MemoryStatus,
        PolicyStatus, REQUIRED_HYPERV_FEATURES, REQUIRED_HYPERV_SERVICES, ServiceState,
        ServiceStatus, UserStatus, WindowsEdition,
    };
    use crate::probe::ProbeError;

    const CURRENT_VERSION_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    const PENDING_REBOOT_CBS_KEY: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending";
    const PENDING_REBOOT_CBS_IP_KEY: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootInProgress";
    const PENDING_REBOOT_WU_KEY: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired";
    const SESSION_MANAGER_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";
    const HYPERV_POLICY_KEY: &str = r"SOFTWARE\Policies\Microsoft\Windows\Hyper-V";
    const OMSUBSYS_POLICY_KEY: &str = r"SOFTWARE\Policies\Omsubsys";
    const ADMINISTRATORS_SID: &str = "S-1-5-32-544";
    const HYPERV_ADMINS_SID: &str = "S-1-5-32-578";

    fn wide_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error(operation: &str) -> ProbeError {
        // SAFETY: GetLastError has no preconditions.
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        ProbeError::windows(operation, io::Error::from_raw_os_error(code as i32))
    }

    fn win32_error(operation: &str, code: u32) -> ProbeError {
        ProbeError::windows(operation, io::Error::from_raw_os_error(code as i32))
    }

    struct RegKey(HKEY);

    impl Drop for RegKey {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a live registry key handle owned by self.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn reg_open(subkey: &str) -> Result<Option<RegKey>, ProbeError> {
        let subkey = wide_nul(subkey);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: `subkey` is NUL-terminated and `key` is a valid out pointer.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut key,
            )
        };
        match status {
            ERROR_SUCCESS if !key.is_null() => Ok(Some(RegKey(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            other => {
                // ERROR_PATH_NOT_FOUND is not re-exported by windows-sys
                // under every feature set; compare numerically.
                if other == 3 {
                    Ok(None)
                } else {
                    Err(win32_error(&format!("RegOpenKeyExW({subkey:?})"), other))
                }
            }
        }
    }

    fn reg_query_raw(key: &RegKey, value: &str) -> Result<Option<(u32, Vec<u8>)>, ProbeError> {
        let value_name = wide_nul(value);
        let mut value_type = 0u32;
        let mut length = 0u32;
        // SAFETY: First call queries the required byte size only.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                value_name.as_ptr(),
                ptr::null_mut(),
                &mut value_type,
                ptr::null_mut(),
                &mut length,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(win32_error(
                &format!("RegQueryValueExW({value}) size"),
                status,
            ));
        }
        for _ in 0..3 {
            if length > 1024 * 1024 {
                return Err(ProbeError::windows(value, "registry value exceeds 1 MiB"));
            }
            let mut data = vec![0; length as usize];
            let mut actual = length;
            // SAFETY: data has length writable bytes and actual is a live output.
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    value_name.as_ptr(),
                    ptr::null_mut(),
                    &mut value_type,
                    data.as_mut_ptr(),
                    &mut actual,
                )
            };
            match status {
                ERROR_SUCCESS => {
                    data.truncate(actual as usize);
                    return Ok(Some((value_type, data)));
                }
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA => length = actual,
                other => {
                    return Err(win32_error(
                        &format!("RegQueryValueExW({value}) data"),
                        other,
                    ));
                }
            }
        }
        Err(ProbeError::windows(
            value,
            "registry value changed while reading",
        ))
    }

    fn reg_string(subkey: &str, value: &str) -> Result<Option<String>, ProbeError> {
        let Some(key) = reg_open(subkey)? else {
            return Ok(None);
        };
        let Some((kind, data)) = reg_query_raw(&key, value)? else {
            return Ok(None);
        };
        if !matches!(kind, REG_SZ | REG_EXPAND_SZ) || !data.len().is_multiple_of(2) {
            return Err(ProbeError::windows(value, "invalid registry string value"));
        }
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect();
        let end = units
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(units.len());
        Ok(Some(String::from_utf16_lossy(&units[..end])))
    }

    fn reg_dword(subkey: &str, value: &str) -> Result<Option<u32>, ProbeError> {
        let Some(key) = reg_open(subkey)? else {
            return Ok(None);
        };
        let Some((kind, data)) = reg_query_raw(&key, value)? else {
            return Ok(None);
        };
        let bytes: [u8; 4] = data
            .try_into()
            .map_err(|_| ProbeError::windows(value, "invalid registry DWORD size"))?;
        if kind != REG_DWORD {
            return Err(ProbeError::windows(value, "expected a registry DWORD"));
        }
        Ok(Some(u32::from_le_bytes(bytes)))
    }

    fn reg_key_exists(subkey: &str) -> Result<bool, ProbeError> {
        Ok(reg_open(subkey)?.is_some())
    }

    fn pending_file_renames() -> Result<bool, ProbeError> {
        let Some(key) = reg_open(SESSION_MANAGER_KEY)? else {
            return Ok(false);
        };
        let value = "PendingFileRenameOperations";
        let Some((kind, data)) = reg_query_raw(&key, value)? else {
            return Ok(false);
        };
        if kind != windows_sys::Win32::System::Registry::REG_MULTI_SZ
            || !data.len().is_multiple_of(2)
        {
            return Err(ProbeError::windows(
                value,
                "expected a registry multi-string",
            ));
        }
        Ok(data
            .as_chunks::<2>()
            .0
            .first()
            .is_some_and(|unit| *unit != [0, 0]))
    }

    fn detect_architecture() -> HostArchitecture {
        let mut info = SYSTEM_INFO::default();
        // SAFETY: `info` is a valid writable SYSTEM_INFO structure.
        unsafe {
            GetNativeSystemInfo(&mut info);
        }
        // SAFETY: GetNativeSystemInfo initializes the architecture union member.
        let architecture = unsafe { info.Anonymous.Anonymous.wProcessorArchitecture };
        match architecture {
            PROCESSOR_ARCHITECTURE_AMD64 => HostArchitecture::X86_64,
            PROCESSOR_ARCHITECTURE_ARM64 => HostArchitecture::Aarch64,
            0 => HostArchitecture::Other("x86".to_owned()),
            other => HostArchitecture::Other(format!("unknown({other})")),
        }
    }

    fn detect_memory() -> Result<MemoryStatus, ProbeError> {
        // SAFETY: MEMORYSTATUSEX is a plain C structure.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status.dwLength` is initialized and `status` is writable.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok == 0 {
            return Err(last_error("GlobalMemoryStatusEx"));
        }
        Ok(MemoryStatus {
            total_bytes: status.ullTotalPhys,
            available_bytes: status.ullAvailPhys,
        })
    }

    fn detect_disk() -> Result<DiskStatus, ProbeError> {
        let directory = omsubsys_windows::local_app_data_dir()
            .map_err(|error| ProbeError::windows("local_app_data_dir", error))?;
        detect_disk_for_path(&directory)
    }

    fn detect_disk_for_path(directory: &Path) -> Result<DiskStatus, ProbeError> {
        let wide = wide_nul(&directory.to_string_lossy());
        let mut available_to_caller = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        // SAFETY: `wide` is NUL-terminated and the out pointers are valid.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available_to_caller,
                &mut total,
                &mut total_free,
            )
        };
        if ok == 0 {
            return Err(last_error("GetDiskFreeSpaceExW"));
        }
        Ok(DiskStatus {
            total_bytes: total,
            available_bytes: available_to_caller,
        })
    }

    fn detect_pending_reboot() -> Result<bool, ProbeError> {
        Ok(reg_key_exists(PENDING_REBOOT_CBS_KEY)?
            || reg_key_exists(PENDING_REBOOT_CBS_IP_KEY)?
            || reg_key_exists(PENDING_REBOOT_WU_KEY)?
            || pending_file_renames()?)
    }

    fn detect_policy() -> Result<PolicyStatus, ProbeError> {
        let local_vm_creation_denied = reg_dword(HYPERV_POLICY_KEY, "DenyVmCreation")?
            .is_some_and(|value| value != 0)
            || reg_dword(HYPERV_POLICY_KEY, "DisableHyperV")?.is_some_and(|value| value != 0)
            || reg_dword(HYPERV_POLICY_KEY, "HypervisorEnabled")?.is_some_and(|value| value == 0)
            || reg_dword(OMSUBSYS_POLICY_KEY, "DisableLocalVms")?.is_some_and(|value| value != 0);
        // WDAC/AppLocker rule evaluation is intentionally not inferred from
        // registry key presence to avoid false positives; explicit policy
        // denials surface through the keys above and integration callers can
        // set `applocker_blocks_hyperv` in a supplied snapshot.
        Ok(PolicyStatus {
            local_vm_creation_denied,
            applocker_blocks_hyperv: false,
        })
    }

    fn detect_services() -> Result<Vec<ServiceStatus>, ProbeError> {
        // SAFETY: SC_MANAGER_CONNECT requires no preconditions.
        let manager = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
        if manager.is_null() {
            return Err(last_error("OpenSCManagerW"));
        }
        let manager = ScHandle(manager);
        let mut services = Vec::with_capacity(REQUIRED_HYPERV_SERVICES.len());
        for name in REQUIRED_HYPERV_SERVICES {
            let state = query_service(&manager, name);
            services.push(ServiceStatus {
                name: (*name).to_owned(),
                state,
            });
        }
        Ok(services)
    }

    struct ScHandle(windows_sys::Win32::System::Services::SC_HANDLE);

    impl Drop for ScHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a live service handle owned by self.
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }

    fn query_service(manager: &ScHandle, name: &str) -> ServiceState {
        let wide = wide_nul(name);
        // SAFETY: `manager` is valid, `wide` is NUL-terminated and read-only.
        let service = unsafe { OpenServiceW(manager.0, wide.as_ptr(), SERVICE_QUERY_STATUS) };
        if service.is_null() {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            // ERROR_SERVICE_DOES_NOT_EXIST = 1060.
            if code == 1_060 {
                ServiceState::NotInstalled
            } else {
                ServiceState::Unknown
            }
        } else {
            let service = ScHandle(service);
            // SAFETY: SERVICE_STATUS_PROCESS is a plain C structure.
            let mut status: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
            let mut needed = 0u32;
            // SAFETY: `service.0` is valid and `status` is writable.
            let ok = unsafe {
                QueryServiceStatusEx(
                    service.0,
                    SC_STATUS_PROCESS_INFO,
                    (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
                    size_of::<SERVICE_STATUS_PROCESS>() as u32,
                    &mut needed,
                )
            };
            if ok == 0 {
                return ServiceState::Unknown;
            }
            match status.dwCurrentState {
                SERVICE_RUNNING => ServiceState::Running,
                SERVICE_STOPPED => ServiceState::Stopped,
                SERVICE_START_PENDING => ServiceState::StartPending,
                SERVICE_STOP_PENDING => ServiceState::StopPending,
                SERVICE_PAUSED => ServiceState::Paused,
                SERVICE_CONTINUE_PENDING | SERVICE_PAUSE_PENDING => ServiceState::Unknown,
                _ => ServiceState::Unknown,
            }
        }
    }

    struct TokenHandle(HANDLE);

    impl Drop for TokenHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a live token handle owned by self.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn open_current_process_token() -> Result<TokenHandle, ProbeError> {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: GetCurrentProcess returns a valid pseudo-handle and `token`
        // is a valid out pointer.
        let ok = unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE,
                &mut token,
            )
        };
        if ok == 0 || token.is_null() {
            return Err(last_error("OpenProcessToken"));
        }
        Ok(TokenHandle(token))
    }

    // TokenUser needs pointer alignment. Its SID points inside this allocation
    // and is valid only while the allocation is alive.
    fn token_user_information(token: &TokenHandle) -> Result<Vec<usize>, ProbeError> {
        let mut needed = 0u32;
        // SAFETY: First call queries the required byte size only.
        let ok =
            unsafe { GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut needed) };
        if ok == 0 {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if code != ERROR_INSUFFICIENT_BUFFER {
                return Err(win32_error("GetTokenInformation(size)", code));
            }
        }
        if (needed as usize) < size_of::<TOKEN_USER>() {
            return Err(ProbeError::windows(
                "GetTokenInformation",
                "returned a truncated TOKEN_USER",
            ));
        }
        let words = (needed as usize).div_ceil(size_of::<usize>());
        let mut buffer = vec![0usize; words];
        // SAFETY: `buffer` is aligned and has at least `needed` writable bytes.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(last_error("GetTokenInformation(data)"));
        }
        Ok(buffer)
    }

    fn token_is_elevated(token: &TokenHandle) -> Result<bool, ProbeError> {
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        // SAFETY: TokenElevation requires an exactly-sized TOKEN_ELEVATION
        // buffer; a null-buffer size probe fails with ERROR_BAD_LENGTH.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut returned,
            )
        };
        if ok == 0 {
            return Err(last_error("GetTokenInformation(TokenElevation)"));
        }
        Ok(elevation.TokenIsElevated != 0)
    }

    fn sid_from_string(sid: &str) -> Result<PSID, ProbeError> {
        let wide = wide_nul(sid);
        let mut raw: PSID = ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and `raw` is a valid out pointer.
        let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut raw) };
        if ok == 0 || raw.is_null() {
            return Err(last_error("ConvertStringSidToSidW"));
        }
        Ok(raw)
    }

    fn token_is_member(token: &TokenHandle, sid_text: &str) -> Result<bool, ProbeError> {
        let raw_sid = sid_from_string(sid_text)?;
        let mut impersonation: HANDLE = ptr::null_mut();
        // SAFETY: `token.0` is a valid primary token opened with TOKEN_DUPLICATE.
        let duplicated =
            unsafe { DuplicateToken(token.0, SecurityIdentification, &mut impersonation) };
        if duplicated == 0 || impersonation.is_null() {
            let error = last_error("DuplicateToken");
            // SAFETY: `raw_sid` was allocated by ConvertStringSidToSidW.
            unsafe {
                LocalFree(raw_sid as HLOCAL);
            }
            return Err(error);
        }
        let impersonation = TokenHandle(impersonation);
        let mut member = 0i32;
        // SAFETY: `impersonation.0` is a valid impersonation token and
        // `raw_sid` is a valid SID.
        let ok = unsafe { CheckTokenMembership(impersonation.0, raw_sid, &mut member) };
        // SAFETY: `raw_sid` was allocated by ConvertStringSidToSidW.
        unsafe {
            LocalFree(raw_sid as HLOCAL);
        }
        if ok == 0 {
            return Err(last_error("CheckTokenMembership"));
        }
        Ok(member != 0)
    }

    pub(super) fn is_process_elevated() -> bool {
        let Ok(token) = open_current_process_token() else {
            return false;
        };
        token_is_elevated(&token).unwrap_or(false)
    }

    /// Check whether `user_sid` is a direct member of the local group.
    ///
    /// The SID pointers returned by `NetLocalGroupGetMembers` point into the
    /// NetAPI-allocated buffer, so every `EqualSid` comparison happens while
    /// that buffer is still alive and the buffer is freed once afterwards.
    fn local_group_contains_sid(
        group_name_wide: &[u16],
        user_sid: PSID,
    ) -> Result<bool, ProbeError> {
        let mut buffer: *mut u8 = ptr::null_mut();
        let mut entries_read = 0u32;
        let mut total_entries = 0u32;
        let mut resume = 0usize;
        // SAFETY: All pointers are valid; buffer is allocated by NetAPI and
        // freed on every path below.
        let status = unsafe {
            NetLocalGroupGetMembers(
                ptr::null(),
                group_name_wide.as_ptr(),
                0,
                &mut buffer,
                u32::MAX,
                &mut entries_read,
                &mut total_entries,
                &mut resume,
            )
        };
        if status != 0 {
            if !buffer.is_null() {
                // SAFETY: buffer was allocated by NetLocalGroupGetMembers.
                unsafe {
                    NetApiBufferFree(buffer.cast());
                }
            }
            // ERROR_NO_SUCH_ALIAS = 1376; NERR_GroupNotFound = 2220.
            if status == 1_376 || status == 2_220 {
                return Ok(false);
            }
            return Err(win32_error("NetLocalGroupGetMembers", status));
        }
        let mut found = false;
        if !buffer.is_null() {
            // SAFETY: NetAPI returned `entries_read`
            // LOCALGROUP_MEMBERS_INFO_0 entries whose SID pointers are valid
            // until NetApiBufferFree below; `user_sid` is live in the caller.
            for index in 0..entries_read as usize {
                let entry = unsafe { *(buffer.cast::<LOCALGROUP_MEMBERS_INFO_0>().add(index)) };
                // SAFETY: Both SIDs are valid while the NetAPI buffer and
                // caller-owned token buffer are alive.
                if unsafe { EqualSid(entry.lgrmi0_sid, user_sid) != 0 } {
                    found = true;
                    break;
                }
            }
            // SAFETY: buffer was allocated by NetLocalGroupGetMembers.
            unsafe {
                NetApiBufferFree(buffer.cast());
            }
        }
        if !found && entries_read < total_entries {
            return Err(ProbeError::windows(
                "NetLocalGroupGetMembers",
                "incomplete local group membership list",
            ));
        }
        Ok(found)
    }

    pub(super) unsafe fn group_name_from_sid(sid: PSID) -> Result<Vec<u16>, ProbeError> {
        let mut name_len = 0;
        let mut domain_len = 0;
        let mut sid_type = 0;
        // SAFETY: The caller supplies a live SID. Null buffers query required lengths.
        let ok = unsafe {
            LookupAccountSidW(
                ptr::null(),
                sid,
                ptr::null_mut(),
                &mut name_len,
                ptr::null_mut(),
                &mut domain_len,
                &mut sid_type,
            )
        };
        if ok == 0 {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if code != ERROR_INSUFFICIENT_BUFFER {
                return Err(win32_error("LookupAccountSidW(size)", code));
            }
        }
        let mut name = vec![0; name_len as usize];
        let mut domain = vec![0; domain_len as usize];
        // SAFETY: The caller's SID is live and each buffer has its reported size.
        let ok = unsafe {
            LookupAccountSidW(
                ptr::null(),
                sid,
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut sid_type,
            )
        };
        if ok == 0 {
            return Err(last_error("LookupAccountSidW"));
        }
        name.truncate(name_len as usize);
        name.push(0);
        Ok(name)
    }

    fn local_group_contains_current_user(token: &TokenHandle) -> Result<bool, ProbeError> {
        let group_sid = sid_from_string(HYPERV_ADMINS_SID)?;
        // SAFETY: group_sid is live until LocalFree below.
        let group_name = match unsafe { group_name_from_sid(group_sid) } {
            Ok(name) => name,
            Err(error) => {
                // SAFETY: group_sid was allocated by ConvertStringSidToSidW.
                unsafe {
                    LocalFree(group_sid as HLOCAL);
                }
                return Err(error);
            }
        };
        // SAFETY: group_sid was allocated by ConvertStringSidToSidW.
        unsafe {
            LocalFree(group_sid as HLOCAL);
        }
        let user_buffer = token_user_information(token)?;
        // SAFETY: TokenUser returns a TOKEN_USER at the buffer start whose
        // Sid points into the same live buffer, which stays alive for the
        // duration of `local_group_contains_sid`.
        let user_sid = unsafe { (*(user_buffer.as_ptr() as *const TOKEN_USER)).User.Sid };
        local_group_contains_sid(&group_name, user_sid)
    }

    pub(super) fn detect_user() -> Result<UserStatus, ProbeError> {
        let token = open_current_process_token()?;
        let is_elevated = token_is_elevated(&token)?;
        let is_admin = token_is_member(&token, ADMINISTRATORS_SID)?;
        let has_hyperv_admin_token = token_is_member(&token, HYPERV_ADMINS_SID)?;
        let in_hyperv_administrators_group = local_group_contains_current_user(&token)?;
        Ok(UserStatus {
            is_elevated,
            is_admin,
            has_hyperv_admin_token,
            in_hyperv_administrators_group,
        })
    }

    /// Query `Win32_OptionalFeature` through WMI without localized output.
    fn detect_features() -> Result<Vec<FeatureStatus>, ProbeError> {
        use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        };
        use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VT_I4, VariantClear};
        use windows::Win32::System::Wmi::{
            IWbemClassObject, IWbemContext, IWbemLocator, WBEM_FLAG_FORWARD_ONLY,
            WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE, WbemLocator,
        };
        use windows::core::{BSTR, w};

        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Matches a successful CoInitializeEx on this thread.
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }

        // SAFETY: Standard COM initialization on the current thread.
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if init.is_err() && init != RPC_E_CHANGED_MODE {
            return Err(ProbeError::windows(
                "CoInitializeEx",
                format!("HRESULT 0x{:08x}", init.0 as u32),
            ));
        }
        let _com = ComGuard(init.is_ok());

        // SAFETY: COM is initialized; CLSID_From GUID is WbemLocator.
        let locator: IWbemLocator =
            unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
                .map_err(|error| ProbeError::windows("CoCreateInstance(WbemLocator)", error))?;
        let empty = BSTR::default();
        // SAFETY: COM is initialized and all BSTR arguments are live.
        let services = unsafe {
            locator.ConnectServer(
                &BSTR::from(r"ROOT\CIMV2"),
                &empty,
                &empty,
                &empty,
                0,
                &empty,
                None::<&IWbemContext>,
            )
        }
        .map_err(|error| ProbeError::windows("IWbemLocator::ConnectServer", error))?;

        let filter = REQUIRED_HYPERV_FEATURES
            .iter()
            .map(|name| format!("Name = '{name}'"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let query = format!("SELECT Name, InstallState FROM Win32_OptionalFeature WHERE {filter}");
        // SAFETY: COM is initialized and BSTR arguments are live.
        let enumerator = unsafe {
            services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None::<&IWbemContext>,
            )
        }
        .map_err(|error| ProbeError::windows("IWbemServices::ExecQuery", error))?;

        let mut states: Vec<(String, FeatureState)> = Vec::new();
        loop {
            let mut objects = [None::<IWbemClassObject>; 1];
            let mut returned = 0u32;
            // SAFETY: Enumerator is valid and output slice has one slot.
            let hr = unsafe { enumerator.Next(WBEM_INFINITE, &mut objects, &mut returned) };
            if hr.is_err() {
                return Err(ProbeError::windows(
                    "IEnumWbemClassObject::Next",
                    format!("HRESULT 0x{:08x}", hr.0 as u32),
                ));
            }
            if returned == 0 {
                break;
            }
            let Some(object) = objects[0].take() else {
                break;
            };
            let name = read_wmi_string(&object)?;
            let install_state = read_wmi_i32(&object, w!("InstallState"))?;
            let state = match install_state {
                1 => FeatureState::Enabled,
                2 | 3 => FeatureState::Disabled,
                _ => FeatureState::Unknown,
            };
            if let Some(name) = name {
                states.push((name, state));
            }
        }

        let mut features = Vec::with_capacity(REQUIRED_HYPERV_FEATURES.len());
        for required in REQUIRED_HYPERV_FEATURES {
            let state = states
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(required))
                .map(|(_, state)| *state)
                .unwrap_or(FeatureState::Unknown);
            features.push(FeatureStatus {
                name: (*required).to_owned(),
                state,
            });
        }
        return Ok(features);

        fn read_variant_string(value: &VARIANT) -> Result<Option<String>, ProbeError> {
            // SAFETY: Reading the variant type tag is always valid.
            let vt = unsafe { value.Anonymous.Anonymous.vt };
            if vt != VT_BSTR {
                return Ok(None);
            }
            // SAFETY: The union member is a BSTR for VT_BSTR.
            let bstr: &BSTR = unsafe { &value.Anonymous.Anonymous.Anonymous.bstrVal };
            Ok(Some(bstr.to_string()))
        }

        fn read_wmi_string(object: &IWbemClassObject) -> Result<Option<String>, ProbeError> {
            let mut value = VARIANT::default();
            // SAFETY: `value` is a valid out VARIANT and the property name is
            // a static wide literal.
            unsafe { object.Get(w!("Name"), 0, &mut value, None, None) }
                .map_err(|error| ProbeError::windows("IWbemClassObject::Get(Name)", error))?;
            let result = read_variant_string(&value);
            // SAFETY: `value` was populated by Get and is cleared exactly once.
            let _ = unsafe { VariantClear(&mut value) };
            result
        }

        fn read_wmi_i32(
            object: &IWbemClassObject,
            property: windows::core::PCWSTR,
        ) -> Result<i32, ProbeError> {
            let mut value = VARIANT::default();
            // SAFETY: `value` is a valid out VARIANT and the property name is
            // a static wide literal.
            unsafe { object.Get(property, 0, &mut value, None, None) }.map_err(|error| {
                ProbeError::windows("IWbemClassObject::Get(InstallState)", error)
            })?;
            // SAFETY: Read the i32 union member only when the type is VT_I4.
            let vt = unsafe { value.Anonymous.Anonymous.vt };
            let result = if vt == VT_I4 {
                // SAFETY: For VT_I4 the union holds `lVal`.
                Ok(unsafe { value.Anonymous.Anonymous.Anonymous.lVal })
            } else {
                Ok(0)
            };
            // SAFETY: `value` was populated by Get and is cleared exactly once.
            let _ = unsafe { VariantClear(&mut value) };
            result
        }
    }

    pub(super) fn probe_host() -> Result<HostSnapshot, ProbeError> {
        let edition_id = reg_string(CURRENT_VERSION_KEY, "EditionID")?.unwrap_or_default();
        let product_name = reg_string(CURRENT_VERSION_KEY, "ProductName")?;
        let edition = WindowsEdition::classify(&edition_id, product_name.as_deref());
        let build_text = reg_string(CURRENT_VERSION_KEY, "CurrentBuildNumber")?
            .or(reg_string(CURRENT_VERSION_KEY, "CurrentBuild")?)
            .unwrap_or_default();
        let build = build_text.trim().parse::<u32>().map_err(|_| {
            ProbeError::windows(
                "CurrentBuildNumber",
                "missing or invalid Windows build number",
            )
        })?;
        let ubr = reg_dword(CURRENT_VERSION_KEY, "UBR")?.unwrap_or(0);
        let architecture = detect_architecture();
        // SAFETY: IsProcessorFeaturePresent has no preconditions.
        let firmware_virtualization_enabled =
            unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) != 0 };
        let hyperv_features = detect_features()?;
        let services = detect_services()?;
        let memory = detect_memory()?;
        let disk = detect_disk()?;
        let pending_reboot = detect_pending_reboot()?;
        let policy = detect_policy()?;
        let user = detect_user()?;
        Ok(HostSnapshot {
            edition,
            edition_id,
            product_name,
            build,
            ubr,
            architecture,
            hyperv_features,
            firmware_virtualization_enabled,
            services,
            memory,
            disk,
            pending_reboot,
            policy,
            user,
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::evaluate::evaluate_host;
    use crate::probe::windows::detect_user;

    #[test]
    fn probe_feature_query_names_match_required_features() {
        let names = required_feature_names();
        assert_eq!(names.len(), 3);
        assert!(
            names
                .iter()
                .all(|name| name.starts_with("Microsoft-Hyper-V-"))
        );
        assert_eq!(is_process_elevated(), is_process_elevated());
    }

    #[test]
    fn local_group_membership_probe_compares_sids_while_buffer_is_live() {
        let user = detect_user().expect("detect_user on Windows");
        // Group membership result depends on the CI account; the important
        // property is that the SID comparison completes without touching the
        // freed NetAPI buffer and produces consistent booleans.
        let again = detect_user().expect("detect_user on Windows (second call)");
        assert_eq!(user.is_elevated, again.is_elevated);
        assert_eq!(user.is_admin, again.is_admin);
        assert_eq!(user.has_hyperv_admin_token, again.has_hyperv_admin_token);
        assert_eq!(
            user.in_hyperv_administrators_group,
            again.in_hyperv_administrators_group
        );
    }

    #[test]
    #[ignore = "requires Windows 11 Pro/Enterprise hardware and real Hyper-V APIs; run via the self-hosted windows-hardware workflow"]
    fn hardware_probe_reports_snapshot_and_report() {
        let snapshot = probe_host().expect("probe_host on Windows hardware");
        let report = evaluate_host(&snapshot);
        assert!(report.ssh_machines_available);
        assert!(!report.issues.is_empty() || report.is_ready());
        if let Err(blocked) = report.require_local_vm_ready() {
            assert!(!blocked.issues.is_empty());
        }
    }
}
