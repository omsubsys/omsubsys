//! Win32 taskbar identity: process/window AppUserModelID properties, relaunch
//! metadata, window icons and restore/activation helpers.

use crate::icon::IconCache;
use crate::platform::windows::icon::{OwnedIcon, create_app_icon};
use crate::taskbar::{TaskbarApplication, ViewerIdentity};
use std::ptr;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
    PKEY_AppUserModel_RelaunchDisplayNameResource,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{SHStrDupW, SetCurrentProcessExplicitAppUserModelID};
use windows::Win32::UI::WindowsAndMessaging::{
    ICON_BIG, ICON_SMALL, IsIconic, SW_RESTORE, SW_SHOW, SendMessageW, SetForegroundWindow,
    ShowWindow, WM_SETICON,
};
use windows::core::PCWSTR;

fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Sets the process-wide explicit AppUserModelID. Every viewer process owns one
/// opened app, so all its windows group under this id.
pub fn set_process_app_id(aumid: &str) -> Result<(), String> {
    let wide = wide_nul(aumid);
    // SAFETY: `wide` is a NUL-terminated UTF-16 string living for the call.
    unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR::from_raw(wide.as_ptr())) }
        .map_err(|error| format!("SetCurrentProcessExplicitAppUserModelID failed: {error}"))
}

/// Builds a temporary `VT_LPWSTR` PROPVARIANT using shell-allocated memory.
fn string_prop_variant(value: &str) -> Option<PROPVARIANT> {
    let wide = wide_nul(value);
    // SAFETY: `wide` is NUL-terminated; SHStrDupW allocates with the shell
    // allocator so PropVariantClear frees it correctly.
    let allocated = unsafe { SHStrDupW(PCWSTR::from_raw(wide.as_ptr())) }.ok()?;
    let mut data = PROPVARIANT_0_0_0::default();
    data.pwszVal = allocated;
    let inner = PROPVARIANT_0_0 {
        vt: VT_LPWSTR,
        wReserved1: 0,
        wReserved2: 0,
        wReserved3: 0,
        Anonymous: data,
    };
    let mut variant = PROPVARIANT::default();
    // SAFETY: `variant` is a fresh PROPVARIANT; initialize its string payload
    // in place through the documented layout.
    unsafe {
        ptr::write(
            ptr::addr_of_mut!(variant.Anonymous.Anonymous).cast::<PROPVARIANT_0_0>(),
            inner,
        );
    }
    Some(variant)
}

/// Sets one string property and always clears the temporary PROPVARIANT.
unsafe fn set_string_property(
    store: &IPropertyStore,
    key: *const windows::Win32::Foundation::PROPERTYKEY,
    value: &str,
) -> bool {
    let Some(mut variant) = string_prop_variant(value) else {
        return false;
    };
    // SAFETY: `variant` holds an allocated string payload for the duration of
    // SetValue; PropVariantClear frees it on every path.
    let result = unsafe { store.SetValue(key, &variant) }.is_ok();
    // SAFETY: `variant` was initialized by `string_prop_variant` and is not
    // used afterwards.
    let _ = unsafe { PropVariantClear(&mut variant) };
    result
}

/// Applies per-window AppUserModel properties. Property-store failures (for
/// example on unsupported shells) are ignored gracefully so the window still
/// receives its title, icon and process AUMID grouping.
pub fn apply_window_properties(hwnd: HWND, app: &TaskbarApplication) {
    // SAFETY: `hwnd` is a live top-level window; SHGetPropertyStoreForWindow
    // returns a COM property store for it and all calls are checked.
    unsafe {
        let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) else {
            return;
        };
        let _ = set_string_property(&store, &PKEY_AppUserModel_ID, &app.aumid);
        let _ = set_string_property(
            &store,
            &PKEY_AppUserModel_RelaunchCommand,
            &app.relaunch_command,
        );
        let _ = set_string_property(
            &store,
            &PKEY_AppUserModel_RelaunchDisplayNameResource,
            &app.display_name,
        );
        let _ = store.Commit();
    }
}

/// Sets both big and small window icons (taskbar, Alt-Tab and title bar).
pub fn apply_window_icon(hwnd: HWND, icon: &OwnedIcon) {
    // SAFETY: `hwnd` is a live window on this UI thread and `icon` is a live
    // owned HICON. WM_SETICON stores the handle; the icon is kept alive for
    // the process lifetime by TaskbarHost.
    unsafe {
        let handle = LPARAM(icon.handle().0 as isize);
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(handle),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(handle),
        );
    }
}

/// Restores (if minimized) and activates a viewer window for a reopen request.
pub fn restore_window(hwnd: HWND) {
    // SAFETY: `hwnd` is a live top-level window on this UI thread.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Process-level taskbar context shared by every window of this viewer.
#[derive(Clone)]
pub struct TaskbarHost {
    pub app: TaskbarApplication,
    icon: Option<Rc<OwnedIcon>>,
}

impl TaskbarHost {
    /// Derives taskbar properties, sets the process AUMID, loads a cached
    /// remote icon and builds the safe raster fallback when needed.
    pub fn prepare(identity: &ViewerIdentity, executable: &str) -> Result<Self, String> {
        let app = TaskbarApplication::from_identity(identity, executable);
        // Process AUMID failure is non-fatal; per-window properties and the
        // taskbar/icons still apply as far as the shell supports them.
        let _ = set_process_app_id(&app.aumid);
        let cached = IconCache::open()
            .ok()
            .and_then(|cache| cache.load(&identity.machine_identity, &identity.app_id));
        let icon = create_app_icon(cached.as_deref(), &app.icon_seed).map(Rc::new);
        Ok(Self { app, icon })
    }

    /// Applies the taskbar properties and icon to a newly created window.
    pub fn apply_to_window(&self, hwnd: HWND) {
        apply_window_properties(hwnd, &self.app);
        if let Some(icon) = &self.icon {
            apply_window_icon(hwnd, icon);
        }
    }

    /// Resolves a remote window title for the window/taskbar/Alt-Tab surface.
    pub fn title_for(&self, remote_title: &str) -> String {
        self.app.title_for(remote_title)
    }
}
