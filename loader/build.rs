// Config: embed the matching release payload and OS-loaded Rust std runtime.
use std::{env, fs, path::PathBuf, process::Command};
#[allow(dead_code)]
#[path = "src/image.rs"]
mod image;
fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let payload = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../target/release/yandere.dll");
    println!("cargo:rerun-if-changed={}", payload.display());
    let bytes = fs::read(&payload).expect("build payload first using build.bat");
    let parsed = image::Image::parse(&bytes)
        .expect("payload must support manual map; use build.bat with dynamic std/CRT");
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
}
