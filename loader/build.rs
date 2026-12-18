// Config: embed the matching release payload and OS-loaded Rust std runtime.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
#[allow(dead_code)]
#[path = "src/image.rs"]
mod image;
fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-env-changed=YANDERE_PAYLOAD_PATH");
    let payload = env::var_os("YANDERE_PAYLOAD_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
            out.ancestors()
                .find(|path| path.file_name().is_some_and(|name| name == "build"))
                .and_then(|path| path.parent())
                .and_then(|path| path.parent())
                .expect("Cargo target directory")
                .join("release/yandere.dll")
        });
    let payload = payload.canonicalize().expect(
        "build the release payload first (README.md), or set YANDERE_PAYLOAD_PATH to its DLL",
    );
    println!("cargo:rustc-env=YANDERE_PAYLOAD_PATH={}", payload.display());
    println!("cargo:rerun-if-changed={}", payload.display());
    let bytes = fs::read(&payload).expect("build payload first using README.md");
    let parsed = image::Image::parse(&bytes)
        .expect("payload must support manual map; use README.md with dynamic std/CRT");
    let output = Command::new(env::var_os("RUSTC").unwrap())
        .args([
            "--print",
            "target-libdir",
            "--target",
            &env::var("TARGET").unwrap(),
        ])
        .output()
        .expect("find Rust runtime");
    assert!(output.status.success(), "rustc target-libdir failed");
    let dir = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    let names: Vec<_> = parsed
        .imports()
        .unwrap()
        .into_iter()
        .filter_map(|(name, _)| String::from_utf8(name[..name.len() - 1].to_vec()).ok())
        .filter(|name| name.starts_with("std-") && name.ends_with(".dll"))
        .collect();
    assert_eq!(
        names.len(),
        1,
        "payload must use exactly one matching dynamic Rust std runtime"
    );
    let runtime = dir.join(&names[0]);
    assert!(runtime.is_file(), "matching Rust runtime missing");
    println!("cargo:rerun-if-changed={}", runtime.display());
    println!("cargo:rustc-env=YANDERE_STD_PATH={}", runtime.display());
    println!("cargo:rustc-env=YANDERE_STD_NAME={}", names[0]);

    // The std DLL and any bundled MSVC runtime DLLs are loaded by the target with
    // `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`, so dependencies placed next to them are
    // resolved. Embed runtime-family dependencies imported by either the payload
    // or std-*.dll (and their transitive runtime-family imports) so the loader
    // works on clean Windows 10/11 and LTSC installs without VC++ Redistributable.
    let mut queue: std::collections::VecDeque<String> = dll_imports(&bytes)
        .into_iter()
        .chain(dll_imports(&fs::read(&runtime).expect("read Rust runtime")))
        .collect();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    seen.insert(names[0].to_ascii_lowercase());
    let mut generated = String::from("&[\n");
    while let Some(name) = queue.pop_front() {
        let key = name.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        if is_runtime_family(&name) {
            match locate_dependency(&name, &dir) {
                Some(path) => {
                    if let Ok(dep_bytes) = fs::read(&path) {
                        queue.extend(dll_imports(&dep_bytes));
                    }
                    let path = path.to_string_lossy().replace('\\', "/");
                    generated.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
                    println!("cargo:rerun-if-changed={path}");
                }
                None => println!(
                    "cargo:warning=yandere: runtime dependency {name} not found to bundle; \
                     the loader may fail on machines without it"
                ),
            }
        } else if !is_system_module(&name) {
            println!(
                "cargo:warning=yandere: unexpected non-system dependency {name}; \
                 not bundled, the loader may fail on machines without it"
            );
        }
    }
    generated.push(']');
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("runtime_deps.rs");
    fs::write(&out, generated).expect("write runtime dependency list");
}

/// True for the MSVC runtime DLL family (the only realistically missing
/// dependency of a prebuilt Rust std DLL on Windows 10+).
fn is_runtime_family(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["vcruntime", "msvcp", "concrt", "vccorlib"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// True for OS-provided modules that must never be bundled next to the runtime.
fn is_system_module(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name.starts_with("api-ms-win-") || name.starts_with("ext-ms-win-") {
        return true;
    }
    const CORE: &[&str] = &[
        "kernel32.dll",
        "kernelbase.dll",
        "ntdll.dll",
        "userenv.dll",
        "ws2_32.dll",
        "wsock32.dll",
        "bcryptprimitives.dll",
        "bcrypt.dll",
        "advapi32.dll",
        "sechost.dll",
        "crypt32.dll",
        "wintrust.dll",
        "ole32.dll",
        "oleaut32.dll",
        "uuid.dll",
        "shell32.dll",
        "shlwapi.dll",
        "user32.dll",
        "gdi32.dll",
        "gdi32full.dll",
        "comdlg32.dll",
        "comctl32.dll",
        "rpcrt4.dll",
        "mswsock.dll",
        "dnsapi.dll",
        "iphlpapi.dll",
        "nsi.dll",
        "psapi.dll",
        "version.dll",
        "cfgmgr32.dll",
        "powrprof.dll",
        "profapi.dll",
        "winmm.dll",
        "imm32.dll",
        "dwmapi.dll",
        "uxtheme.dll",
        "msimg32.dll",
        "opengl32.dll",
        "dxgi.dll",
        "d3d11.dll",
        "setupapi.dll",
        "win32u.dll",
        "msvcrt.dll",
        "ucrtbase.dll",
        "combase.dll",
        "windows.storage.dll",
        "propsys.dll",
        "wintypes.dll",
    ];
    CORE.contains(&name.as_str())
}

/// Find a dependency DLL on the build machine: the OS directory first, then the
/// toolchain, then the target lib directory.
fn locate_dependency(name: &str, lib_dir: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(root) = env::var_os("SystemRoot") {
        dirs.push(PathBuf::from(root).join("System32"));
    }
    if let Some(rustc) = env::var_os("RUSTC") {
        if let Some(bin) = PathBuf::from(rustc).parent() {
            dirs.push(bin.to_path_buf());
        }
    }
    dirs.push(lib_dir.to_path_buf());
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// Minimal PE import-table reader: returns the imported module names (no imports
/// parsed for the icons, only the descriptors we need to classify dependencies).
fn dll_imports(bytes: &[u8]) -> Vec<String> {
    fn u16_at(b: &[u8], p: usize) -> Option<u16> {
        b.get(p..p + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32_at(b: &[u8], p: usize) -> Option<u32> {
        b.get(p..p + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn cstr(b: &[u8], p: usize) -> Option<String> {
        let rest = b.get(p..)?;
        let end = rest.iter().position(|&c| c == 0)?;
        String::from_utf8(rest[..end].to_vec()).ok()
    }
    if bytes.get(..2) != Some(b"MZ") {
        return Vec::new();
    }
    let Some(pe) = u32_at(bytes, 0x3c).map(|v| v as usize) else {
        return Vec::new();
    };
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Vec::new();
    }
    let (Some(sections), Some(opt_size)) = (u16_at(bytes, pe + 6), u16_at(bytes, pe + 20)) else {
        return Vec::new();
    };
    let opt = pe + 24;
    if u16_at(bytes, opt) != Some(0x20b) {
        return Vec::new();
    }
    let (Some(import), _) = (u32_at(bytes, opt + 120), u32_at(bytes, opt + 124)) else {
        return Vec::new();
    };
    let table = opt + opt_size as usize;
    let mut secs = Vec::new();
    for i in 0..sections as usize {
        let s = table + i * 40;
        let (Some(va), Some(vsize), Some(raw), Some(raw_size)) = (
            u32_at(bytes, s + 12),
            u32_at(bytes, s + 8),
            u32_at(bytes, s + 20),
            u32_at(bytes, s + 16),
        ) else {
            return Vec::new();
        };
        secs.push((va as usize, vsize.max(raw_size) as usize, raw as usize));
    }
    let rva = |r: usize| -> Option<usize> {
        secs.iter()
            .find(|(va, size, _)| r >= *va && r < *va + *size)
            .map(|(va, _, raw)| raw + (r - *va))
    };
    if import == 0 {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut cursor = import as usize;
    for _ in 0..4096 {
        let Some(off) = rva(cursor) else { break };
        let Some(name_rva) = u32_at(bytes, off + 12) else {
            break;
        };
        if name_rva == 0 {
            break;
        }
        if let Some(name) = rva(name_rva as usize).and_then(|at| cstr(bytes, at)) {
            result.push(name);
        }
        cursor += 20;
    }
    result
}
