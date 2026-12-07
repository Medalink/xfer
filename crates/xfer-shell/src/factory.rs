use std::ffi::c_void;

use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_POINTER};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, Ref, Result, implement};

use crate::menu::XferMenu;
use crate::{ModuleRef, guard, lock_server};

#[implement(IClassFactory)]
struct ClassFactory {
    _module: ModuleRef,
}

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<'_, IUnknown>,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> Result<()> {
        guard(|| {
            if riid.is_null() || ppv.is_null() {
                return Err(E_POINTER.into());
            }
            // SAFETY: `ppv` is non-null and the caller passes writable storage for one pointer.
            unsafe { *ppv = std::ptr::null_mut() };
            if !outer.is_null() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let menu: IUnknown = XferMenu::new().into();
            // SAFETY: `riid` and `ppv` were checked above.
            unsafe { menu.query(riid, ppv) }.ok()
        })
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        guard(|| {
            lock_server(lock.as_bool());
            Ok(())
        })
    }
}

pub(crate) unsafe fn create(riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let factory: IClassFactory = ClassFactory {
        _module: ModuleRef::acquire(),
    }
    .into();
    // SAFETY: forwarded from this function's contract.
    unsafe { factory.query(riid, ppv) }
}
