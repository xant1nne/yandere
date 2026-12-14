// Config: PE64 custom payload, process-lifetime code, 120s explicit ready wait.
// Static TLS and delay imports are rejected before target mutation; no game offsets.
use crate::{
    image::{Image, Import},
    loadlib, pe,
    remote::{self, Allocation, Process},
};
use std::os::windows::ffi::OsStrExt;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, OnceLock},
};
use windows::Win32::{
    Foundation::{FILETIME, HANDLE},
    System::Threading::GetProcessTimes,
};
const MANUAL_ATTACH_COOKIE: usize = 0x59414e44;
const INIT_TIMEOUT_S: u64 = 120;
const POLL_MS: u32 = 4;
const RUNTIME_SEARCH_FLAGS: usize = 0x100 | 0x1000; // DLL directory and default search dirs (incl. app dir & System32).
type Key = (u32, u64);
struct Loaded {
    base: usize,
    ready: bool,
    _image: Allocation,
    _bootstrap: Allocation,
    _stage: Allocation,
}
static LOADED: OnceLock<Mutex<HashMap<Key, Option<Loaded>>>> = OnceLock::new();
struct Reservation {
    key: Key,
    committed: bool,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.committed {
            LOADED
                .get()
                .unwrap()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.key);
        }
    }
}
fn protection(flags: u32) -> u32 {
    match (
        flags & 0x20000000 != 0,
        flags & 0x40000000 != 0,
        flags & 0x80000000 != 0,
    ) {
        (true, _, true) => 0x40,
        (true, true, false) => 0x20,
        (true, false, false) => 0x10,
        (false, _, true) => 4,
        (false, true, false) => 2,
        _ => 1,
    }
}
unsafe fn key(handle: HANDLE, pid: u32) -> Result<Key, String> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user)
        .map_err(|e| e.to_string())?;
    Ok((
        pid,
        ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64,
    ))
}
/// Resolve imports inside the target, register unwind data, then initialize once.
pub unsafe fn load(
    handle: HANDLE,
    pid: u32,
    file: &[u8],
    dependency_dir: &Path,
) -> Result<usize, String> {
    let mut image = Image::parse(file)?;
    let entry = pe::export_rva(file, "yd_entry").ok_or("missing yd_entry export")?;
    let status = pe::export_rva(file, "YANDERE_INIT_STATUS")
        .ok_or("missing initialization status export")?;
    if !image.executable(entry)
        || status
            .checked_add(4)
            .is_none_or(|end| end > image.bytes.len())
    {
        return Err("invalid initialization exports".into());
    }
    let key = key(handle, pid)?;
    let registry = LOADED.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let mut loaded = registry.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = loaded.get(&key) {
            return match record {
                Some(r) if r.ready => {
                    if Process::duplicate(handle)?.read_u32(r.base + status)? == 2 {
                        Ok(r.base)
                    } else {
                        Err("mapped payload is no longer ready; restart target".into())
                    }
                }
                _ => {
                    Err("previous mapping is pending or failed; restart target before retry".into())
                }
            };
        }
        loaded.insert(key, None);
    }
    let mut reservation = Reservation {
        key,
        committed: false,
    };
    let process = Process::duplicate(handle)?;
    let mut load_lock = process.reserve_load(&format!(
        "Local\\yandere.manualmap.{}.{:016X}",
        key.0, key.1
    ))?;
    let allocation = process.allocate(image.bytes.len())?;
    let base = allocation.address;
    image.relocate(base)?;
    let loader = loadlib::remote_function(pid, "kernel32.dll", "LoadLibraryW")?;
    let runtime_loader = loadlib::remote_function(pid, "kernel32.dll", "LoadLibraryExW")?;
    let last_error = loadlib::remote_function(pid, "kernel32.dll", "GetLastError")?;
    let getproc = loadlib::remote_function(pid, "kernel32.dll", "GetProcAddress")?;
    let add_table = loadlib::remote_function(pid, "ntdll.dll", "RtlAddFunctionTable")?;
    for (library, imports) in image.imports()? {
        let library = String::from_utf8(library[..library.len() - 1].to_vec())
            .map_err(|_| "non-UTF8 import library")?;
        if library.contains(['/', '\\', ':']) {
            return Err("invalid import library name".into());
        }
        let bundled = dependency_dir.join(&library);
        let is_std = library.len() >= 4 && library[..4].eq_ignore_ascii_case("std-");
        let use_bundled = if is_std {
            if !bundled.is_file() {
                return Err(format!("matching Rust runtime missing: {library}"));
            }
            true
        } else {
            bundled.is_file()
        };
        let path = if use_bundled {
            let raw = bundled.to_string_lossy();
            if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                std::path::PathBuf::from(format!(r"\\{unc}"))
            } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
                std::path::PathBuf::from(stripped)
            } else {
                bundled.clone()
            }
        } else {
            std::path::PathBuf::from(&library)
        };
        let wide: Vec<u8> = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let name = process.allocate(wide.len())?;
        process.write(name.address, &wide)?;
        load_lock.published = true;
        let (entry, flags) = if use_bundled {
            (runtime_loader, RUNTIME_SEARCH_FLAGS)
        } else {
            (loader, 0)
        };
        let (module, error) =
            process.call_with_error(entry, [name.address, 0, flags], vec![name], last_error)?;
        load_lock.published = false; // The call finished; its buffers and failed-load guard can be released.
        let module = module as usize;
        if module == 0 {
            let policy = process
                .signature_policy()
                .map(|bits| format!("0x{bits:X}"))
                .unwrap_or_else(|e| e);
            return Err(format!("target failed to load dependency {library}; Win32={error} ({}); path={}; target_signature_policy={policy}",std::io::Error::from_raw_os_error(error as i32),path.display()));
        }
        // Only trust on-disk export RVAs for std-*.dll after confirming the target's mapped
        // PE header matches the exact file on disk; other DLLs (e.g. vcruntime140.dll) may
        // already be loaded from another build in the target and must use GetProcAddress.
        let bundled_image = if is_std {
            std::fs::read(&bundled).ok().filter(|file| {
                let Some((nt, timestamp, size_of_image)) = pe::header_identity(file) else {
                    return false;
                };
                let remote_nt = module
                    .checked_add(0x3c)
                    .and_then(|addr| process.read_u32(addr).ok());
                let remote_ts = module
                    .checked_add(nt + 8)
                    .and_then(|addr| process.read_u32(addr).ok());
                let remote_size = module
                    .checked_add(nt + 80)
                    .and_then(|addr| process.read_u32(addr).ok());
                remote_nt == Some(nt as u32)
                    && remote_ts == Some(timestamp)
                    && remote_size == Some(size_of_image)
            })
        } else {
            None
        };
        for (slot, symbol) in imports {
            let (label, resolved) = match &symbol {
                Import::Ordinal(ordinal) => (format!("#{ordinal}"), None),
                Import::Name(bytes) => {
                    let name_bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
                    let label = String::from_utf8_lossy(name_bytes).into_owned();
                    let direct = bundled_image
                        .as_deref()
                        .and_then(|file| {
                            std::str::from_utf8(name_bytes)
                                .ok()
                                .and_then(|s| pe::export_rva(file, s))
                        })
                        .and_then(|rva| module.checked_add(rva))
                        .map(|addr| addr as u64);
                    (label, direct)
                }
            };
            let function = if let Some(addr) = resolved {
                addr
            } else {
                let (argument, keep) = match symbol {
                    Import::Ordinal(ordinal) => (ordinal as usize, vec![]),
                    Import::Name(bytes) => {
                        let name = process.allocate(bytes.len())?;
                        process.write(name.address, &bytes)?;
                        (name.address, vec![name])
                    }
                };
                load_lock.published = true;
                let (function, error) =
                    process.call_with_error(getproc, [module, argument, 0], keep, last_error)?;
                load_lock.published = false;
                if function == 0 {
                    return Err(format!(
                        "unresolved import {library}!{label} at IAT RVA 0x{slot:X}; Win32={error} ({}); module=0x{module:X}",
                        std::io::Error::from_raw_os_error(error as i32)
                    ));
                }
                function
            };
            image.patch_u64(slot, function)?;
        }
    }
    let callbacks = image.tls_callbacks(base as u64)?;
    let unwind = image.unwind()?;
    process.write(base, &image.bytes)?;
    process.protect(base, image.bytes.len(), 1)?;
    process.protect(base, image.headers, 2)?;
    for section in &image.sections {
        if section.size != 0 {
            process.protect(base + section.rva, section.size, protection(section.flags))?;
        }
    }
    process.flush(base, image.bytes.len())?;
    let stage = process.allocate(4)?;
    let emit_stage = |code: &mut Vec<u8>, value: u32| {
        code.extend_from_slice(&[0x48, 0xb8]);
        code.extend_from_slice(&(stage.address as u64).to_le_bytes());
        code.extend_from_slice(&[0xc7, 0x00]);
        code.extend_from_slice(&value.to_le_bytes());
    };
    let mut code = vec![0x48, 0x83, 0xec, 0x28];
    emit_stage(&mut code, 1);
    for callback in callbacks {
        remote::emit_call(&mut code, base + callback, [base, 1, MANUAL_ATTACH_COOKIE]);
    }
    if image.entry != 0 {
        emit_stage(&mut code, 2);
        remote::emit_call(
            &mut code,
            base + image.entry,
            [base, 1, MANUAL_ATTACH_COOKIE],
        );
        code.extend_from_slice(&[
            0x85, 0xc0, 0x75, 0x0a, 0xb8, 1, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3,
        ]);
    }
    emit_stage(&mut code, 3);
    remote::emit_call(&mut code, base + entry, [base, 0, 0]);
    code.extend_from_slice(&[0x48, 0x83, 0xc4, 0x28, 0xc3]);
    let code_end = code.len();
    while code.len() % 4 != 0 {
        code.push(0);
    }
    let unwind_offset = code.len();
    // UNWIND_INFO: version 1; sub rsp, 0x28 in a four-byte prologue.
    code.extend_from_slice(&[1, 4, 1, 0, 4, 0x42, 0, 0]);
    let table_offset = code.len();
    for value in [0u32, code_end as u32, unwind_offset as u32] {
        code.extend_from_slice(&value.to_le_bytes());
    }
    let bootstrap = process.allocate(code.len())?;
    process.write(bootstrap.address, &code)?;
    process.protect(bootstrap.address, bootstrap.size, remote::EXECUTE_READ)?;
    process.flush(bootstrap.address, bootstrap.size)?;
    let bootstrap_address = bootstrap.address;
    let stage_address = stage.address;
    // From publication onward, an OS unwind table/callback may reference this memory.
    load_lock.published = true;
    registry.lock().unwrap_or_else(|e| e.into_inner()).insert(
        key,
        Some(Loaded {
            base,
            ready: false,
            _image: allocation,
            _bootstrap: bootstrap,
            _stage: stage,
        }),
    );
    reservation.committed = true;
    if process.call(
        add_table,
        [bootstrap_address + table_offset, 1, bootstrap_address],
    )? == 0
    {
        return Err("target rejected bootstrap unwind table".into());
    }
    if let Some((rva, count)) = unwind {
        if process.call(add_table, [base + rva, count, base])? == 0 {
            return Err(
                "target rejected unwind function table; restart target before retry".into(),
            );
        }
    }
    let thread = process.start(bootstrap_address, 0)?;
    let started = std::time::Instant::now();
    loop {
        if thread.wait(POLL_MS)? {
            let exit = thread.exit_code()?;
            let reached = process.read_u32(stage_address).unwrap_or(0);
            let init_status = process.read_u32(base + status).unwrap_or(u32::MAX);
            return Err(format!(
                "initialization thread exited before readiness: 0x{exit:08X}; stage={reached}; init_status={init_status}; base=0x{base:X}"
            ));
        }
        match process.read_u32(base + status)? {
            2 => {
                registry
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(&key)
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .ready = true;
                return Ok(base);
            }
            3 => {
                return Err(
                    "yandere initialization failed; see log; restart target before retry".into(),
                )
            }
            4 | 5 => return Err("yandere stopped; restart target to reload".into()),
            0 | 1 => {}
            _ => return Err("unknown initialization status".into()),
        }
        if started.elapsed().as_secs() >= INIT_TIMEOUT_S {
            return Err("initialization timed out; readiness was not confirmed; restart target before retry".into());
        }
    }
}
