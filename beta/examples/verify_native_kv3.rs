// Config block: separate process, OS-loaded tier0 only; no game process handles.
use std::{
    ffi::{c_void, CString},
    path::PathBuf,
};
const DEFAULT_TIER0: &str = r"C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\tier0.dll";
const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x100;
const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x1000;
const MATERIALS: [(&str, &str); 3] = [
    ("plastic", include_str!("../materials/plastic.kv3")),
    ("flat", include_str!("../materials/flat.kv3")),
    ("metallic", include_str!("../materials/metallic.kv3")),
];

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
}

fn main() -> Result<(), String> {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| DEFAULT_TIER0.into());
    let absolute = path.canonicalize().map_err(|error| error.to_string())?;
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = absolute.as_os_str().encode_wide().chain(Some(0)).collect();
    // tier0 remains loaded for this executable's lifetime. No borrowed engine
    // function pointers survive the process, and no game module is patched.
    let handle = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    for (name, source) in MATERIALS {
        let source = CString::new(source).map_err(|error| error.to_string())?;
        unsafe { yandere_world_beta::kv3::validate(&source) }
            .map_err(|error| format!("{name}: {error:?}"))?;
        println!("{name}: native LoadKV3 parse + destructor PASS");
    }
    let malformed = c"this is not a KV3 material";
    if unsafe { yandere_world_beta::kv3::validate(malformed) }
        != Err(yandere_world_beta::kv3::Error::ParseFailed)
    {
        return Err("invalid KV3 was not rejected".into());
    }
    println!("malformed KV3: rejected PASS");
    Ok(())
}
