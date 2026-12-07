//! The Explorer right-drag handler: a COM `DragDropHandler` that adds "xfer copy here" and "xfer move here" and hands
//! the dropped paths to `xfer.exe add`. It runs inside `explorer.exe`; see `docs/spec/integration.md`.
//!
//! Panics must never cross an `extern "system"` boundary, so every export and COM method runs inside
//! [`guard`]. That only works with `panic = "unwind"`; do not set `panic = "abort"` for this crate.
#![cfg(windows)]

mod factory;
mod launch;
mod menu;

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_INVALIDARG, E_UNEXPECTED, S_FALSE, S_OK,
};
use windows::core::{Error, GUID, HRESULT, Result};

/// Must equal `CLSID` in `xfer-integrate`.
pub const CLSID_XFER_SHELL: GUID = GUID::from_u128(0x6B1F3C2A_5E8D_4F7A_9C3B_2D1E0A9F8B47);

static MODULE_REFS: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct ModuleRef;

impl ModuleRef {
    pub(crate) fn acquire() -> Self {
        MODULE_REFS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for ModuleRef {
    fn drop(&mut self) {
        MODULE_REFS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn lock_server(lock: bool) {
    if lock {
        MODULE_REFS.fetch_add(1, Ordering::SeqCst);
    } else {
        MODULE_REFS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn guard<T>(body: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| Err(Error::from(E_UNEXPECTED)))
}

pub(crate) fn guard_hresult(body: impl FnOnce() -> HRESULT) -> HRESULT {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(E_UNEXPECTED)
}

/// # Safety
/// Called by COM with valid pointers: `rclsid` and `riid` point to GUIDs and `ppv` to writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    guard_hresult(|| {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `ppv` is non-null and the caller passes writable storage for one pointer.
        unsafe { *ppv = std::ptr::null_mut() };
        // SAFETY: `rclsid` is non-null and points to a GUID for the duration of the call.
        if unsafe { *rclsid } != CLSID_XFER_SHELL {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        // SAFETY: `riid` is non-null and `ppv` was checked above and cleared.
        unsafe { factory::create(riid, ppv) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    guard_hresult(|| {
        if MODULE_REFS.load(Ordering::SeqCst) == 0 {
            S_OK
        } else {
            S_FALSE
        }
    })
}
