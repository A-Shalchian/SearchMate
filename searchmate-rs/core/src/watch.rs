use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows_sys::Win32::System::SystemServices::MAXIMUM_WAIT_OBJECTS;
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

/// Reports changes directly inside some folders until it is dropped. The thread sleeps in between.
pub struct Watch(Arc<Event>);

impl Watch {
    pub fn new(dir: &Path, on_change: impl Fn() + Send + 'static) -> Watch {
        let dir = dir.to_path_buf();
        Watch::all(move || vec![dir], on_change)
    }

    /// `find` runs on the thread of the watch, because asking for drives can take seconds.
    pub fn all(find: impl FnOnce() -> Vec<PathBuf> + Send + 'static, on_change: impl Fn() + Send + 'static) -> Watch {
        let stop = Arc::new(Event(unsafe { CreateEventW(null(), 1, 0, null()) }));
        let stopped = stop.clone();
        std::thread::spawn(move || unsafe {
            let what = FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_SIZE
                | FILE_NOTIFY_CHANGE_LAST_WRITE
                | FILE_NOTIFY_CHANGE_ATTRIBUTES;
            let mut handles = vec![stopped.0];
            let all = find().into_iter().map(|dir| FindFirstChangeNotificationW(crate::fileops::wide_path(&dir).as_ptr(), 0, what));
            handles.extend(all.filter(|&changes| changes != INVALID_HANDLE_VALUE).take(MAXIMUM_WAIT_OBJECTS as usize - 1));
            while handles.len() > 1 {
                let woken = WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE).wrapping_sub(WAIT_OBJECT_0) as usize;
                if woken == 0 || woken >= handles.len() || WaitForSingleObject(stopped.0, SETTLE_MS) != WAIT_TIMEOUT {
                    break;
                }
                if FindNextChangeNotification(handles[woken]) == 0 {
                    // The drive is gone. The others still count.
                    FindCloseChangeNotification(handles.remove(woken));
                    continue;
                }
                on_change();
            }
            for changes in handles.drain(1..) {
                FindCloseChangeNotification(changes);
            }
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

/// A folder can go away and come back, such as one on a USB drive, so this keeps trying.
unsafe fn watch_tree(root: &Path, stopped: &Event, on_names: impl Fn(&[PathBuf])) {
    const TRY_AGAIN_MS: u32 = 3000;
    const TOO_SHORT: Duration = Duration::from_secs(10);
    // Some network drives can't be watched and fail each time.
    const MOST_FAILURES: u32 = 5;
    let (mut was_lost, mut failures) = (false, 0);
    unsafe {
        // Without this, an empty card reader makes Windows ask for a disk.
        SetThreadErrorMode(SEM_FAILCRITICALERRORS, null_mut());
        loop {
            let started = Instant::now();
            let Some(worked) = watch_folder(root, stopped, was_lost, &on_names) else { return };
            failures = if crate::fileops::exists(root) && started.elapsed() < TOO_SHORT { failures + 1 } else { 0 };
            if failures > MOST_FAILURES {
                return;
            }
            if worked {
                on_names(&[]);
            }
            was_lost = true;
            if WaitForSingleObject(stopped.0, TRY_AGAIN_MS) != WAIT_TIMEOUT {
                return;
            }
        }
    }
}

/// Nothing when it was told to stop. Otherwise the folder is gone or can't be watched, and this says if it worked before.
unsafe fn watch_folder(root: &Path, stopped: &Event, was_lost: bool, on_names: &impl Fn(&[PathBuf])) -> Option<bool> {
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
            return Some(false);
        }
        let mut worked = false;
        let folder = Event(folder);
        let changed = Event(CreateEventW(null(), 0, 0, null()));
        let mut data = vec![0u32; SPACE / 4];
        loop {
            let mut waiting: OVERLAPPED = std::mem::zeroed();
            waiting.hEvent = changed.0;
            let names = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
            if ReadDirectoryChangesW(folder.0, data.as_mut_ptr() as _, SPACE as u32, 1, names, null_mut(), &mut waiting, None) == 0 {
                return Some(worked);
            }
            if was_lost && !worked {
                on_names(&[]);
            }
            worked = true;
            let mut len = 0;
            if WaitForMultipleObjects(2, [stopped.0, changed.0].as_ptr(), 0, INFINITE) != WAIT_OBJECT_0 + 1 {
                CancelIo(folder.0);
                GetOverlappedResult(folder.0, &waiting, &mut len, 1);
                return None;
            }
            if GetOverlappedResult(folder.0, &waiting, &mut len, 0) == 0 {
                return Some(worked);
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

    #[test]
    fn every_folder_is_watched_and_a_missing_one_does_not_matter() {
        let root = std::env::temp_dir().join(format!("sm-all-{}", std::process::id()));
        let folders = ["missing", "one", "two"].map(|n| root.join(n));
        folders[1..].iter().for_each(|f| std::fs::create_dir_all(f).unwrap());
        let (send, receive) = std::sync::mpsc::channel();
        let find = folders.to_vec();
        let watch = Watch::all(move || find, move || {
            let _ = send.send(());
        });
        std::thread::sleep(Duration::from_millis(200));
        for folder in &folders[1..] {
            std::fs::write(folder.join("new.txt"), "x").unwrap();
            receive.recv_timeout(Duration::from_secs(5)).unwrap();
            while receive.recv_timeout(Duration::from_millis(700)).is_ok() {}
        }
        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_tree_that_was_gone_is_watched_again() {
        let root = std::env::temp_dir().join(format!("sm-back-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let watch = TreeWatch::new(root.clone(), move |names| drop(send.send(names.to_vec())));
        let next = || receive.recv_timeout(Duration::from_secs(10)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::remove_dir(&root).unwrap();
        assert!(next().is_empty(), "says that it is gone");
        std::fs::create_dir(&root).unwrap();
        assert!(next().is_empty(), "says that it is back");
        std::fs::write(root.join("new.txt"), "x").unwrap();
        assert_eq!(next(), [root.join("new.txt")]);
        drop(watch);
        std::fs::remove_dir_all(root).unwrap();
    }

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
