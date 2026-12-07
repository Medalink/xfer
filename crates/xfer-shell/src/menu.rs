use std::sync::Mutex;

use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_NOTIMPL, S_OK};
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{CF_HDROP, ReleaseStgMedium};
use windows::Win32::System::Registry::HKEY;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_DEFAULTONLY, CMINVOKECOMMANDINFO, DragQueryFileW, GPFIDL_DEFAULT, HDROP, IContextMenu,
    IContextMenu_Impl, IShellExtInit, IShellExtInit_Impl, SHGetPathFromIDListEx,
};
use windows::Win32::UI::WindowsAndMessaging::{HMENU, InsertMenuW, MF_BYPOSITION, MF_STRING};
use windows::core::{Error, HRESULT, PSTR, Ref, Result, implement, w};

use crate::launch::{self, Transfer};
use crate::{ModuleRef, guard, guard_hresult};

const ITEM_COUNT: i32 = 2;
const COPY_OFFSET: usize = 0;
const MOVE_OFFSET: usize = 1;
const MAX_PATH_CHARS: usize = 32768;

struct Dropped {
    dest: String,
    sources: Vec<String>,
}

#[implement(IShellExtInit, IContextMenu)]
pub(crate) struct XferMenu {
    dropped: Mutex<Option<Dropped>>,
    _module: ModuleRef,
}

impl XferMenu {
    pub(crate) fn new() -> Self {
        Self {
            dropped: Mutex::new(None),
            _module: ModuleRef::acquire(),
        }
    }
}

impl IShellExtInit_Impl for XferMenu_Impl {
    fn Initialize(
        &self,
        pidlfolder: *const ITEMIDLIST,
        pdtobj: Ref<'_, IDataObject>,
        _progid: HKEY,
    ) -> Result<()> {
        guard(|| {
            let data = pdtobj.ok()?;
            let dest = folder_path(pidlfolder)?;
            let sources = dropped_paths(data)?;
            if sources.is_empty() {
                return Err(E_FAIL.into());
            }
            *self.dropped.lock().map_err(|_| Error::from(E_FAIL))? =
                Some(Dropped { dest, sources });
            Ok(())
        })
    }
}

impl IContextMenu_Impl for XferMenu_Impl {
    fn QueryContextMenu(
        &self,
        hmenu: HMENU,
        indexmenu: u32,
        idcmdfirst: u32,
        idcmdlast: u32,
        uflags: u32,
    ) -> HRESULT {
        guard_hresult(|| {
            let has_drop = self.dropped.lock().is_ok_and(|dropped| dropped.is_some());
            if uflags & CMF_DEFAULTONLY != 0
                || !has_drop
                || idcmdlast.saturating_sub(idcmdfirst) < 1
            {
                return S_OK;
            }
            let items = [
                (w!("xfer copy here"), COPY_OFFSET),
                (w!("xfer move here"), MOVE_OFFSET),
            ];
            for (position, (label, offset)) in (indexmenu..).zip(items) {
                // SAFETY: `hmenu` is the menu Explorer handed to this call and `label` is a static NUL-terminated string.
                let inserted = unsafe {
                    InsertMenuW(
                        hmenu,
                        position,
                        MF_BYPOSITION | MF_STRING,
                        idcmdfirst as usize + offset,
                        label,
                    )
                };
                if let Err(error) = inserted {
                    return error.code();
                }
            }
            HRESULT(ITEM_COUNT)
        })
    }

    fn InvokeCommand(&self, pici: *const CMINVOKECOMMANDINFO) -> Result<()> {
        guard(|| {
            if pici.is_null() {
                return Err(E_INVALIDARG.into());
            }
            // SAFETY: `pici` is non-null and Explorer passes a CMINVOKECOMMANDINFO (or the larger EX form) that lives
            // for the call; its size is checked before any other field is trusted.
            let info = unsafe { &*pici };
            if (info.cbSize as usize) < size_of::<CMINVOKECOMMANDINFO>() {
                return Err(E_INVALIDARG.into());
            }
            let transfer = match info.lpVerb.0.addr() {
                COPY_OFFSET => Transfer::Copy,
                MOVE_OFFSET => Transfer::Move,
                _ => return Err(E_INVALIDARG.into()),
            };
            let (dest, sources) = {
                let dropped = self.dropped.lock().map_err(|_| Error::from(E_FAIL))?;
                let dropped = dropped.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
                (dropped.dest.clone(), dropped.sources.clone())
            };
            launch::hand_off(&sources, &dest, transfer)
        })
    }

    fn GetCommandString(
        &self,
        _idcmd: usize,
        _utype: u32,
        _reserved: *const u32,
        _name: PSTR,
        _max: u32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

fn folder_path(pidl: *const ITEMIDLIST) -> Result<String> {
    if pidl.is_null() {
        return Err(E_INVALIDARG.into());
    }
    let mut buffer = vec![0u16; MAX_PATH_CHARS];
    // SAFETY: `pidl` is the non-null item id list Explorer passed to Initialize and `buffer` is writable for its length.
    let found = unsafe { SHGetPathFromIDListEx(pidl, &mut buffer, GPFIDL_DEFAULT) };
    if !found.as_bool() {
        return Err(E_FAIL.into());
    }
    decode(&buffer)
}

fn decode(wide: &[u16]) -> Result<String> {
    let len = wide
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(wide.len());
    String::from_utf16(&wide[..len]).map_err(|_| Error::from(E_FAIL))
}

fn dropped_paths(data: &IDataObject) -> Result<Vec<String>> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: `format` is fully initialised and outlives the call.
    let mut medium = unsafe { data.GetData(&format)? };
    let paths = read_hdrop(&medium);
    // SAFETY: `medium` came from GetData above and is released exactly once.
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

fn read_hdrop(medium: &STGMEDIUM) -> Result<Vec<String>> {
    if medium.tymed != TYMED_HGLOBAL.0 as u32 {
        return Err(E_FAIL.into());
    }
    // SAFETY: `tymed` is HGLOBAL, so the `hGlobal` member of the union is the one that was written.
    let hdrop = HDROP(unsafe { medium.u.hGlobal }.0);
    // SAFETY: `hdrop` is the CF_HDROP handle held by `medium`, which stays alive for these calls.
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut paths = Vec::new();
    for index in 0..count {
        // SAFETY: as above; `index < count`.
        let len = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
        let mut buffer = vec![0u16; len + 1];
        // SAFETY: as above; `buffer` has room for `len` units and the terminator.
        let copied = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) } as usize;
        paths.push(decode(&buffer[..copied.min(len)])?);
    }
    Ok(paths)
}
