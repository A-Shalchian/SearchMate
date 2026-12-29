use crate::places::{BIN, is_bin};
use crate::{shell::init_thread, system};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, RegisterHotKey, SendInput, VIRTUAL_KEY,
};
use windows::Win32::System::Com::IServiceProvider;
use windows::Win32::UI::Shell::{
    Folder2, IShellBrowser, IShellFolderViewDual, IShellWindows, IWebBrowser2, SID_STopLevelBrowser, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, EnumWindows, DefWindowProcW, DispatchMessageW, FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow,
    GetMessageW, GetWindowTextLengthW, GetWindowThreadProcessId, RegisterClassW, WNDCLASSW,
    HSHELL_WINDOWCREATED, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, PostMessageW, RegisterShellHookWindow, RegisterWindowMessageW,
    SW_HIDE, SW_SHOW, SetForegroundWindow, ShowWindow, WINDOW_EX_STYLE, WM_APP, WM_HOTKEY, WS_POPUP,
};
use windows::core::{BOOL, Interface, PCWSTR, w};

const TITLE: PCWSTR = w!("SearchMate.Handover");
const KEEP: u32 = WM_APP + 1;
const KEEP_FOR: Duration = Duration::from_secs(5);
/// How long another app gets to select the file it wants to show.
const SELECTION: Duration = Duration::from_millis(150);
const STEP: Duration = Duration::from_millis(15);
const HOTKEY: i32 = 2;
/// A key code that no keyboard has. See `win_e` for why our own hotkey is pressed.
const NO_KEY: u16 = 0x97;
const HOME: &str = "::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}";
const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
const RECYCLE_BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

#[derive(Debug, PartialEq)]
enum Place {
    Start,
    Folder(PathBuf),
    /// Control Panel, phones and other places that only Windows can show.
    WindowsOnly,
}

fn place(path: &str) -> Place {
    if path.eq_ignore_ascii_case(HOME) || path.eq_ignore_ascii_case(THIS_PC) {
        Place::Start
    } else if path.eq_ignore_ascii_case(RECYCLE_BIN) {
        Place::Folder(BIN.into())
    } else if Path::new(path).is_dir() {
        Place::Folder(path.into())
    } else {
        Place::WindowsOnly
    }
}

enum News {
    Opened(HWND),
    KeepNext,
}

// Calls to Windows Explorer handle messages of this thread while they wait. Anything that only the loop in `listen` reads
// would get lost then, so the window writes it down here.
thread_local! {
    static NEWS: RefCell<VecDeque<News>> = const { RefCell::new(VecDeque::new()) };
}

unsafe extern "system" fn received(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    static SHELL_HOOK: OnceLock<u32> = OnceLock::new();
    let shell_hook = *SHELL_HOOK.get_or_init(|| unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) });
    let news = match message {
        KEEP => News::KeepNext,
        m if m == shell_hook && w.0 == HSHELL_WINDOWCREATED as usize => News::Opened(HWND(l.0 as _)),
        _ => return unsafe { DefWindowProcW(window, message, w, l) },
    };
    NEWS.with_borrow_mut(|n| n.push_back(news));
    LRESULT(0)
}

/// Lets the next Windows Explorer window stay, for when the user asks for that one.
pub fn keep_next() {
    unsafe {
        if let Ok(window) = FindWindowW(TITLE, None) {
            let _ = PostMessageW(Some(window), KEEP, WPARAM(0), LPARAM(0));
        }
    }
}

/// While ours is the main explorer, a folder that opens in Windows Explorer opens in ours instead.
pub fn listen() {
    std::thread::spawn(|| unsafe {
        init_thread();
        let class = WNDCLASSW { lpfnWndProc: Some(received), lpszClassName: TITLE, ..Default::default() };
        RegisterClassW(&class);
        let made = CreateWindowExW(WINDOW_EX_STYLE(0), TITLE, TITLE, WS_POPUP, 0, 0, 0, 0, None, None, None, None);
        let Ok(window) = made else { return };
        let _ = RegisterHotKey(None, HOTKEY, HOT_KEY_MODIFIERS(0), NO_KEY as u32);
        if !RegisterShellHookWindow(window).as_bool() {
            return;
        }
        let mut keep: Option<Instant> = None;
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
            while let Some(news) = NEWS.with_borrow_mut(|n| n.pop_front()) {
                match news {
                    News::KeepNext => keep = Some(Instant::now()),
                    News::Opened(window) => {
                        if is_explorer(window)
                            && system::is_main_explorer()
                            && keep.take().is_none_or(|asked| asked.elapsed() > KEEP_FOR)
                        {
                            let _ = swap(window);
                        }
                    }
                }
            }
        }
    });
}

fn is_explorer(window: HWND) -> bool {
    let mut name = [0u16; 32];
    let len = unsafe { GetClassNameW(window, &mut name) } as usize;
    String::from_utf16_lossy(&name[..len]) == "CabinetWClass"
}

fn swap(window: HWND) -> windows::core::Result<()> {
    let started = Instant::now();
    let (browser, view, path) = loop {
        match find(window) {
            Ok(Some(found)) => break found,
            _ if started.elapsed() > Duration::from_secs(4) => return Ok(()),
            _ => std::thread::sleep(STEP),
        }
    };
    let target = match place(&path) {
        Place::WindowsOnly => return Ok(()),
        Place::Start => None,
        Place::Folder(folder) => Some(folder),
    };
    if system::program().is_none() {
        return Ok(());
    }
    let _ = unsafe { ShowWindow(window, SW_HIDE) };
    let target = target.map(|folder| Some(&folder).filter(|f| !is_bin(f)).and_then(|_| selected(&view, Path::is_file)).unwrap_or(folder));
    match system::open_explorer(target.as_deref()) {
        Ok(process) => {
            let closed = unsafe { browser.Quit() };
            bring_to_front(process);
            closed
        }
        Err(_) => {
            let _ = unsafe { ShowWindow(window, SW_SHOW) };
            Ok(())
        }
    }
}

/// Nothing until the window has loaded. A window with several tabs is left alone, because closing it would close them all.
fn find(window: HWND) -> windows::core::Result<Option<(IWebBrowser2, IShellFolderViewDual, String)>> {
    unsafe {
        let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        let mut tabs = Vec::new();
        for i in 0..all.Count()? {
            let Ok(item) = all.Item(&VARIANT::from(i)) else { continue };
            let Ok(browser) = item.cast::<IWebBrowser2>() else { continue };
            if browser.HWND().is_ok_and(|h| h.0 == window.0 as isize) {
                tabs.push(browser);
            }
        }
        let [browser] = &tabs[..] else { return Ok(None) };
        if browser.Busy()?.as_bool() {
            return Ok(None);
        }
        let view: IShellFolderViewDual = browser.Document()?.cast()?;
        let path = view.Folder()?.cast::<Folder2>()?.Self_()?.Path()?.to_string();
        Ok(Some((browser.clone(), view, path)))
    }
}

/// The file or folder that is selected on the desktop or in the front window of Windows Explorer.
pub fn selected_in_front() -> Option<PathBuf> {
    unsafe {
        let front = GetForegroundWindow();
        let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let browser = if is_explorer(front) {
            let tab = FindWindowExW(Some(front), None, w!("ShellTabWindowClass"), None).ok();
            let in_front = |b: &IWebBrowser2| {
                let service: IServiceProvider = b.cast().ok()?;
                let shell: IShellBrowser = service.QueryService(&SID_STopLevelBrowser).ok()?;
                shell.GetWindow().ok()
            };
            let every = (0..all.Count().ok()?).filter_map(|i| all.Item(&VARIANT::from(i)).ok()?.cast::<IWebBrowser2>().ok());
            let mut here = every.filter(|b| b.HWND().is_ok_and(|h| h.0 == front.0 as isize));
            here.find(|b| tab.is_none() || in_front(b) == tab)?
        } else {
            let mut window = 0;
            all.FindWindowSW(&VARIANT::from(0), &VARIANT::default(), SWC_DESKTOP, &mut window, SWFO_NEEDDISPATCH).ok()?.cast().ok()?
        };
        selected(&browser.Document().ok()?.cast().ok()?, Path::exists)
    }
}

fn selected(view: &IShellFolderViewDual, wanted: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let started = Instant::now();
    while started.elapsed() < SELECTION {
        let file = unsafe { view.SelectedItems().and_then(|s| s.Item(&VARIANT::from(0))).and_then(|f| f.Path()) };
        if let Some(file) = file.ok().map(|f| PathBuf::from(f.to_string())).filter(|f| wanted(f)) {
            return Some(file);
        }
        std::thread::sleep(STEP);
    }
    None
}

/// Closing the other window can put a third one in front, so ours is raised once it is there.
fn bring_to_front(process: u32) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(3) {
        if let Some(window) = window_of(process) {
            may_open_in_front();
            let _ = unsafe { SetForegroundWindow(window) };
            return;
        }
        std::thread::sleep(STEP);
    }
}

fn window_of(process: u32) -> Option<HWND> {
    unsafe extern "system" fn check(window: HWND, wanted: LPARAM) -> BOOL {
        let wanted = unsafe { &mut *(wanted.0 as *mut (u32, Option<HWND>)) };
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        // The window library also has a helper window that counts as visible, but only the real one has a title.
        if owner == wanted.0 && unsafe { IsWindowVisible(window).as_bool() && GetWindowTextLengthW(window) > 0 } {
            wanted.1 = Some(window);
        }
        wanted.1.is_none().into()
    }
    let mut wanted = (process, None);
    // It reports an error when `check` stops it early.
    let _ = unsafe { EnumWindows(Some(check), LPARAM(&mut wanted as *mut _ as isize)) };
    wanted.1
}

fn may_open_in_front() {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(NO_KEY), dwFlags: flags, ..Default::default() } },
    };
    unsafe { SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32) };
    let started = Instant::now();
    let mut message = MSG::default();
    while started.elapsed() < Duration::from_millis(100) {
        if unsafe { PeekMessageW(&mut message, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }.as_bool() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_normal_folders_are_taken() {
        let folder = std::env::temp_dir();
        assert_eq!(place(&folder.to_string_lossy()), Place::Folder(folder));
        assert_eq!(place(&HOME.to_lowercase()), Place::Start);
        assert_eq!(place(THIS_PC), Place::Start);
        assert_eq!(place(RECYCLE_BIN), Place::Folder(BIN.into()));
        assert_eq!(place(""), Place::WindowsOnly);
    }
}
