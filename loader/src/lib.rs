// Config: PE validation is portable; process interaction requires Windows x64.
#[cfg(windows)]
pub mod find_process;
pub mod image;
#[cfg(windows)]
pub mod loadlib;
#[cfg(windows)]
pub mod manualmap;
pub mod pe;
#[cfg(windows)]
mod remote;
