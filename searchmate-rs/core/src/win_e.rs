use crate::shell::wide;
use crate::system;
use std::cell::Cell;
use std::ptr::{null, null_mut};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_WIN, RegisterHotKey, SendInput,
    UnregisterHotKey, VIRTUAL_KEY,
};
use windows_sys::Win32::Foundation::{HANDLE, LPARAM, LRESULT, WAIT_FAILED, WPARAM};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CallNextHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_UP, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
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

thread_local! {
    static HELD: Cell<bool> = const { Cell::new(false) };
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
        let changed = event();
        let mut hook: HHOOK = null_mut();
        loop {
            let on = system::is_main_explorer() && system::explorer_exe().is_some();
            unsafe {
                if on && hook.is_null() {
                    let _ = RegisterHotKey(None, HOTKEY, MOD_WIN, NO_KEY as u32);
                    hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_pressed), null_mut(), 0);
                } else if !on && !hook.is_null() {
                    UnhookWindowsHookEx(hook);
                    let _ = UnregisterHotKey(None, HOTKEY);
                    hook = null_mut();
                }
            }
            loop {
                match unsafe { MsgWaitForMultipleObjects(1, &changed, 0, INFINITE, QS_ALLINPUT) } {
                    0 => {
                        changed_setting();
                        break;
                    }
                    WAIT_FAILED => return,
                    _ => run_messages(),
                }
            }
        }
    });
}

fn run_messages() {
    let mut message: MSG = unsafe { std::mem::zeroed() };
    while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
        if message.message == WM_HOTKEY
            && let Some(exe) = system::explorer_exe()
            && let Ok(child) = std::process::Command::new(exe).spawn()
        {
            unsafe { AllowSetForegroundWindow(child.id()) };
        }
    }
}

unsafe extern "system" fn key_pressed(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        let down = |key: i32| unsafe { GetAsyncKeyState(key) } < 0;
        // Every key press in Windows passes through here, so anything but E leaves at once.
        let act = match info.vkCode {
            E => HELD.with(|held| decide(held, E, info.flags & LLKHF_UP != 0, down(LEFT_WIN) || down(RIGHT_WIN), OTHERS.iter().any(|&k| down(k)))),
            _ => Act::Pass,
        };
        if act == Act::Open {
            press_hotkey();
        }
        if act != Act::Pass {
            return 1;
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

fn press_hotkey() {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(NO_KEY), dwFlags: flags, ..Default::default() } },
    };
    unsafe { SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;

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
