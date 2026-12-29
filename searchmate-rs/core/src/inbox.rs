//! The explorer window that is already open gets the folders that later starts ask for.

use crate::shell::wide;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    GetWindowThreadProcessId, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
    WM_APP, WM_COPYDATA, WM_DESTROY, WNDCLASSW, WS_POPUP,
};

pub const EXPLORER: &str = "SearchMate.Tabs";
pub const SETTINGS: &str = "SearchMate.Settings";
pub const VIEWER: &str = "SearchMate.Viewer";
const CLOSE: u32 = WM_APP + 1;
const TAKEN: LRESULT = 1;
const MAX_BYTES: u32 = 128 << 10;
const PATIENCE: Duration = Duration::from_secs(4);
const RETRY: Duration = Duration::from_millis(20);

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Started without a path.
    Nothing,
    Folder(PathBuf),
    File(PathBuf),
}

impl Ask {
    pub fn from_path(path: Option<&Path>) -> Ask {
        match path {
            Some(path) if path.is_file() => Ask::File(path.into()),
            Some(path) => Ask::Folder(path.into()),
            None => Ask::Nothing,
        }
    }

    fn parts(&self) -> (usize, String) {
        match self {
            Ask::Nothing => (0, String::new()),
            Ask::Folder(path) => (1, path.to_string_lossy().into_owned()),
            Ask::File(path) => (2, path.to_string_lossy().into_owned()),
        }
    }

    fn from_parts(kind: usize, text: String) -> Option<Ask> {
        match kind {
            0 => Some(Ask::Nothing),
            1 => Some(Ask::Folder(text.into())),
            2 => Some(Ask::File(text.into())),
            _ => None,
        }
    }
}

type OnAsk = Box<dyn Fn(Ask)>;

thread_local! {
    static RECEIVER: RefCell<Option<(Arc<AtomicBool>, OnAsk)>> = const { RefCell::new(None) };
}

pub struct Inbox {
    claim: isize,
    window: Arc<AtomicIsize>,
    open: Arc<AtomicBool>,
}

pub enum Start {
    /// This is the first window, and it gets what later starts ask for.
    First(Inbox),
    /// The open window took it, so this program can quit.
    Sent,
    /// The open window does not answer.
    Alone,
}

pub fn start(name: &str, ask: &Ask, on_ask: impl Fn(Ask) + Send + 'static) -> Start {
    let name = crate::single::name(name);
    let started = Instant::now();
    while started.elapsed() < PATIENCE {
        if let Some(claim) = claim(&name) {
            return Start::First(Inbox::open(claim, name, on_ask));
        }
        if send_to(&name, ask).is_some() {
            return Start::Sent;
        }
        // The other window is about to open or to close.
        std::thread::sleep(RETRY);
    }
    Start::Alone
}

/// Gives the process that took it, or nothing when no window is open.
pub fn send(name: &str, ask: &Ask) -> Option<u32> {
    send_to(&crate::single::name(name), ask)
}

fn claim(name: &str) -> Option<HANDLE> {
    unsafe {
        let event = CreateEventW(null(), 0, 0, wide(&format!("Local\\{name}")).as_ptr());
        let first = GetLastError() != ERROR_ALREADY_EXISTS;
        if first && !event.is_null() {
            return Some(event);
        }
        CloseHandle(event);
        None
    }
}

fn send_to(name: &str, ask: &Ask) -> Option<u32> {
    let (kind, text) = ask.parts();
    let units: Vec<u16> = text.encode_utf16().collect();
    let data = COPYDATASTRUCT { dwData: kind, cbData: units.len() as u32 * 2, lpData: units.as_ptr() as _ };
    unsafe {
        let window = FindWindowW(wide(name).as_ptr(), null());
        if window.is_null() {
            return None;
        }
        let (mut process, mut answer) = (0, 0);
        GetWindowThreadProcessId(window, &mut process);
        AllowSetForegroundWindow(process);
        let sent = SendMessageTimeoutW(window, WM_COPYDATA, 0, &data as *const _ as LPARAM, SMTO_ABORTIFHUNG, 2000, &mut answer);
        (sent != 0 && answer as LRESULT == TAKEN).then_some(process)
    }
}

impl Inbox {
    fn open(claim: HANDLE, name: String, on_ask: impl Fn(Ask) + Send + 'static) -> Inbox {
        let inbox = Inbox { claim: claim as isize, window: Default::default(), open: Arc::new(AtomicBool::new(true)) };
        let (window, open) = (inbox.window.clone(), inbox.open.clone());
        std::thread::spawn(move || unsafe {
            RECEIVER.set(Some((open.clone(), Box::new(on_ask))));
            let (class, instance) = (wide(&name), GetModuleHandleW(null()));
            let mut kind: WNDCLASSW = std::mem::zeroed();
            kind.lpfnWndProc = Some(received);
            kind.hInstance = instance;
            kind.lpszClassName = class.as_ptr();
            RegisterClassW(&kind);
            let made = CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), instance, null());
            window.store(made as isize, SeqCst);
            if made.is_null() || !open.load(SeqCst) {
                return;
            }
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        });
        inbox
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.open.store(false, SeqCst);
        unsafe {
            let window = self.window.load(SeqCst);
            if window != 0 {
                PostMessageW(window as HWND, CLOSE, 0, 0);
            }
            CloseHandle(self.claim as HANDLE);
        }
    }
}

unsafe extern "system" fn received(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_COPYDATA => RECEIVER.with_borrow(|receiver| {
            let Some((open, on_ask)) = receiver.as_ref().filter(|r| r.0.load(SeqCst)) else { return 0 };
            let data = unsafe { &*(l as *const COPYDATASTRUCT) };
            if data.cbData > MAX_BYTES || (data.cbData > 0 && data.lpData.is_null()) {
                return 0;
            }
            let bytes = if data.cbData == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize) } };
            let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            match Ask::from_parts(data.dwData, String::from_utf16_lossy(&units)) {
                Some(ask) if open.load(SeqCst) => {
                    on_ask(ask);
                    TAKEN
                }
                _ => 0,
            }
        }),
        CLOSE => {
            unsafe { DestroyWindow(window) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_window_gets_what_later_starts_ask_for() {
        let name = format!("SearchMate.Test{}", std::process::id());
        let (got, asks) = std::sync::mpsc::channel();
        let open = |got: std::sync::mpsc::Sender<Ask>, ask: &Ask| start(&name, ask, move |ask| drop(got.send(ask)));
        assert_eq!(send(&name, &Ask::Nothing), None);
        let Start::First(first) = open(got.clone(), &Ask::Nothing) else { panic!("nothing else is open") };
        let folder = Ask::Folder("C:\\\u{fc} b".into());
        assert!(matches!(open(got.clone(), &folder), Start::Sent));
        assert_eq!(asks.recv_timeout(PATIENCE).unwrap(), folder);
        assert_eq!(send(&name, &Ask::Nothing), Some(std::process::id()));
        assert_eq!(asks.recv_timeout(PATIENCE).unwrap(), Ask::Nothing);
        drop(first);
        assert_eq!(send(&name, &folder), None, "a closing window takes nothing");
        assert!(matches!(open(got, &folder), Start::First(_)), "the next start becomes the first");
    }
}
