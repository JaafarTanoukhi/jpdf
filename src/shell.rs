//! Windows shell integration.
//!
//! Windows 10/11 deliberately block installers and applications from setting
//! the default PDF handler silently (`UserChoice` is hash-protected, by design).
//! The installer registers jpdf under `HKCU\Software\RegisteredApplications`
//! and as an "Open with" candidate (see `installer/jpdf.iss`); this module opens
//! the OS Default apps page for jpdf so the user only has to confirm.

/// Name registered under `HKCU\Software\RegisteredApplications` by the
/// installer; also the `registeredAppUser` parameter for the Settings deep link.
pub const REGISTERED_APP_NAME: &str = "jpdf";

/// Open Windows Settings → Default apps for jpdf (opens the general Default
/// apps page as a fallback if the jpdf entry isn't registered yet).
pub fn open_default_apps() {
    #[cfg(target_os = "windows")]
    open_uri(&format!(
        "ms-settings:defaultapps?registeredAppUser={REGISTERED_APP_NAME}"
    ));
}

/// Hand an `ms-settings:` URI to the shell (no console window, returns at once).
#[cfg(target_os = "windows")]
fn open_uri(uri: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> *mut core::ffi::c_void;
    }

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let operation = wide("open");
    let file = wide(uri);
    // SAFETY: both UTF-16 buffers are NUL-terminated and outlive the call;
    // the remaining pointer arguments are explicitly null.
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        );
    }
}
