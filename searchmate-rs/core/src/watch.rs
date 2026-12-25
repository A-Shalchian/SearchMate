use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};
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

/// Reports names that appear, change or go away anywhere below one folder until it is dropped.
pub struct TreeWatch(Arc<Event>);

impl TreeWatch {
    /// `on_names` gets the changed paths, or nothing when there were too many to list.
    pub fn new(root: PathBuf, on_names: impl Fn(&[PathBuf]) + Send + 'static) -> TreeWatch {
        let stop = Arc::new(Event(unsafe { CreateEventW(null(), 1, 0, null()) }));
        let stopped = stop.clone();
        std::thread::spawn(move || unsafe { watch_tree(&root, &stopped, on_names) });
        TreeWatch(stop)
    }
}

impl Drop for TreeWatch {
    fn drop(&mut self) {
        unsafe { SetEvent(self.0.0) };
    }
}

unsafe fn watch_tree(root: &Path, stopped: &Event, on_names: impl Fn(&[PathBuf])) {
    const SPACE: usize = 16 << 10;
    unsafe {
        let folder = CreateFileW(
            crate::fileops::wide_path(root).as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            null_mut(),
        );
        if folder == INVALID_HANDLE_VALUE {
            return;
        }
        let folder = Event(folder);
        let changed = Event(CreateEventW(null(), 0, 0, null()));
        let mut data = vec![0u32; SPACE / 4];
        loop {
            let mut waiting: OVERLAPPED = std::mem::zeroed();
            waiting.hEvent = changed.0;
            let names = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
            if ReadDirectoryChangesW(folder.0, data.as_mut_ptr() as _, SPACE as u32, 1, names, null_mut(), &mut waiting, None) == 0 {
                return;
            }
            let mut len = 0;
            if WaitForMultipleObjects(2, [stopped.0, changed.0].as_ptr(), 0, INFINITE) != WAIT_OBJECT_0 + 1 {
                CancelIo(folder.0);
                GetOverlappedResult(folder.0, &waiting, &mut len, 1);
                return;
            }
            if GetOverlappedResult(folder.0, &waiting, &mut len, 0) == 0 {
                return;
            }
            let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, len as usize);
            on_names(&changed_names(bytes).map(|name| root.join(name)).collect::<Vec<_>>());
        }
    }
}

/// Layout is FILE_NOTIFY_INFORMATION.
fn changed_names(mut data: &[u8]) -> impl Iterator<Item = String> + '_ {
    std::iter::from_fn(move || {
        let number = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
        let (next, len) = (number(0)?, number(8)?);
        let units: Vec<u16> = data.get(12..12 + len)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        data = if next == 0 { &[] } else { data.get(next..).unwrap_or_default() };
        Some(String::from_utf16_lossy(&units))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_tree_reports_names_deep_inside_until_it_is_dropped() {
        let root = std::env::temp_dir().join(format!("sm-tree-{}", std::process::id()));
        let deep = root.join("a").join("b");
        std::fs::create_dir_all(&deep).unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let watch = TreeWatch::new(root.clone(), move |names| drop(send.send(names.to_vec())));
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(deep.join("new.txt"), "x").unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(5)).unwrap(), [deep.join("new.txt")]);
        drop(watch);
        let closed = std::iter::from_fn(|| Some(receive.recv_timeout(Duration::from_secs(5)))).find(|r| r.is_err());
        assert_eq!(closed, Some(Err(std::sync::mpsc::RecvTimeoutError::Disconnected)));
        std::fs::remove_dir_all(root).unwrap();
    }
}
