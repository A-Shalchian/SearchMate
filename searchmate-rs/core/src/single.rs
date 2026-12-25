use crate::shell::wide;
use std::ptr::null;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};

/// A copy that runs with its own settings, for testing, stays apart from the real one.
pub fn name(base: &str) -> String {
    match std::env::var_os("SEARCHMATE_CONFIG") {
        Some(own) => format!("{base}.{}", own.to_string_lossy().replace(['\\', '/', ':'], "_")),
        None => base.to_owned(),
    }
}

pub fn is_test_copy() -> bool {
    std::env::var_os("SEARCHMATE_CONFIG").is_some()
}

/// Runs `woken` when the program is started again and that copy asks to `wake` this one. Returns false in the second copy, which should quit.
pub fn first_copy(name: &str, wake: bool, woken: impl Fn() + Send + 'static) -> bool {
    let event = unsafe { CreateEventW(null(), 0, 0, wide(&format!("Local\\{}", self::name(name))).as_ptr()) };
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if event.is_null() {
        return true;
    }
    if exists {
        if wake {
            unsafe { SetEvent(event) };
        }
        return false;
    }
    let event = event as usize;
    std::thread::spawn(move || {
        while unsafe { WaitForSingleObject(event as _, INFINITE) } == WAIT_OBJECT_0 {
            woken();
        }
    });
    true
}
