use crate::shell::wide;
use crate::{config, handover, system};
use std::cell::Cell;
use std::ptr::{null, null_mut};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_WIN, RegisterHotKey, SendInput,
    UnregisterHotKey, VIRTUAL_KEY,
};
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WAIT_FAILED, WAIT_TIMEOUT, WPARAM};
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentThread, SetEvent, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_UP, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_HOTKEY,
};

const E: u32 = 0x45;
const LEFT_WIN: i32 = 0x5B;
const RIGHT_WIN: i32 = 0x5C;
const OTHERS: [i32; 3] = [0x10, 0x11, 0x12];
/// A key code that no keyboard has. Win+E is turned into Win and this key, registered as our hotkey, because
/// Windows lets only the program that got a hotkey bring a window to the front.
const NO_KEY: u16 = 0xE8;
const HOTKEY: i32 = 1;
const SPACE: u32 = 0x20;
const SPACE_HOTKEY: i32 = 3;
const SPACE_NO_KEY: u16 = 0x98;
/// On a Space that goes back to Windows because there was no file to show.
const OURS: usize = 0x534D;
/// Windows drops a listener that answers too late a few times, and does not say so. This is how often it is put back.
const RENEW: u32 = 20_000;
/// A space this soon after another key is part of a name that the user types to find a file.
const TYPING: u32 = 900;
/// Where Space means the selected file. Boxes for typing have other names.
const LISTS: [&str; 2] = ["SysListView32", "DirectUIHWND"];
const WINDOWS: [&str; 3] = ["CabinetWClass", "Progman", "WorkerW"];

thread_local! {
    static HELD: Cell<bool> = const { Cell::new(false) };
    static SPACE_HELD: Cell<Option<bool>> = const { Cell::new(None) };
    static MAIN_ON: Cell<bool> = const { Cell::new(false) };
    static SPACE_ON: Cell<bool> = const { Cell::new(false) };
    static LAST_KEY: Cell<u32> = const { Cell::new(0) };
}

#[derive(Debug, PartialEq)]
enum Act {
    Pass,
    Swallow,
    Open,
}

/// `held` is true from the moment Win+E opened our explorer until E comes up.
fn decide(held: &Cell<bool>, key: u32, up: bool, win: bool, others: bool) -> Act {
    if key != E {
        return Act::Pass;
    }
    match (up, held.get()) {
        (true, true) => {
            held.set(false);
            Act::Swallow
        }
        (false, true) => Act::Swallow,
        (false, false) if win && !others => {
            held.set(true);
            Act::Open
        }
        _ => Act::Pass,
    }
}

/// `held` is what happened when Space went down, until it comes up. Holding it can close the preview, and then a list is in front again.
fn decide_space(held: &Cell<Option<bool>>, up: bool, on_a_file_list: impl Fn() -> bool) -> Act {
    let ours = if up { held.take() } else { held.get() };
    match ours {
        Some(true) => Act::Swallow,
        None if !up => {
            let ours = on_a_file_list();
            held.set(Some(ours));
            if ours { Act::Open } else { Act::Pass }
        }
        _ => Act::Pass,
    }
}

fn class_of(window: HWND) -> String {
    let mut name = [0u16; 32];
    let len = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&name[..len])
}

fn on_a_file_list() -> bool {
    unsafe {
        let front = GetForegroundWindow();
        if !WINDOWS.contains(&&class_of(front)[..]) {
            return false;
        }
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..std::mem::zeroed() };
        GetGUIThreadInfo(GetWindowThreadProcessId(front, null_mut()), &mut info) != 0 && LISTS.contains(&&class_of(info.hwndFocus)[..])
    }
}

fn event() -> HANDLE {
    unsafe { CreateEventW(null(), 0, 0, wide("Local\\SearchMate.WinE").as_ptr()) }
}

/// Tells the listener, in this program or another one, that the setting has changed.
pub fn setting_changed() {
    unsafe { SetEvent(event()) };
}

/// New Windows 11 versions skip the registry setting for Win+E, so the key itself is caught while this program runs.
pub fn listen(changed_setting: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        // Windows waits for this thread at every key, also when other programs use the whole processor.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
        let changed = event();
        let mut hook: HHOOK = null_mut();
        loop {
            let main = system::is_main_explorer() && system::program().is_some();
            let space = config::load().space_preview;
            SPACE_ON.set(space);
            MAIN_ON.set(main);
            let on = main || space;
            unsafe {
                if main {
                    let _ = RegisterHotKey(None, HOTKEY, MOD_WIN, NO_KEY as u32);
                } else {
                    let _ = UnregisterHotKey(None, HOTKEY);
                }
                if on && hook.is_null() {
                    let _ = RegisterHotKey(None, SPACE_HOTKEY, HOT_KEY_MODIFIERS(0), SPACE_NO_KEY as u32);
                    hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_pressed), null_mut(), 0);
                } else if !on && !hook.is_null() {
                    UnhookWindowsHookEx(hook);
                    let _ = UnregisterHotKey(None, SPACE_HOTKEY);
                    hook = null_mut();
                }
            }
            loop {
                match unsafe { MsgWaitForMultipleObjects(1, &changed, 0, RENEW, QS_ALLINPUT) } {
                    0 => {
                        changed_setting();
                        break;
                    }
                    WAIT_FAILED => return,
                    WAIT_TIMEOUT => {
                        if !hook.is_null() {
                            let old = std::mem::replace(&mut hook, unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_pressed), null_mut(), 0) });
                            unsafe { UnhookWindowsHookEx(old) };
                        }
                    }
                    _ => run_messages(),
                }
            }
        }
    });
}

fn run_messages() {
    let mut message: MSG = unsafe { std::mem::zeroed() };
    while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
        match (message.message, message.wParam as i32) {
            (WM_HOTKEY, HOTKEY) => drop(system::open_explorer(None)),
            // Every key in Windows waits for this thread, and asking Windows Explorer can take a while.
            (WM_HOTKEY, SPACE_HOTKEY) => drop(std::thread::spawn(|| {
                crate::shell::init_thread();
                match handover::selected_in_front() {
                    Some(file) => drop(system::peek(&file)),
                    None => press(SPACE as u16, OURS),
                }
            })),
            _ => {}
        }
    }
}

unsafe extern "system" fn key_pressed(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        let down = |key: i32| unsafe { GetAsyncKeyState(key) } < 0;
        // Every key press in Windows passes through here, so all others leave at once.
        let up = info.flags & LLKHF_UP != 0;
        let held = || down(LEFT_WIN) || down(RIGHT_WIN) || OTHERS.iter().any(|&k| down(k));
        let act = match info.vkCode {
            _ if info.dwExtraInfo == OURS => Act::Pass,
            E if MAIN_ON.get() => HELD.with(|held| decide(held, E, up, down(LEFT_WIN) || down(RIGHT_WIN), OTHERS.iter().any(|&k| down(k)))),
            SPACE if SPACE_ON.get() => {
                let typing = info.time.wrapping_sub(LAST_KEY.get()) < TYPING;
                SPACE_HELD.with(|s| decide_space(s, up, || !typing && !held() && on_a_file_list()))
            }
            _ => Act::Pass,
        };
        // Letters, numbers, the number pad and signs.
        if matches!(info.vkCode, 0x30..=0x5A | 0x60..=0x6F | 0xBA..=0xE2) {
            LAST_KEY.set(info.time);
        }
        if act == Act::Open {
            press(if info.vkCode == SPACE { SPACE_NO_KEY } else { NO_KEY }, 0);
        }
        if act != Act::Pass {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

fn press(code: u16, mark: usize) {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(code), dwFlags: flags, dwExtraInfo: mark, ..Default::default() } },
    };
    unsafe { SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_is_taken_only_on_a_file_list() {
        let held = Cell::new(None);
        assert_eq!(decide_space(&held, false, || false), Act::Pass, "typing a space");
        assert_eq!(decide_space(&held, false, || true), Act::Pass, "the window closed while it is held");
        assert_eq!(decide_space(&held, true, || true), Act::Pass);
        assert_eq!(decide_space(&held, false, || true), Act::Open);
        assert_eq!(decide_space(&held, false, || true), Act::Swallow, "holding it opens one window");
        assert_eq!(decide_space(&held, true, || false), Act::Swallow);
        assert_eq!(decide_space(&held, false, || false), Act::Pass, "typing works again");
    }

    #[test]
    fn only_win_e_is_taken() {
        let held = Cell::new(false);
        assert_eq!(decide(&held, E, false, false, false), Act::Pass, "typing an e");
        assert_eq!(decide(&held, E, true, false, false), Act::Pass);
        assert_eq!(decide(&held, 0x44, false, true, false), Act::Pass, "Win+D");
        assert_eq!(decide(&held, E, false, true, true), Act::Pass, "Ctrl+Win+E");
        assert_eq!(decide(&held, E, false, true, false), Act::Open);
        assert_eq!(decide(&held, E, false, true, false), Act::Swallow, "holding it opens one window");
        assert_eq!(decide(&held, E, true, false, false), Act::Swallow);
        assert_eq!(decide(&held, E, false, false, false), Act::Pass, "typing works again");
    }
}
