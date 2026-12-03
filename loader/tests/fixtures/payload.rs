// Config: isolated manual-map smoke fixture. No game calls, no static TLS or CRT.
#![no_std]
use core::{
    ffi::c_void,
    sync::atomic::{AtomicU32, Ordering},
};
#[no_mangle]
pub static YANDERE_INIT_STATUS: AtomicU32 = AtomicU32::new(0);
#[link(name = "kernel32")]
extern "system" {
    fn Sleep(ms: u32);
}
#[no_mangle]
pub static ENTRY_POINTER: extern "system" fn(*mut c_void) -> u32 = yd_entry;
#[no_mangle]
pub extern "system" fn yd_entry(_: *mut c_void) -> u32 {
    YANDERE_INIT_STATUS.store(2, Ordering::Release);
    loop {
        unsafe {
            Sleep(4);
        }
    }
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
