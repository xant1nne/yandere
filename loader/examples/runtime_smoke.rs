// Config: dedicated child host; tests only LoadLibraryW of the supplied runtime.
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
    let path = PathBuf::from(std::env::args().nth(1).ok_or("supply runtime DLL path")?);
    let mut host = Host(
        Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg("--host")
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?,
    );
    let mut ready = String::new();
    std::io::BufReader::new(host.0.stdout.take().unwrap())
        .read_line(&mut ready)
        .map_err(|e| e.to_string())?;
    if ready.trim() != "READY" {
        return Err("host failed to initialize".into());
    }
    let handle = yandere_loader::find_process::open_process(host.0.id())?;
    let base = unsafe { yandere_loader::loadlib::load_library(handle.raw(), host.0.id(), &path) }?;
    println!("PASS: exact extracted runtime loads in isolated child at 0x{base:X}");
    Ok(())
}
