//! Reads file lists through `xfer_integrate::clipboard_files` from a private window station.
//!
//! The probe creates its own window station and desktop, which have their own clipboard, switches this process to
//! them, and writes `CF_HDROP` plus `Preferred DropEffect` there. Nothing is shown and the interactive user's clipboard
//! is never opened.

#[cfg(windows)]
mod probe {
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::Win32::Foundation::{GENERIC_ALL, HANDLE, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::System::StationsAndDesktops::{
        CreateDesktopW, CreateWindowStationW, DESKTOP_CONTROL_FLAGS, SetProcessWindowStation,
        SetThreadDesktop,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
    };
    use windows::core::{PCWSTR, w};

    macro_rules! say {
        ($($arg:tt)*) => {{
            let _ = writeln!(std::io::stdout(), $($arg)*);
        }};
    }

    fn put(hwnd: HWND, format: u32, bytes: &[u8]) -> Result<(), String> {
        // SAFETY: allocates a movable block, copies `bytes` into it while locked, and hands ownership to the clipboard.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?;
            let target = GlobalLock(block).cast::<u8>();
            if target.is_null() {
                return Err("GlobalLock failed".to_owned());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
            let _ = GlobalUnlock(block);
            let _ = hwnd;
            SetClipboardData(format, Some(HANDLE(block.0))).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn drop_files(paths: &[&Path]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(20u32.to_le_bytes());
        bytes.extend([0u8; 8]);
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        for path in paths {
            for unit in path.as_os_str().encode_wide().chain(Some(0)) {
                bytes.extend(unit.to_le_bytes());
            }
        }
        bytes.extend(0u16.to_le_bytes());
        bytes
    }

    fn fill(hwnd: HWND, files: Option<&[&Path]>, effect: Option<u32>) -> Result<(), String> {
        // SAFETY: `hwnd` is a live message-only window owned by this thread.
        unsafe { OpenClipboard(Some(hwnd)) }.map_err(|e| e.to_string())?;
        // SAFETY: the clipboard is open.
        let result = unsafe { EmptyClipboard() }
            .map_err(|e| e.to_string())
            .and_then(|()| {
                if let Some(paths) = files {
                    put(hwnd, u32::from(CF_HDROP.0), &drop_files(paths))?;
                }
                if let Some(effect) = effect {
                    // SAFETY: registering a named clipboard format needs no other state.
                    let format = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
                    put(hwnd, format, &effect.to_le_bytes())?;
                }
                Ok(())
            });
        // SAFETY: the clipboard was opened above.
        let _ = unsafe { CloseClipboard() };
        result
    }

    fn show(label: &str) {
        match xfer_integrate::clipboard_files() {
            Ok((op, paths)) => say!("{label}: {op:?} {} paths: {paths:?}", paths.len()),
            Err(error) => say!("{label}: error: {error}"),
        }
    }

    fn enter_private_station() -> Result<(), String> {
        let name = w!("xfer-probe-station");
        // SAFETY: creates a private window station and desktop for this process; nothing is displayed.
        unsafe {
            let station = CreateWindowStationW(name, 0, 0x37F, None)
                .map_err(|e| format!("window station: {e}"))?;
            SetProcessWindowStation(station)
                .map_err(|e| format!("SetProcessWindowStation: {e}"))?;
            let desktop = CreateDesktopW(
                w!("xfer-probe-desktop"),
                PCWSTR::null(),
                None,
                DESKTOP_CONTROL_FLAGS(0),
                GENERIC_ALL.0,
                None,
            )
            .map_err(|e| format!("desktop: {e}"))?;
            SetThreadDesktop(desktop).map_err(|e| format!("SetThreadDesktop: {e}"))?;
        }
        Ok(())
    }

    pub(crate) fn run(sample: &Path) -> Result<(), String> {
        if let Err(error) = enter_private_station() {
            say!(
                "private window station unavailable ({error}); the interactive clipboard must not be written, so only a read-only check runs"
            );
            match xfer_integrate::clipboard_files() {
                Ok((op, paths)) => say!(
                    "interactive clipboard: {op:?}, {} paths (not printed)",
                    paths.len()
                ),
                Err(error) => say!("interactive clipboard: error: {error}"),
            }
            return Ok(());
        }
        // SAFETY: a message-only window of the built-in STATIC class, destroyed below.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("xfer probe"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map_err(|e| format!("window: {e}"))?;

        let other = sample.with_extension("other");
        let spaced = sample.with_file_name("name with space \u{e9}.txt");
        let files: [&Path; 3] = [sample, &other, &spaced];

        show("empty clipboard");
        fill(hwnd, Some(&files), Some(2))?;
        show("CF_HDROP + DropEffect 2 (Explorer cut)");
        fill(hwnd, Some(&files), Some(1))?;
        show("CF_HDROP + DropEffect 1 (Explorer copy)");
        fill(hwnd, Some(&files), None)?;
        show("CF_HDROP only");
        fill(hwnd, None, Some(2))?;
        show("DropEffect only, no files");
        // SAFETY: `hwnd` was created above on this thread.
        let _ = unsafe { DestroyWindow(hwnd) };
        Ok(())
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let Some(sample) = std::env::args_os().nth(1) else {
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"usage: win_clipboard_probe <sample file path>\n",
        );
        return std::process::ExitCode::from(2);
    };
    match probe::run(std::path::Path::new(&sample)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                format!("probe failed: {error}\n").as_bytes(),
            );
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {}
