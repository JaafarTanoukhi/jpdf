//! Windows shell integration.
//!
//! Windows 10/11 deliberately block installers and applications from setting
//! the default PDF handler silently (`UserChoice` is hash-protected, by design).
//! The installer registers jpdf under `HKCU\Software\RegisteredApplications`
//! and as an "Open with" candidate (see `installer/jpdf.iss`); this module opens
//! the OS Default apps page for jpdf so the user only has to confirm.

#[cfg(target_os = "windows")]
use crate::icon;

/// Name registered under `HKCU\Software\RegisteredApplications` by the
/// installer; also the `registeredAppUser` parameter for the Settings deep link.
pub const REGISTERED_APP_NAME: &str = "jpdf";

/// Update the native window/taskbar icon of every jpdf top-level window to the
/// theme-matched variant (dark tile / inverted light tile).
///
/// `egui`'s `ViewportCommand::Icon` only reaches winit's `set_window_icon`,
/// which on Windows sets `ICON_SMALL` (title bar) but leaves `ICON_BIG` (the
/// taskbar button / Alt+Tab) on the executable resource. Sending `WM_SETICON`
/// for both icon slots makes the taskbar icon follow theme changes live.
#[cfg(target_os = "windows")]
pub fn sync_window_icon(dark: bool) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateIcon(
            hinstance: *mut core::ffi::c_void,
            width: i32,
            height: i32,
            planes: u8,
            bits_per_pixel: u8,
            and_bits: *const u8,
            xor_bits: *const u8,
        ) -> isize;
        fn EnumWindows(
            callback: Option<unsafe extern "system" fn(isize, isize) -> i32>,
            lparam: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    const WM_SETICON: u32 = 0x0080;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;

    fn build_icon(dark: bool) -> isize {
        let variant = if dark {
            icon::Variant::Dark
        } else {
            icon::Variant::Light
        };
        let size = 64usize;
        let mut pixels = icon::icon_rgba_variant(size, variant);
        let mut and_mask = Vec::with_capacity(size * size);
        for pixel in pixels.chunks_exact_mut(4) {
            let alpha = pixel[3];
            and_mask.push(alpha.wrapping_sub(u8::MAX));
            pixel.swap(0, 2); // RGBA -> BGRA for the Win32 XOR bitmap
        }
        // SAFETY: both buffers live through the call; CreateIcon copies them.
        unsafe {
            CreateIcon(
                std::ptr::null_mut(),
                size as i32,
                size as i32,
                1,
                32,
                and_mask.as_ptr(),
                pixels.as_ptr(),
            )
        }
    }

    static ICONS: std::sync::OnceLock<(isize, isize)> = std::sync::OnceLock::new();
    let &(light, dark_icon) = ICONS.get_or_init(|| (build_icon(false), build_icon(true)));
    let hicon = if dark { dark_icon } else { light };
    if hicon == 0 {
        return;
    }

    struct Context {
        pid: u32,
        hicon: isize,
    }
    unsafe extern "system" fn apply(hwnd: isize, lparam: isize) -> i32 {
        // SAFETY: `lparam` is the `&mut Context` passed to EnumWindows below.
        let ctx = unsafe { &*(lparam as *const Context) };
        let mut pid = 0_u32;
        // SAFETY: valid out-pointer for the duration of the call.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        // SAFETY: querying window visibility is safe for any HWND.
        if pid == ctx.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            // SAFETY: SendMessageW with WM_SETICON takes the HICON as lParam.
            unsafe {
                SendMessageW(hwnd, WM_SETICON, ICON_BIG, ctx.hicon);
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL, ctx.hicon);
            }
        }
        1
    }

    // SAFETY: `context` lives for the duration of the synchronous enumeration;
    // `apply` only reads it.
    let mut context = Context {
        pid: unsafe { GetCurrentProcessId() },
        hicon,
    };
    unsafe {
        EnumWindows(Some(apply), &mut context as *mut Context as isize);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn sync_window_icon(_dark: bool) {}

/// Reveal `path` (a file or folder inside the Library) in Windows File Explorer.
pub fn show_in_explorer(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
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
        let file = wide("explorer.exe");
        let parameters = wide(&format!("/select,\"{}\"", path.display()));
        // SAFETY: all four UTF-16 buffers are NUL-terminated and outlive the call.
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                parameters.as_ptr(),
                std::ptr::null(),
                1,
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
}

/// Open Windows Settings → Default apps for jpdf (opens the general Default
/// apps page as a fallback if the jpdf entry isn't registered yet).
pub fn open_default_apps() {
    #[cfg(target_os = "windows")]
    open_uri(&format!(
        "ms-settings:defaultapps?registeredAppUser={REGISTERED_APP_NAME}"
    ));
}

/// Open an HTTPS URL (used for provider sign-in and usage pages) in the
/// default browser. Non-HTTPS URLs are ignored.
pub fn open_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    #[cfg(target_os = "windows")]
    open_uri(url);
    #[cfg(not(target_os = "windows"))]
    let _ = url;
}

/// Hand an `ms-settings:` URI to the shell (no console window, returns at once).
#[cfg(target_os = "windows")]
pub fn open_uri(uri: &str) {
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
