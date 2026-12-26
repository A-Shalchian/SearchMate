//! Lets the updater see that a window is still working on files, because the installer closes every window.

use crate::shell::wide;
use std::ptr::null;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};

const NAME: &str = "SearchMate.Working";
const CHECK_EVERY: Duration = Duration::from_millis(500);

/// Exists while file work is going on. Windows removes it when the program ends, also after a crash.
pub struct Working(HANDLE);

impl Working {
    pub fn start() -> Working {
        Working::named(NAME)
    }

    fn named(name: &str) -> Working {
        Working(unsafe { CreateEventW(null(), 1, 0, event(name).as_ptr()) })
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn event(name: &str) -> Vec<u16> {
    wide(&format!("Local\\{}", crate::single::name(name)))
}

fn any(name: &str) -> bool {
    unsafe {
        let event = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, event(name).as_ptr());
        !event.is_null() && CloseHandle(event) != 0
    }
}

/// Returns when no window is working on files. Calls `on_wait` once if that takes time.
pub fn wait_for_all(on_wait: impl FnOnce()) {
    wait(NAME, on_wait);
}

fn wait(name: &str, on_wait: impl FnOnce()) {
    if !any(name) {
        return;
    }
    on_wait();
    while any(name) {
        std::thread::sleep(CHECK_EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn waits_until_the_last_window_is_done() {
        let name = format!("SearchMate.TestWorking{}", std::process::id());
        wait(&name, || panic!("nothing is working"));
        let (first, second) = (Working::named(&name), Working::named(&name));
        let (tell, told) = channel();
        let waiting = std::thread::spawn(move || {
            wait(&name, || tell.send("waiting").unwrap());
            tell.send("done").unwrap();
        });
        assert_eq!(told.recv().unwrap(), "waiting");
        drop(first);
        assert!(told.recv_timeout(CHECK_EVERY * 2).is_err(), "one window still works");
        drop(second);
        assert_eq!(told.recv().unwrap(), "done");
        waiting.join().unwrap();
    }
}
