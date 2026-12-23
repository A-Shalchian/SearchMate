use std::path::Path;
use std::ptr::null;
use std::sync::Arc;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification, FindFirstChangeNotificationW,
    FindNextChangeNotification,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

/// Programs often write a file in several steps. Waiting this long reports them as one change.
const SETTLE_MS: u32 = 300;

struct Event(HANDLE);

unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Reports changes directly inside one folder until it is dropped. The thread sleeps in between.
pub struct Watch(Arc<Event>);

impl Watch {
    pub fn new(dir: &Path, on_change: impl Fn() + Send + 'static) -> Watch {
        let stop = Arc::new(Event(unsafe { CreateEventW(null(), 1, 0, null()) }));
        let (dir, stopped) = (crate::fileops::wide_path(dir), stop.clone());
        std::thread::spawn(move || unsafe {
            let what = FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_SIZE
                | FILE_NOTIFY_CHANGE_LAST_WRITE
                | FILE_NOTIFY_CHANGE_ATTRIBUTES;
            let changes = FindFirstChangeNotificationW(dir.as_ptr(), 0, what);
            if changes == INVALID_HANDLE_VALUE {
                return;
            }
            while WaitForMultipleObjects(2, [stopped.0, changes].as_ptr(), 0, INFINITE) == WAIT_OBJECT_0 + 1 {
                if WaitForSingleObject(stopped.0, SETTLE_MS) != WAIT_TIMEOUT || FindNextChangeNotification(changes) == 0 {
                    break;
                }
                on_change();
            }
            FindCloseChangeNotification(changes);
        });
        Watch(stop)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe { SetEvent(self.0.0) };
    }
}
