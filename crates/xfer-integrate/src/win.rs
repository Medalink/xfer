use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HGLOBAL, WIN32_ERROR,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteKeyW, RegDeleteTreeW, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{
    DragQueryFileW, HDROP, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify,
};
use windows::core::{PCWSTR, w};

use crate::text::exe_text;
use crate::{ClipboardOp, Error, HookStatus};

const CLSID: &str = "{6B1F3C2A-5E8D-4F7A-9C3B-2D1E0A9F8B47}";
const SHELL_DLL: &str = "xfer_shell.dll";
const CLASSES: &str = r"Software\Classes";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "xfer";
const DROP_EFFECT_MOVE: u32 = 2;
const DROP_EFFECT_COPY: u32 = 1;
const CLIPBOARD_ATTEMPTS: u32 = 10;

struct Value {
    name: &'static str,
    data: String,
}

struct Key {
    path: String,
    values: Vec<Value>,
}

enum Removal {
    Tree(String),
    Value {
        key: &'static str,
        name: &'static str,
    },
}

struct Hook {
    name: String,
    keys: Vec<Key>,
    removal: Removal,
}

fn default(data: impl Into<String>) -> Value {
    Value {
        name: "",
        data: data.into(),
    }
}

fn hooks(exe: &str, dll: &str) -> Vec<Hook> {
    let clsid_path = format!(r"{CLASSES}\CLSID\{CLSID}");
    let mut hooks = vec![Hook {
        name: "Shell extension (xfer_shell.dll)".to_owned(),
        keys: vec![
            Key {
                path: clsid_path.clone(),
                values: vec![default("xfer shell extension")],
            },
            Key {
                path: format!(r"{clsid_path}\InprocServer32"),
                values: vec![
                    default(dll),
                    Value {
                        name: "ThreadingModel",
                        data: "Apartment".to_owned(),
                    },
                ],
            },
        ],
        removal: Removal::Tree(clsid_path),
    }];
    for class in ["Directory", "Drive", "Folder"] {
        let path = format!(r"{CLASSES}\{class}\shellex\DragDropHandlers\xfer");
        hooks.push(Hook {
            name: format!("Right-drag menu ({class})"),
            keys: vec![Key {
                path: path.clone(),
                values: vec![default(CLSID)],
            }],
            removal: Removal::Tree(path),
        });
    }
    for (label, class) in [
        ("folder", r"Directory\shell"),
        ("folder background", r"Directory\Background\shell"),
    ] {
        let path = format!(r"{CLASSES}\{class}\xferpaste");
        hooks.push(Hook {
            name: format!("Paste with xfer ({label})"),
            keys: vec![
                Key {
                    path: path.clone(),
                    values: vec![default("Paste with xfer")],
                },
                Key {
                    path: format!(r"{path}\command"),
                    values: vec![default(format!("\"{exe}\" paste \"%V\\.\""))],
                },
            ],
            removal: Removal::Tree(path),
        });
    }
    hooks.push(Hook {
        name: "Autostart (Run key)".to_owned(),
        keys: vec![Key {
            path: RUN_KEY.to_owned(),
            values: vec![Value {
                name: RUN_VALUE,
                data: format!("\"{exe}\" serve"),
            }],
        }],
        removal: Removal::Value {
            key: RUN_KEY,
            name: RUN_VALUE,
        },
    });
    hooks
}

fn shell_dll(exe: &str) -> Result<String, Error> {
    let dll = Path::new(exe).with_file_name(SHELL_DLL);
    dll.to_str().map(str::to_owned).ok_or(Error::BadExe(dll))
}

pub(crate) fn install(exe: &Path) -> Result<(), Error> {
    let exe = exe_text(exe)?;
    let dll = shell_dll(&exe)?;
    if !Path::new(&dll).is_file() {
        return Err(Error::MissingShellDll(PathBuf::from(dll)));
    }
    if hooks(&exe, &dll)
        .iter()
        .flat_map(|hook| &hook.keys)
        .all(|key| key_problem(key).is_none())
    {
        return Ok(());
    }
    for key in hooks(&exe, &dll).iter().flat_map(|hook| &hook.keys) {
        write_key(key)?;
    }
    notify_associations_changed();
    Ok(())
}

pub(crate) fn uninstall() -> Result<(), Error> {
    for hook in hooks("", "") {
        match &hook.removal {
            Removal::Tree(path) => {
                delete_tree(path)?;
                prune_empty_parents(path);
            }
            Removal::Value { key, name } => delete_value(key, name)?,
        }
    }
    notify_associations_changed();
    Ok(())
}

pub(crate) fn status(exe: &Path) -> Vec<HookStatus> {
    let expected = exe_text(exe).and_then(|exe| shell_dll(&exe).map(|dll| (exe, dll)));
    let (exe, dll) = match expected {
        Ok(pair) => pair,
        Err(error) => {
            return vec![HookStatus {
                name: "setup".to_owned(),
                installed: false,
                detail: error.to_string(),
            }];
        }
    };
    hooks(&exe, &dll)
        .into_iter()
        .map(|hook| {
            let problem = hook.keys.iter().find_map(key_problem);
            let dll_missing =
                hook.name.starts_with("Shell extension") && !Path::new(&dll).is_file();
            let problem = problem.or_else(|| dll_missing.then(|| format!("{dll} is missing")));
            let root = hook
                .keys
                .first()
                .map_or_else(String::new, |key| format!(r"HKCU\{}", key.path));
            HookStatus {
                name: hook.name,
                installed: problem.is_none(),
                detail: problem.unwrap_or(root),
            }
        })
        .collect()
}

fn key_problem(key: &Key) -> Option<String> {
    key.values
        .iter()
        .find_map(|value| match read_string(&key.path, value.name) {
            None => Some(format!(
                r"missing: HKCU\{} {}",
                key.path,
                display_name(value.name)
            )),
            Some(found) if found != value.data => Some(format!(
                r"outdated: HKCU\{} {}",
                key.path,
                display_name(value.name)
            )),
            Some(_) => None,
        })
}

fn display_name(name: &str) -> &str {
    if name.is_empty() { "(default)" } else { name }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn check(action: &str, path: &str, code: WIN32_ERROR) -> Result<(), Error> {
    code.ok()
        .map_err(|error| Error::os(action, format!(r"HKCU\{path}: {error}")))
}

fn write_key(key: &Key) -> Result<(), Error> {
    let path = wide(&key.path);
    let mut handle = HKEY::default();
    // SAFETY: `path` is NUL-terminated and `handle` receives the opened key.
    let created = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut handle,
            None,
        )
    };
    check("create registry key", &key.path, created)?;
    let written = key.values.iter().try_for_each(|value| {
        let name = wide(value.name);
        let data: Vec<u8> = wide(&value.data)
            .iter()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        // SAFETY: `handle` is the open key above; `name` is NUL-terminated and `data` is a UTF-16 REG_SZ with its terminator.
        let set =
            unsafe { RegSetValueExW(handle, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&data)) };
        check("write registry value", &key.path, set)
    });
    // SAFETY: `handle` is open and closed once.
    let _ = unsafe { RegCloseKey(handle) };
    written
}

fn read_string(path: &str, name: &str) -> Option<String> {
    let path = wide(path);
    let name = wide(name);
    let name = if name.len() > 1 {
        PCWSTR(name.as_ptr())
    } else {
        PCWSTR::null()
    };
    let mut size = 0u32;
    // SAFETY: both strings are NUL-terminated; passing no buffer asks only for the size.
    let probe = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if probe != ERROR_SUCCESS {
        return None;
    }
    let mut buffer = vec![0u16; size as usize / 2 + 1];
    // SAFETY: `buffer` holds at least `size` bytes.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if read != ERROR_SUCCESS {
        return None;
    }
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16(&buffer[..len]).ok()
}

fn tolerate_missing(action: &str, path: &str, code: WIN32_ERROR) -> Result<(), Error> {
    if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        check(action, path, code)
    }
}

fn delete_tree(path: &str) -> Result<(), Error> {
    let text = wide(path);
    // SAFETY: `text` is NUL-terminated.
    let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(text.as_ptr())) };
    tolerate_missing("remove registry key", path, code)
}

fn delete_value(path: &str, name: &str) -> Result<(), Error> {
    let (key, value) = (wide(path), wide(name));
    // SAFETY: both strings are NUL-terminated.
    let code = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
        )
    };
    tolerate_missing("remove registry value", path, code)
}

fn is_empty_key(path: &str) -> bool {
    let text = wide(path);
    let mut handle = HKEY::default();
    // SAFETY: `text` is NUL-terminated and `handle` receives the opened key.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(text.as_ptr()),
            None,
            KEY_READ,
            &mut handle,
        )
    } != ERROR_SUCCESS
    {
        return false;
    }
    let (mut subkeys, mut values) = (u32::MAX, u32::MAX);
    // SAFETY: `handle` is open; only the two counts are requested.
    let queried = unsafe {
        RegQueryInfoKeyW(
            handle,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    };
    // SAFETY: `handle` is open and closed once.
    let _ = unsafe { RegCloseKey(handle) };
    queried == ERROR_SUCCESS && subkeys == 0 && values == 0
}

fn prune_empty_parents(path: &str) {
    let mut current = path;
    while let Some((parent, _)) = current.rsplit_once('\\') {
        if parent == CLASSES || !is_empty_key(parent) {
            return;
        }
        let text = wide(parent);
        // SAFETY: `text` is NUL-terminated.
        if unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(text.as_ptr())) } != ERROR_SUCCESS {
            return;
        }
        current = parent;
    }
}

fn notify_associations_changed() {
    // SAFETY: SHCNE_ASSOCCHANGED with SHCNF_IDLIST takes no item pointers.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open() -> Result<Self, Error> {
        let mut last = None;
        for _ in 0..CLIPBOARD_ATTEMPTS {
            // SAFETY: opening the clipboard for the current task needs no window.
            match unsafe { OpenClipboard(None) } {
                Ok(()) => return Ok(Self),
                Err(error) => last = Some(error),
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err(Error::os(
            "open the clipboard",
            last.map_or_else(|| "busy".to_owned(), |error| error.to_string()),
        ))
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: this guard opened the clipboard and closes it once.
        let _ = unsafe { CloseClipboard() };
    }
}

pub(crate) fn clipboard_files() -> Result<(ClipboardOp, Vec<PathBuf>), Error> {
    let _clipboard = OpenClipboardGuard::open()?;
    let format = u32::from(CF_HDROP.0);
    // SAFETY: the clipboard is open.
    if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
        return Err(Error::NoFiles);
    }
    // SAFETY: the clipboard is open; the handle belongs to the clipboard and is not freed here.
    let handle = unsafe { GetClipboardData(format) }
        .map_err(|error| Error::os("read the clipboard", error))?;
    let hdrop = HDROP(handle.0);
    // SAFETY: `hdrop` is the CF_HDROP handle owned by the open clipboard.
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut paths = Vec::new();
    for index in 0..count {
        // SAFETY: as above; `index < count`.
        let len = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
        let mut buffer = vec![0u16; len + 1];
        // SAFETY: as above; `buffer` has room for `len` units and the terminator.
        let copied = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) } as usize;
        paths.push(PathBuf::from(OsString::from_wide(
            &buffer[..copied.min(len)],
        )));
    }
    if paths.is_empty() {
        return Err(Error::NoFiles);
    }
    let op = if preferred_drop_effect()
        .is_some_and(|effect| effect & DROP_EFFECT_MOVE != 0 && effect & DROP_EFFECT_COPY == 0)
    {
        ClipboardOp::Move
    } else {
        ClipboardOp::Copy
    };
    Ok((op, paths))
}

fn preferred_drop_effect() -> Option<u32> {
    // SAFETY: registering a named clipboard format needs no other state.
    let format = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
    // SAFETY: the clipboard is open (the caller holds the guard).
    if format == 0 || unsafe { IsClipboardFormatAvailable(format) }.is_err() {
        return None;
    }
    // SAFETY: as above; the handle belongs to the clipboard.
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let global = HGLOBAL(handle.0);
    // SAFETY: `global` is the clipboard's HGLOBAL; the size is checked before reading, and it is unlocked afterwards.
    unsafe {
        let data = GlobalLock(global).cast::<u8>();
        let effect = (!data.is_null() && GlobalSize(global) >= size_of::<u32>())
            .then(|| data.cast::<u32>().read_unaligned());
        let _ = GlobalUnlock(global);
        effect
    }
}
