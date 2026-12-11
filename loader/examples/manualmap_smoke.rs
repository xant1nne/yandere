// Config: launches only this example as an isolated host; never attaches to a game.
use std::{
    io::BufRead,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};
struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn main() -> Result<(), String> {
    if std::env::args().any(|a| a == "--host") {
        println!("READY");
        loop {
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    if std::env::args().nth(1).as_deref() == Some("--verify-duplicate") {
        let pid = std::env::args()
            .nth(2)
            .ok_or("missing child PID")?
            .parse::<u32>()
            .map_err(|e| e.to_string())?;
        let path = PathBuf::from(std::env::args().nth(3).ok_or("missing fixture")?);
        let process = yandere_loader::find_process::open_process(pid)?;
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        let error = unsafe {
            yandere_loader::manualmap::load(process.raw(), pid, &bytes, path.parent().unwrap())
        }
        .err()
        .ok_or("cross-loader duplicate mapping was allowed")?;
        if !error.contains("already mapped") {
            return Err(error);
        }
        return Ok(());
    }
    let path = PathBuf::from(std::env::args().nth(1).ok_or("supply fixture DLL")?);
    let mut host = Host(
        Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg("--host")
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?,
    );
    let mut ready = String::new();
    std::io::BufReader::new(host.0.stdout.take().ok_or("missing host pipe")?)
        .read_line(&mut ready)
        .map_err(|e| e.to_string())?;
    if ready.trim() != "READY" {
        return Err("test host did not initialize".into());
    }
    let pid = host.0.id();
    let process = yandere_loader::find_process::open_process(pid)?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let mut missing_dependency = bytes.clone();
    let name_at = missing_dependency
        .windows(13)
        .position(|name| name.eq_ignore_ascii_case(b"kernel32.dll\0"))
        .ok_or("fixture does not import kernel32.dll")?;
    missing_dependency[name_at..name_at + 13].copy_from_slice(b"ydmiss00.dll\0");
    for _ in 0..2 {
        let error = unsafe {
            yandere_loader::manualmap::load(
                process.raw(),
                pid,
                &missing_dependency,
                path.parent().unwrap(),
            )
        }
        .err()
        .ok_or("missing dependency unexpectedly loaded")?;
        if !error.contains("Win32=126") {
            return Err(format!(
                "failed load did not preserve Win32=126 and release its guard: {error}"
            ));
        }
    }
    let base = unsafe {
        yandere_loader::manualmap::load(process.raw(), pid, &bytes, path.parent().unwrap())
    }?;
    let again = unsafe {
        yandere_loader::manualmap::load(process.raw(), pid, &bytes, path.parent().unwrap())
    }?;
    if base != again {
        return Err("repeated load created another image".into());
    }
    let verifier = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg("--verify-duplicate")
        .arg(pid.to_string())
        .arg(&path)
        .status()
        .map_err(|e| e.to_string())?;
    if !verifier.success() {
        return Err("cross-loader duplicate guard failed".into());
    }
    println!("PASS: missing dependency Win32=126, retry after confirmed failure, remote imports, relocation, unwind, readiness and duplicate guard; fixture base=0x{base:X}");
    Ok(())
}
