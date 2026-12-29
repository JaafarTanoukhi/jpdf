//! One local named pipe per data directory. The first Explorer launch owns
//! the pipe until exit, including while eframe is still starting.
use std::fs::{File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

pub static UI: std::sync::OnceLock<eframe::egui::Context> = std::sync::OnceLock::new();

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        mode: u32,
        flags: u32,
        instances: u32,
        output: u32,
        input: u32,
        timeout: u32,
        security: RawHandle,
    ) -> RawHandle;
    fn ConnectNamedPipe(pipe: RawHandle, overlapped: RawHandle) -> i32;
    fn DisconnectNamedPipe(pipe: RawHandle) -> i32;
    fn GetNamedPipeServerProcessId(pipe: RawHandle, pid: *mut u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, data: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn IsIconic(hwnd: isize) -> i32;
    fn ShowWindowAsync(hwnd: isize, command: i32) -> i32;
}

// Minimized eframe windows can suspend painting entirely. Wake the owner
// before the UI thread processes the request and focuses the chosen tab.
unsafe extern "system" fn restore_window(hwnd: isize, owner: isize) -> i32 {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == owner as u32 && IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, 9); // SW_RESTORE
        }
    }
    1
}

pub fn route(dir: &Path, paths: &[PathBuf]) -> io::Result<Option<Receiver<Vec<PathBuf>>>> {
    let mut hash = DefaultHasher::new();
    dir.hash(&mut hash);
    let name = format!(r"\\.\pipe\jpdf-free-{:016x}", hash.finish());
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut message = serde_json::to_vec(paths)?;
    message.push(b'\n');
    for _ in 0..500 {
        // PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE, reject remote clients.
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                1 | 0x80000,
                8,
                1,
                0,
                65536,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle as isize != -1 {
            let pipe = unsafe { File::from_raw_handle(handle) };
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let handle = pipe.as_raw_handle();
                loop {
                    // A client may have connected before ConnectNamedPipe.
                    if unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) } == 0
                        && io::Error::last_os_error().raw_os_error() != Some(535)
                    {
                        unsafe { DisconnectNamedPipe(handle) };
                        continue;
                    }
                    let mut bytes = Vec::new();
                    let _ = (&pipe).take(1024 * 1024).read_to_end(&mut bytes);
                    unsafe { DisconnectNamedPipe(handle) };
                    if bytes.last() == Some(&b'\n')
                        && let Ok(batch) = serde_json::from_slice(&bytes)
                    {
                        if tx.send(batch).is_err() {
                            break;
                        }
                        if let Some(ctx) = UI.get() {
                            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
                        }
                    }
                }
            });
            return Ok(Some(rx));
        }
        let error = io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(5 | 231)) {
            return Err(error);
        }
        match OpenOptions::new().write(true).open(&name) {
            Ok(mut client) => {
                let mut pid = 0;
                unsafe {
                    if GetNamedPipeServerProcessId(client.as_raw_handle(), &mut pid) != 0 {
                        AllowSetForegroundWindow(pid);
                        EnumWindows(restore_window, pid as isize);
                    }
                }
                client.write_all(&message)?;
                return Ok(None);
            }
            Err(e) if matches!(e.raw_os_error(), Some(2 | 231)) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_launches_forward_every_batch_to_one_owner() {
        let dir = PathBuf::from(format!("test-{}", std::process::id()));
        let receiver = route(&dir, &[]).unwrap().unwrap();
        let batches: Vec<_> = (0..12)
            .map(|i| {
                vec![
                    PathBuf::from(format!(r"C:\My books\α {i}.pdf")),
                    PathBuf::from(r"C:\My books\β.pdf"),
                ]
            })
            .collect();
        std::thread::scope(|scope| {
            for batch in &batches {
                scope.spawn(|| assert!(route(&dir, batch).unwrap().is_none()));
            }
        });
        let mut got: Vec<_> = (0..batches.len())
            .map(|_| receiver.recv_timeout(Duration::from_secs(2)).unwrap())
            .collect();
        let mut expected = batches;
        expected.sort();
        got.sort();
        assert_eq!(got, expected);
    }
}
