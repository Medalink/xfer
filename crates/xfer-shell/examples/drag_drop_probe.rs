//! Loads `xfer_shell.dll` from a scratch directory into this process and drives it the way Explorer does: class
//! factory, `IShellExtInit::Initialize` with a real shell data object holding `CF_HDROP`, `QueryContextMenu` on a real
//! `HMENU` (raw `HRESULT`s read through the vtable), then `InvokeCommand`.
//!
//! Usage: `drag_drop_probe <scratch dir>`. The directory must hold `xfer_shell.dll` and a copy of the `fake_xfer`
//! example named `xfer.exe`. Needs no visible window and touches neither Explorer nor the clipboard.

#[cfg(windows)]
mod probe {
    use std::ffi::c_void;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{FreeLibrary, HWND, MAX_PATH};
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, DVASPECT_CONTENT, FORMATETC,
        IClassFactory, IDataObject, TYMED_HGLOBAL,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Ole::{CF_HDROP, ReleaseStgMedium};
    use windows::Win32::System::Registry::HKEY;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        CMF_DEFAULTONLY, CMF_NORMAL, CMINVOKECOMMANDINFO, DragQueryFileW, HDROP, IContextMenu,
        ILFindLastID, IShellExtInit, SHCreateDataObject, SHParseDisplayName,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemID, GetMenuStringW,
        HMENU, MF_BYPOSITION, MF_STRING,
    };
    use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, w};

    const CLSID_XFER_SHELL: GUID = GUID::from_u128(0x6B1F3C2A_5E8D_4F7A_9C3B_2D1E0A9F8B47);

    type GetClassObject =
        unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
    type CanUnloadNow = unsafe extern "system" fn() -> HRESULT;

    macro_rules! say {
        ($($arg:tt)*) => {{
            let _ = writeln!(std::io::stdout(), $($arg)*);
        }};
    }

    fn unload_state(can_unload_now: CanUnloadNow) -> u32 {
        // SAFETY: the export takes no arguments.
        unsafe { can_unload_now() }.0 as u32
    }

    fn wide(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn pidl_of(path: &Path) -> windows::core::Result<*mut ITEMIDLIST> {
        let text = wide(path);
        let mut pidl = std::ptr::null_mut();
        // SAFETY: `text` is NUL-terminated and `pidl` receives an item id list freed by the caller.
        unsafe { SHParseDisplayName(PCWSTR(text.as_ptr()), None, &mut pidl, 0, None)? };
        Ok(pidl)
    }

    fn hdrop_format() -> FORMATETC {
        FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }
    }

    fn data_object(sources: &[PathBuf]) -> windows::core::Result<IDataObject> {
        let parent_dir = sources[0].parent().unwrap_or(Path::new("."));
        let parent = pidl_of(parent_dir)?;
        let absolute: Vec<*mut ITEMIDLIST> = sources
            .iter()
            .map(|path| pidl_of(path))
            .collect::<Result<_, _>>()?;
        // SAFETY: each absolute pidl is valid; ILFindLastID returns a pointer inside it, which stays alive until the
        // CoTaskMemFree calls after the data object exists.
        let children: Vec<*const ITEMIDLIST> = absolute
            .iter()
            .map(|pidl| unsafe { ILFindLastID(*pidl) }.cast_const())
            .collect();
        // SAFETY: `parent` and the child list are valid shell item id lists.
        let object =
            unsafe { SHCreateDataObject::<_, IDataObject>(Some(parent), Some(&children), None) };
        // SAFETY: these pidls came from SHParseDisplayName and nothing uses them after the data object was built.
        unsafe {
            CoTaskMemFree(Some(parent.cast_const().cast()));
            for pidl in absolute {
                CoTaskMemFree(Some(pidl.cast_const().cast()));
            }
        }
        object
    }

    fn hdrop_paths(object: &IDataObject) -> windows::core::Result<Vec<String>> {
        let format = hdrop_format();
        // SAFETY: `format` is fully initialised.
        let mut medium = unsafe { object.GetData(&format)? };
        // SAFETY: the medium is HGLOBAL, so `hGlobal` is the initialised union member.
        let hdrop = HDROP(unsafe { medium.u.hGlobal }.0);
        // SAFETY: `hdrop` stays valid until ReleaseStgMedium below.
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        let mut paths = Vec::new();
        for index in 0..count {
            let mut buffer = vec![0u16; MAX_PATH as usize * 4];
            // SAFETY: as above; `buffer` is writable for its length.
            let len = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) } as usize;
            paths.push(String::from_utf16_lossy(&buffer[..len]));
        }
        // SAFETY: `medium` came from GetData and is released once.
        unsafe { ReleaseStgMedium(&mut medium) };
        Ok(paths)
    }

    fn menu_items(menu: HMENU) -> Vec<String> {
        // SAFETY: `menu` is a live popup menu created by this process.
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        (0..count.max(0) as u32)
            .map(|position| {
                let mut text = [0u16; 128];
                // SAFETY: `menu` is live and `text` is writable.
                let (id, len) = unsafe {
                    (
                        GetMenuItemID(menu, position as i32),
                        GetMenuStringW(menu, position, Some(&mut text), MF_BYPOSITION),
                    )
                };
                format!(
                    "[{position}] id={id} {:?}",
                    String::from_utf16_lossy(&text[..len.max(0) as usize])
                )
            })
            .collect()
    }

    fn await_log(log: &Path, expected_runs: usize) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let text = std::fs::read_to_string(log).unwrap_or_default();
            if text.matches("---").count() >= expected_runs || Instant::now() > deadline {
                return text;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub(crate) fn run(scratch: &Path) -> Result<(), String> {
        let fail = |what: &str, error: &dyn std::fmt::Display| format!("{what}: {error}");
        let dll_path = scratch.join("xfer_shell.dll");
        let log = scratch.join("argv.log");
        let _ = std::fs::remove_file(&log);

        let source_dir = scratch.join("drop source");
        std::fs::create_dir_all(source_dir.join("folder with space"))
            .map_err(|e| fail("mkdir", &e))?;
        let sources: Vec<PathBuf> = ["plain.txt", "spaced name \u{e9}\u{4e2d}.txt"]
            .iter()
            .map(|name| source_dir.join(name))
            .chain([source_dir.join("folder with space")])
            .collect();
        for file in &sources[..2] {
            std::fs::write(file, b"x").map_err(|e| fail("write source", &e))?;
        }
        let dest_spaced = scratch.join("dest folder with space");
        std::fs::create_dir_all(&dest_spaced).map_err(|e| fail("mkdir dest", &e))?;
        let drive_root = PathBuf::from(format!(
            "{}\\",
            scratch
                .to_string_lossy()
                .chars()
                .take(2)
                .collect::<String>()
        ));

        // SAFETY: first COM call on this thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|e| fail("CoInitializeEx", &e))?;

        let dll_text = wide(&dll_path);
        // SAFETY: `dll_text` is NUL-terminated.
        let module = unsafe { LoadLibraryW(PCWSTR(dll_text.as_ptr())) }
            .map_err(|e| fail("LoadLibraryW", &e))?;
        // SAFETY: both names are NUL-terminated literals; the transmutes match the documented export signatures.
        let (get_class_object, can_unload_now) = unsafe {
            let get = GetProcAddress(module, PCSTR(c"DllGetClassObject".as_ptr().cast()))
                .ok_or("DllGetClassObject missing")?;
            let can = GetProcAddress(module, PCSTR(c"DllCanUnloadNow".as_ptr().cast()))
                .ok_or("DllCanUnloadNow missing")?;
            (
                std::mem::transmute::<unsafe extern "system" fn() -> isize, GetClassObject>(get),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, CanUnloadNow>(can),
            )
        };
        say!(
            "loaded {} (exports DllGetClassObject, DllCanUnloadNow)",
            dll_path.display()
        );
        // SAFETY: the export takes no arguments.
        say!(
            "DllCanUnloadNow before any object: 0x{:08X}",
            unload_state(can_unload_now)
        );

        let wrong = GUID::from_u128(0x11111111_2222_3333_4444_555555555555);
        let mut raw = std::ptr::null_mut();
        // SAFETY: valid GUID pointers and a writable out pointer.
        let hr = unsafe { get_class_object(&wrong, &IClassFactory::IID, &mut raw) };
        say!(
            "DllGetClassObject(wrong CLSID) = 0x{:08X}, out pointer null: {}",
            hr.0 as u32,
            raw.is_null()
        );
        // SAFETY: as above.
        let hr = unsafe {
            get_class_object(
                &CLSID_XFER_SHELL,
                &GUID::from_u128(0x0000000C_0000_0000_C000_000000000046),
                &mut raw,
            )
        };
        say!(
            "DllGetClassObject(IStream IID) = 0x{:08X}, out pointer null: {}",
            hr.0 as u32,
            raw.is_null()
        );

        let mut runs = 0usize;
        for (label, dest, move_it) in [
            ("copy to a folder with a space", &dest_spaced, false),
            ("move to a drive root", &drive_root, true),
        ] {
            say!("\n=== {label}: dest {:?} ===", dest.display().to_string());
            let mut raw = std::ptr::null_mut();
            // SAFETY: valid GUID pointers and a writable out pointer.
            let hr = unsafe { get_class_object(&CLSID_XFER_SHELL, &IClassFactory::IID, &mut raw) };
            say!("DllGetClassObject(xfer CLSID) = 0x{:08X}", hr.0 as u32);
            hr.ok().map_err(|e| fail("DllGetClassObject", &e))?;
            // SAFETY: the export returned an owned IClassFactory pointer.
            let factory = unsafe { IClassFactory::from_raw(raw) };
            // SAFETY: `factory` is the live class factory returned above; no outer object is aggregated.
            let created: windows::core::Result<IShellExtInit> =
                unsafe { factory.CreateInstance(None) };
            let init = created.map_err(|e| fail("CreateInstance", &e))?;
            say!(
                "CreateInstance -> IShellExtInit ok; DllCanUnloadNow with a live object: 0x{:08X}",
                unload_state(can_unload_now)
            );

            let object = data_object(&sources).map_err(|e| fail("SHCreateDataObject", &e))?;
            // SAFETY: `hdrop_format` is fully initialised.
            let queried = unsafe { object.QueryGetData(&hdrop_format()) };
            say!(
                "data object QueryGetData(CF_HDROP) = 0x{:08X}",
                queried.0 as u32
            );
            let dropped = hdrop_paths(&object).map_err(|e| fail("GetData(CF_HDROP)", &e))?;
            say!(
                "data object holds {} CF_HDROP paths: {dropped:?}",
                dropped.len()
            );

            let folder_pidl = pidl_of(dest).map_err(|e| fail("folder pidl", &e))?;
            // SAFETY: `folder_pidl` is a valid pidl and `object` a live data object.
            let initialized = unsafe {
                init.Initialize(
                    Some(folder_pidl.cast_const()),
                    &object,
                    Some(HKEY::default()),
                )
            };
            // SAFETY: freed once after its last use.
            unsafe { CoTaskMemFree(Some(folder_pidl.cast_const().cast())) };
            say!("IShellExtInit::Initialize -> {initialized:?}");
            initialized.map_err(|e| fail("Initialize", &e))?;

            let menu_object: IContextMenu = init
                .cast()
                .map_err(|e| fail("QueryInterface IContextMenu", &e))?;
            // SAFETY: a popup menu needs no window.
            let menu = unsafe { CreatePopupMenu() }.map_err(|e| fail("CreatePopupMenu", &e))?;
            // SAFETY: `menu` is live.
            unsafe { AppendMenuW(menu, MF_STRING, 1, w!("Explorer's own item")) }
                .map_err(|e| fail("AppendMenuW", &e))?;
            let vtable = menu_object.vtable();
            // SAFETY: raw vtable calls with the interface's own pointer; `menu` is live.
            let default_only = unsafe {
                (vtable.QueryContextMenu)(
                    menu_object.as_raw(),
                    menu,
                    0,
                    100,
                    0x7FFF,
                    CMF_DEFAULTONLY,
                )
            };
            say!(
                "QueryContextMenu(CMF_DEFAULTONLY) raw HRESULT = 0x{:08X}; items: {:?}",
                default_only.0 as u32,
                menu_items(menu)
            );
            // SAFETY: as above.
            let queried = unsafe {
                (vtable.QueryContextMenu)(menu_object.as_raw(), menu, 0, 100, 0x7FFF, CMF_NORMAL)
            };
            say!(
                "QueryContextMenu(CMF_NORMAL, first id 100) raw HRESULT = 0x{:08X} (the item count)",
                queried.0 as u32
            );
            for item in menu_items(menu) {
                say!("  menu {item}");
            }

            let verb = usize::from(move_it);
            let invoke = CMINVOKECOMMANDINFO {
                cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                fMask: 0,
                hwnd: HWND::default(),
                lpVerb: PCSTR(std::ptr::without_provenance(verb)),
                lpParameters: PCSTR::null(),
                lpDirectory: PCSTR::null(),
                nShow: 0,
                dwHotKey: 0,
                hIcon: Default::default(),
            };
            // SAFETY: `invoke` is fully initialised and lives across the call.
            let hr = unsafe { (vtable.InvokeCommand)(menu_object.as_raw(), &invoke) };
            say!(
                "InvokeCommand(menu offset {verb}) raw HRESULT = 0x{:08X}",
                hr.0 as u32
            );
            runs += 1;
            let text = await_log(&log, runs);
            say!(
                "--- argv.log after this run ---\n{}",
                text.split("---").nth(runs - 1).unwrap_or("").trim_start()
            );

            let bad = CMINVOKECOMMANDINFO {
                lpVerb: PCSTR(std::ptr::without_provenance(7)),
                ..invoke
            };
            // SAFETY: as above.
            let hr = unsafe { (vtable.InvokeCommand)(menu_object.as_raw(), &bad) };
            say!(
                "InvokeCommand(menu offset 7) raw HRESULT = 0x{:08X} (rejected)",
                hr.0 as u32
            );

            // SAFETY: `menu` is live and destroyed once.
            unsafe { DestroyMenu(menu) }.map_err(|e| fail("DestroyMenu", &e))?;
            drop((menu_object, init, object, factory));
        }

        // SAFETY: the export takes no arguments.
        say!(
            "\nDllCanUnloadNow after releasing every object: 0x{:08X}",
            unload_state(can_unload_now)
        );
        // SAFETY: `module` was returned by LoadLibraryW and no object from it is alive.
        unsafe { FreeLibrary(module) }.map_err(|e| fail("FreeLibrary", &e))?;
        Ok(())
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let Some(scratch) = std::env::args_os().nth(1) else {
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"usage: drag_drop_probe <scratch dir>\n",
        );
        return std::process::ExitCode::from(2);
    };
    match probe::run(std::path::Path::new(&scratch)) {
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
