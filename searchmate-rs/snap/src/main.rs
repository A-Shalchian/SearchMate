#![windows_subsystem = "windows"]

mod draw;
mod editor;
mod shot;
#[cfg(test)]
mod tests;

use draw::wide;
use editor::{Editor, Then};
use shot::Canvas;
use std::cell::{Cell, RefCell};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Ole::CF_DIB;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{FOLDERID_Screenshots, KF_FLAG_CREATE, SHGetKnownFolderPath};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "SearchMateSnap";

struct Open {
    editor: Editor,
    back: Canvas,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
    static HALF: Cell<Option<u16>> = const { Cell::new(None) };
}

fn main() {
    if !alone("Local\\SearchMateSnap") {
        unsafe { SetForegroundWindow(FindWindowW(wide(CLASS).as_ptr(), null())) };
    } else {
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if draw::start() {
            run();
        }
    }
}

fn alone(name: &str) -> bool {
    unsafe { !CreateMutexW(null(), 0, wide(name).as_ptr()).is_null() && GetLastError() != ERROR_ALREADY_EXISTS }
}

fn run() {
    let all = shot::desktop();
    let pressed = last_pressed();
    let targets = shot::targets(all);
    let (Some(shot), Some(back)) = (shot::take(all), Canvas::new(all.w, all.h)) else { return };
    let Some(mut editor) = Editor::new(shot, targets, (pressed.x - all.x, pressed.y - all.y), scale_at(mouse())) else { return };
    editor.all_monitors = takes_all_monitors();
    OPEN.set(Some(Open { editor, back }));
    unsafe {
        let class = wide(CLASS);
        let module = GetModuleHandleW(null());
        let info = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hCursor: LoadCursorW(null_mut(), IDC_CROSS),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&info);
        let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let hwnd = CreateWindowExW(
            style, class.as_ptr(), class.as_ptr(), WS_POPUP, all.x, all.y, all.w, all.h, null_mut(), null_mut(), module, null(),
        );
        if hwnd.is_null() {
            return;
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// The settings window of SearchMate writes this.
fn takes_all_monitors() -> bool {
    let (mut on, mut size) = (0u32, 4u32);
    let (key, name) = (wide("Software\\SearchMate"), wide("ScreenshotAllMonitors"));
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&raw mut on).cast(), &mut size) };
    read == 0 && on != 0
}

fn mouse() -> POINT {
    let mut at = POINT::default();
    unsafe { GetCursorPos(&mut at) };
    at
}

/// A click brings its window to the front, so the front window tells which monitor was clicked last.
/// The desktop is one window over all monitors, so there only the mouse can tell.
fn last_pressed() -> POINT {
    unsafe {
        let front = GetForegroundWindow();
        let mut r = RECT::default();
        if IsWindowVisible(front) == 0 || IsIconic(front) != 0 || shot::is_desktop(front) || GetWindowRect(front, &mut r) == 0 || r.right <= r.left {
            return mouse();
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
            return mouse();
        }
        POINT { x: info.rcMonitor.left, y: info.rcMonitor.top }
    }
}

fn scale_at(at: POINT) -> f32 {
    let (mut x, mut y) = (96, 96);
    unsafe {
        GetDpiForMonitor(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x as f32 / 96.0
}

fn act(hwnd: HWND, then: Then) {
    let result = || OPEN.with_borrow(|o| o.as_ref().and_then(|o| o.editor.result()));
    match then {
        Then::Nothing => {}
        Then::Redraw => unsafe {
            InvalidateRect(hwnd, null(), 0);
        },
        Then::Picked => {
            let all = shot::desktop();
            OPEN.with_borrow_mut(|o| {
                if let Some((e, a)) = o.as_mut().and_then(|o| o.editor.picked.map(|a| (&mut o.editor, a))) {
                    e.scale = scale_at(POINT { x: all.x + a.x + a.w / 2, y: all.y + a.y + a.h / 2 });
                }
            });
            if let Some(picture) = result() {
                copy(hwnd, &picture);
            }
            unsafe { InvalidateRect(hwnd, null(), 0) };
        }
        Then::Copy | Then::Save => {
            let Some(picture) = result() else { return };
            let saved = then == Then::Copy || new_file().is_some_and(|f| draw::save(&picture, &f));
            let copied = copy(hwnd, &picture);
            if if then == Then::Copy { copied } else { saved } {
                unsafe { DestroyWindow(hwnd) };
            } else {
                let text = wide(if then == Then::Copy { "Another program is using the clipboard. Try again." } else { "The picture could not be saved." });
                unsafe { MessageBoxW(hwnd, text.as_ptr(), wide("SearchMate Snap").as_ptr(), MB_ICONWARNING) };
            }
        }
        Then::Close => unsafe {
            DestroyWindow(hwnd);
        },
    }
}

fn new_file() -> Option<PathBuf> {
    let folder = unsafe {
        let mut found = null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_CREATE as u32, null_mut(), &mut found) != 0 {
            return None;
        }
        let len = (0..).take_while(|&i| *found.add(i) != 0).count();
        let path = PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(found, len)));
        CoTaskMemFree(found.cast());
        path
    };
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) };
    let name = format!("Screenshot {}-{:02}-{:02} {:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    (1..100).map(|n| folder.join(if n == 1 { format!("{name}.png") } else { format!("{name} ({n}).png") })).find(|p| !p.exists())
}

/// The clipboard wants the rows from the bottom up.
fn as_dib(picture: &Canvas) -> Vec<u8> {
    let (w, h) = (picture.w as usize, picture.h as usize);
    let mut out = Vec::with_capacity(40 + w * h * 4);
    for n in [40, w as u32, h as u32, 1 | 32 << 16, BI_RGB, (w * h * 4) as u32, 0, 0, 0, 0] {
        out.extend(n.to_le_bytes());
    }
    for row in picture.pixels().chunks_exact(w).rev() {
        out.extend(row.iter().flat_map(|p| p.to_le_bytes()));
    }
    out
}

fn copy(hwnd: HWND, picture: &Canvas) -> bool {
    let data = as_dib(picture);
    unsafe {
        if !(0..20).any(|_| OpenClipboard(hwnd) != 0 || { std::thread::sleep(std::time::Duration::from_millis(10)); false }) {
            return false;
        }
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, data.len());
        let to = GlobalLock(memory);
        let ok = !to.is_null() && {
            std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast(), data.len());
            GlobalUnlock(memory);
            !SetClipboardData(CF_DIB as u32, memory).is_null()
        };
        if !ok {
            GlobalFree(memory);
        }
        CloseClipboard();
        ok
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let at = (l as i16 as i32, (l >> 16) as i16 as i32);
    let edit = |f: &mut dyn FnMut(&mut Editor) -> Then| {
        let then = OPEN.with_borrow_mut(|o| o.as_mut().map_or(Then::Nothing, |o| f(&mut o.editor)));
        act(hwnd, then);
        0
    };
    unsafe {
        match message {
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                edit(&mut |e| e.press(at))
            }
            WM_MOUSEMOVE => edit(&mut |e| e.moved(at)),
            WM_LBUTTONUP => {
                ReleaseCapture();
                edit(&mut |e| e.release(at))
            }
            WM_RBUTTONUP => edit(&mut |_| Then::Close),
            WM_CHAR => {
                // An emoji comes in two halves.
                let first = HALF.take();
                let units = first.into_iter().chain([w as u16]);
                match char::decode_utf16(units).last() {
                    Some(Ok(c)) => edit(&mut |e| e.typed(c)),
                    _ => {
                        HALF.set(Some(w as u16));
                        0
                    }
                }
            }
            WM_ACTIVATE => {
                let active = w & 0xFFFF != WA_INACTIVE as usize;
                let drawn = OPEN.with_borrow(|o| o.as_ref().is_some_and(|o| !o.editor.shapes.is_empty()));
                // Our own message is in front of it when it belongs to this window.
                if active || GetWindow(l as HWND, GW_OWNER) != hwnd {
                    if active || drawn {
                        let place = if active { HWND_TOPMOST } else { HWND_NOTOPMOST };
                        SetWindowPos(hwnd, place, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    } else {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                }
                DefWindowProcW(hwnd, message, w, l)
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                OPEN.with_borrow(|o| {
                    if let Some(o) = o {
                        o.editor.paint(o.back.dc);
                        o.back.copy(o.back.all(), dc, 0, 0);
                    }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, message, w, l),
        }
    }
}
