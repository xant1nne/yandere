// Config block: native tier0 ABI, verified offline against the installed DLL.
// No game-process access: resolves only tier0 already loaded in the current process.
use std::ffi::{c_char, CStr};
use yandere_core::{modules::export, pattern::scan_module};

pub const SIG_KV3_CONSTRUCT: &str = "40 53 48 83 EC 30 80 FA 06 0F B6 C2 41 B9 16";
pub const SIG_KV3_DESTROY: &str =
    "40 57 41 57 48 83 EC 38 4C 8B 01 44 8B FA 49 8B C0 48 8B F9 48 C1 E8 02";
pub const LOAD_KV3_TEXT_EXPORT: &CStr =
    c"?LoadKV3@@YA_NPEAVKeyValues3@@PEAVCUtlString@@PEBDAEBUKV3ID_t@@2I@Z";
const INITIAL_TYPE: u8 = 1;
const INITIAL_SUBTYPE: u8 = 6;
const LOAD_FLAGS: u32 = 0;
const GENERIC_FORMAT_LOW: u64 = 0x41B8_1851_8343_427E;
const GENERIC_FORMAT_HIGH: u64 = 0xB5F4_47C2_3C0C_DF8C;

#[repr(C)]
#[derive(Default)]
struct KeyValues3 {
    metadata: u64,
    payload: u64,
}

#[repr(C)]
struct FormatId {
    name: *const c_char,
    low: u64,
    high: u64,
}

type ConstructFn = unsafe extern "system" fn(*mut KeyValues3, u8, u8) -> *mut KeyValues3;
type DestroyFn = unsafe extern "system" fn(*mut KeyValues3, u32);
type LoadTextFn = unsafe extern "system" fn(
    *mut KeyValues3,
    usize,
    *const c_char,
    *const FormatId,
    *const c_char,
    u32,
) -> bool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ConstructorMissing,
    DestructorMissing,
    LoaderMissing,
    ConstructorFailed,
    ParseFailed,
}

#[derive(Clone, Copy)]
pub(crate) struct Api {
    construct: ConstructFn,
    destroy: DestroyFn,
    load: LoadTextFn,
}

impl Api {
    /// # Safety
    /// Requires the supported tier0 DLL in this process; keep it mapped until
    /// all Api and Tree users have finished. Signatures are build-specific.
    pub(crate) unsafe fn resolve() -> Result<Self, Error> {
        let construct =
            scan_module("tier0.dll", SIG_KV3_CONSTRUCT).ok_or(Error::ConstructorMissing)?;
        let destroy = scan_module("tier0.dll", SIG_KV3_DESTROY).ok_or(Error::DestructorMissing)?;
        let load = export("tier0.dll", LOAD_KV3_TEXT_EXPORT).ok_or(Error::LoaderMissing)?;
        Ok(Self {
            construct: std::mem::transmute::<usize, ConstructFn>(construct),
            destroy: std::mem::transmute::<usize, DestroyFn>(destroy),
            load: std::mem::transmute::<usize, LoadTextFn>(load),
        })
    }

    pub(crate) unsafe fn parse(self, source: &CStr) -> Result<Tree, Error> {
        let mut storage = Box::<KeyValues3>::default();
        let pointer = &mut *storage as *mut KeyValues3;
        if (self.construct)(pointer, INITIAL_TYPE, INITIAL_SUBTYPE) != pointer {
            return Err(Error::ConstructorFailed);
        }
        let mut tree = Tree { storage, api: self };
        let format = FormatId {
            name: c"generic".as_ptr(),
            low: GENERIC_FORMAT_LOW,
            high: GENERIC_FORMAT_HIGH,
        };
        if !(self.load)(
            tree.address() as *mut KeyValues3,
            0,
            source.as_ptr(),
            &format,
            std::ptr::null(),
            LOAD_FLAGS,
        ) {
            return Err(Error::ParseFailed);
        }
        Ok(tree)
    }
}

pub(crate) struct Tree {
    storage: Box<KeyValues3>,
    api: Api,
}

impl Tree {
    pub(crate) fn address(&mut self) -> usize {
        (&mut *self.storage as *mut KeyValues3) as usize
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        unsafe {
            (self.api.destroy)(&mut *self.storage, 0);
        }
    }
}

/// Parses and destroys a tree using the exact native KV3 backend of beta.
/// Does not create materials, install hooks or access another process.
///
/// # Safety
/// Load the supported tier0.dll with the OS loader into this process first,
/// and keep it mapped until this call returns. See Api's lifetime requirements.
pub unsafe fn validate(source: &CStr) -> Result<(), Error> {
    let api = Api::resolve()?;
    let tree = api.parse(source)?;
    drop(tree);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_tree_and_format_match_x64_abi() {
        assert_eq!(std::mem::size_of::<KeyValues3>(), 16);
        assert_eq!(std::mem::align_of::<KeyValues3>(), 8);
        assert_eq!(std::mem::size_of::<FormatId>(), 24);
        assert_eq!(std::mem::offset_of!(FormatId, low), 8);
        assert_eq!(std::mem::offset_of!(FormatId, high), 16);
    }
}
