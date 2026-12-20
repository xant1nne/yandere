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
/// Collision-proof filename used when the target loads a bundled runtime DLL.
/// The OS loader returns already-loaded modules by base name regardless of
/// directory, so loading the plain `std-*.dll` name can silently resolve to a
/// foreign module with different exports. Original names remain on disk for
/// transitive dependency lookup.
pub fn bundled_name(library: &str) -> String {
    format!("yandere-{library}")
}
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
/// Best-effort preload of a bundled DLL's direct imports in the target.
/// Keeps successfully loaded modules loaded so the next attempt can reuse them,
/// and reports per-dependency Win32 errors for diagnostics.
unsafe fn probe_dependencies(
    process: &std::sync::Arc<Process>,
    loader: usize,
    runtime_loader: usize,
    last_error: usize,
    dependency_dir: &Path,
    bytes: &[u8],
    load_lock: &mut remote::LoadLock,
) -> Result<String, String> {
    let mut notes = Vec::new();
    for dependency in pe::import_libraries(bytes) {
        if dependency.contains(['/', '\\', ':']) {
            notes.push(format!("{dependency}:invalid"));
            continue;
        }
        let original = dependency_dir.join(&dependency);
        let prefixed = dependency_dir.join(bundled_name(&dependency));
        let bundled = if prefixed.is_file() {
            Some(prefixed)
        } else if original.is_file() {
            Some(original)
        } else {
            None
        };
        let (wide, function, flags) = if let Some(bundled) = bundled {
            let raw = bundled.to_string_lossy();
            let path = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                std::path::PathBuf::from(format!(r"\\{unc}"))
            } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
                std::path::PathBuf::from(stripped)
            } else {
                bundled.clone()
            };
            let wide: Vec<u8> = path
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            (wide, runtime_loader, RUNTIME_SEARCH_FLAGS)
        } else {
            let wide: Vec<u8> = dependency
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            (wide, loader, 0)
        };
        let name = process.allocate(wide.len())?;
        process.write(name.address, &wide)?;
        load_lock.published = true;
        let (module, error) =
            process.call_with_error(function, [name.address, 0, flags], vec![name], last_error)?;
        load_lock.published = false;
        if module == 0 {
            notes.push(format!("{dependency}:Win32={error}"));
        } else {
            notes.push(format!("{dependency}:ok"));
        }
    }
    Ok(notes.join(","))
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
        let original = dependency_dir.join(&library);
        let prefixed = dependency_dir.join(bundled_name(&library));
        let is_std = library.len() >= 4 && library[..4].eq_ignore_ascii_case("std-");
        let bundled = if prefixed.is_file() {
            Some(prefixed)
        } else if original.is_file() {
            Some(original)
        } else {
            None
        };
        let use_bundled = if is_std {
            if bundled.is_none() {
                return Err(format!("matching Rust runtime missing: {library}"));
            }
            true
        } else {
            bundled.is_some()
        };
        let (path, bundled_bytes) = if let Some(bundled) = bundled.filter(|_| use_bundled) {
            let raw = bundled.to_string_lossy();
            let path = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                std::path::PathBuf::from(format!(r"\\{unc}"))
            } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
                std::path::PathBuf::from(stripped)
            } else {
                bundled.clone()
            };
            let bytes = std::fs::read(&bundled).ok();
            (path, bytes)
        } else {
            (std::path::PathBuf::from(&library), None)
        };
        let wide: Vec<u8> = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let strategies: &[(usize, usize)] = if use_bundled {
            &[
                (runtime_loader, RUNTIME_SEARCH_FLAGS),
                (runtime_loader, 0),
                (loader, 0),
            ]
        } else {
            &[(loader, 0)]
        };
        let mut module = 0usize;
        let mut error = 0u32;
        let mut attempts = Vec::new();
        let mut dependencies = String::new();
        for (attempt, &(entry, flags)) in strategies.iter().enumerate() {
            let name = process.allocate(wide.len())?;
            process.write(name.address, &wide)?;
            load_lock.published = true;
            let (value, err) =
                process.call_with_error(entry, [name.address, 0, flags], vec![name], last_error)?;
            load_lock.published = false; // The call finished; its buffers and failed-load guard can be released.
            module = value as usize;
            error = err;
            let strategy = if entry == runtime_loader {
                "LoadLibraryExW"
            } else {
                "LoadLibraryW"
            };
            if module != 0 {
                attempts.push(format!("{strategy}(0x{flags:X})=0x{module:X}"));
                break;
            }
            attempts.push(format!("{strategy}(0x{flags:X})=err{error}"));
            // A bundled runtime can fail with ERROR_MOD_NOT_FOUND when the target's
            // loader cannot resolve one of its direct dependencies. Load them one
            // by one (recording the exact failure) before the next load attempt.
            if use_bundled && attempt == 0 {
                if let Some(bytes) = bundled_bytes.as_deref() {
                    dependencies = probe_dependencies(
                        &process,
                        loader,
                        runtime_loader,
                        last_error,
                        dependency_dir,
                        bytes,
                        &mut load_lock,
                    )?;
                }
            }
        }
        let attempts_text = attempts.join(",");
        if module == 0 {
            let policy = process
                .signature_policy()
                .map(|bits| format!("0x{bits:X}"))
                .unwrap_or_else(|e| e);
            let dependencies = if dependencies.is_empty() {
                String::new()
            } else {
                format!("; dependencies=[{dependencies}]")
            };
            return Err(format!("target failed to load dependency {library}; Win32={error} ({}); path={}; target_signature_policy={policy}; attempts=[{attempts_text}]{dependencies}",std::io::Error::from_raw_os_error(error as i32),path.display()));
        }
        // Only trust on-disk export RVAs for bundled DLLs after confirming the
        // target's mapped PE header matches the exact file on disk; system DLLs
        // (and anything loaded from another build in the target) must use
        // GetProcAddress.
        let file_identity = if use_bundled {
            bundled_bytes.as_deref().and_then(pe::header_identity)
        } else {
            None
        };
        let remote_identity = (|| {
            let nt = process.read_u32(module.checked_add(0x3c)?).ok()?;
            let timestamp = process
                .read_u32(module.checked_add(nt as usize + 8)?)
                .ok()?;
            let image_size = process
                .read_u32(module.checked_add(nt as usize + 80)?)
                .ok()?;
            Some((nt as usize, timestamp, image_size))
        })();
        let bundled_image = if file_identity.is_some() && file_identity == remote_identity {
            bundled_bytes.as_deref()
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
                    let mut details = format!(
                        "unresolved import {library}!{label} at IAT RVA 0x{slot:X}; Win32={error} ({}); module=0x{module:X}; path={}; load=[{attempts_text}]",
                        std::io::Error::from_raw_os_error(error as i32),
                        path.display()
                    );
                    match (file_identity, remote_identity) {
                        (Some((fnt, fts, fsz)), Some((rnt, rts, rsz))) => details.push_str(&format!(
                            "; identity=file(nt=0x{fnt:X},ts={fts},size=0x{fsz:X}) remote(nt=0x{rnt:X},ts={rts},size=0x{rsz:X}) match={}",
                            (fnt, fts, fsz) == (rnt, rts, rsz)
                        )),
                        (Some((fnt, fts, fsz)), None) => details.push_str(&format!(
                            "; identity=file(nt=0x{fnt:X},ts={fts},size=0x{fsz:X}) remote=unreadable"
                        )),
                        (None, Some((rnt, rts, rsz))) => details.push_str(&format!(
                            "; identity=file=none remote(nt=0x{rnt:X},ts={rts},size=0x{rsz:X})"
                        )),
                        (None, None) => details.push_str("; identity=file=none remote=unreadable"),
                    }
                    match loadlib::modules(pid) {
                        Ok(loaded) => {
                            let prefixed = bundled_name(&library);
                            let same_name: Vec<String> = loaded
                                .iter()
                                .filter(|m| {
                                    m.0.eq_ignore_ascii_case(&library)
                                        || m.0.eq_ignore_ascii_case(&prefixed)
                                })
                                .map(|m| {
                                    format!("{}@0x{:X}+0x{:X}[{}]", m.0, m.2, m.3, m.1.display())
                                })
                                .collect();
                            let owner = loaded
                                .iter()
                                .find(|m| module >= m.2 && module - m.2 < m.3)
                                .map(|m| {
                                    format!("{}@0x{:X}+0x{:X}[{}]", m.0, m.2, m.3, m.1.display())
                                })
                                .unwrap_or_else(|| "unlisted".to_string());
                            details.push_str(&format!(
                                "; same_name=[{}]; owner={owner}",
                                same_name.join(",")
                            ));
                        }
                        Err(e) => details.push_str(&format!("; module_list_error={e}")),
                    }
                    return Err(details);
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
