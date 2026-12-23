use crate::shell::wide;
use std::ptr::null;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};

/// True for the first program that asks. The claim ends when that program closes.
pub fn claim(name: &str) -> bool {
    let event = unsafe { CreateEventW(null(), 0, 0, wide(&format!("Local\\{name}")).as_ptr()) };
    !event.is_null() && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS
}

/// Runs `woken` when the program is started again and that copy asks to `wake` this one. Returns false in the second copy, which should quit.
pub fn first_copy(name: &str, wake: bool, woken: impl Fn() + Send + 'static) -> bool {
    let event = unsafe { CreateEventW(null(), 0, 0, wide(&format!("Local\\{name}")).as_ptr()) };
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
