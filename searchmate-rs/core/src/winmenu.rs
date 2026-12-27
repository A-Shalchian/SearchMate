//! The full Windows right-click menu. It loads add-ons from other programs, so it runs in a
//! separate short-lived process: a faulty add-on can't take the explorer down with it.

use crate::shell::wide;
use crate::working::Working;
use std::cell::RefCell;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleFlushClipboard, OleInitialize};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, CMF_NORMAL, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, IContextMenu, IContextMenu3,
    SHCreateThreadRef, SHSetInstanceExplorer,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    EnumWindows, GetClassNameW, GetCursorPos, GetWindowThreadProcessId, HMENU, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
    SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage,
    WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{BOOL, IUnknown, Interface, PCSTR, PCWSTR, Result, w};

pub const ARG: &str = "--windows-menu";
const FIRST: u32 = 1;
const LAST: u32 = 0x7FFF;

thread_local! {
    static MENU: RefCell<Option<IContextMenu3>> = const { RefCell::new(None) };
}

/// Opens the menu for these files at the mouse pointer.
pub fn open(paths: &[PathBuf]) -> std::io::Result<()> {
    let mut at = POINT::default();
    let _ = unsafe { GetCursorPos(&mut at) };
    let mut child = Command::new(std::env::current_exe()?)
        .args([ARG, &at.x.to_string(), &at.y.to_string()])
        .stdin(Stdio::piped())
        .spawn()?;
    let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    if let Some(mut input) = child.stdin.take() {
        for path in paths {
            writeln!(input, "{}", path.display())?;
        }
    }
    Ok(())
}

/// Runs in the separate process.
pub fn serve(x: i32, y: i32, is_dark: bool) {
    let paths: Vec<PathBuf> = std::io::stdin().lock().lines().map_while(|l| l.ok()).map(PathBuf::from).collect();
    if !paths.is_empty() {
        let _ = unsafe { show(&paths, x, y, is_dark) };
    }
}

pub(crate) fn context_menu(paths: &[PathBuf]) -> Result<(IContextMenu, HMENU)> {
    let menu: IContextMenu =
        crate::dragdrop::shell_items(paths, |items| unsafe { items.BindToHandler(None, &BHID_SFUIObject) })?;
    unsafe {
        let popup = CreatePopupMenu()?;
        menu.QueryContextMenu(popup, 0, FIRST, LAST, CMF_NORMAL).ok()?;
        Ok((menu, popup))
    }
}

unsafe fn show(paths: &[PathBuf], x: i32, y: i32, is_dark: bool) -> Result<()> {
    unsafe {
        OleInitialize(None)?;
        crate::glass::menus(is_dark);
        // Properties windows and similar keep a reference to the process while they are open.
        let mut users = 0i32;
        let mut keep: Option<IUnknown> = None;
        SHCreateThreadRef(&mut users, &mut keep)?;
        SHSetInstanceExplorer(keep.as_ref());

        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: w!("SearchMateWindowsMenu"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW, class.lpszClassName, w!(""), WS_POPUP, x, y, 0, 0, None, None, Some(class.hInstance), None,
        )?;
        let (menu, popup) = context_menu(paths)?;
        MENU.set(menu.cast().ok());
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenuEx(popup, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, window, None);
        let mut working = None;
        if chosen.0 > 0 {
            working = Some(Working::start());
            invoke(&menu, chosen.0 as usize - FIRST as usize, paths, window, x, y)?;
        }
        MENU.set(None);
        let _ = DestroyMenu(popup);
        drop(menu);
        let _ = OleFlushClipboard();
        SHSetInstanceExplorer(None::<&IUnknown>);
        drop(keep);
        wait_for_windows(&users, working);
    }
    Ok(())
}

unsafe fn invoke(menu: &IContextMenu, id: usize, paths: &[PathBuf], window: HWND, x: i32, y: i32) -> Result<()> {
    const UNICODE: u32 = 0x4000;
    const HAS_POINT: u32 = 0x2000_0000;
    const NO_ASYNC: u32 = 0x100;
    let folder = paths[0].parent().map(|p| wide(&p.to_string_lossy()));
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: UNICODE | HAS_POINT | NO_ASYNC,
        hwnd: window,
        lpVerb: PCSTR(id as *const u8),
        lpVerbW: PCWSTR(id as *const u16),
        lpDirectoryW: PCWSTR(folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: POINT { x, y },
        ..Default::default()
    };
    unsafe { menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(message, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        let menu = MENU.with_borrow(|m| m.clone());
        let mut result = LRESULT(0);
        if menu.is_some_and(|m| unsafe { m.HandleMenuMsg2(message, w, l, Some(&mut result)) }.is_ok()) {
            return result;
        }
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// How many windows of this process can be seen, and whether one of them shows Windows copying files.
#[derive(Default)]
struct Open {
    all: u32,
    copying: bool,
}

/// Windows copies on another thread and goes on after the menu command has returned.
unsafe fn wait_for_windows(users: &i32, mut working: Option<Working>) {
    const GRACE: Duration = Duration::from_millis(1500);
    let mut quiet_since = Instant::now();
    let mut copied_at = Instant::now();
    while quiet_since.elapsed() < GRACE {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let mut open = Open::default();
            let _ = EnumWindows(Some(count_visible), LPARAM(&mut open as *mut Open as isize));
            let used = std::ptr::read_volatile(users) > 0;
            if open.all > 0 || used {
                quiet_since = Instant::now();
            }
            // A properties window can stay open for hours, and an update should not wait for that.
            if open.copying || (used && open.all == 0) {
                copied_at = Instant::now();
                working.get_or_insert_with(Working::start);
            } else if copied_at.elapsed() >= GRACE {
                working = None;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

unsafe extern "system" fn count_visible(window: HWND, count: LPARAM) -> BOOL {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == GetCurrentProcessId() && IsWindowVisible(window).as_bool() {
            let open = &mut *(count.0 as *mut Open);
            open.all += 1;
            let mut class = [0u16; 32];
            let length = GetClassNameW(window, &mut class) as usize;
            open.copying |= String::from_utf16_lossy(&class[..length]) == "OperationStatusWindow";
        }
    }
    true.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::GetMenuItemCount;

    #[test]
    fn windows_fills_the_menu() {
        unsafe { OleInitialize(None).unwrap() };
        let (_menu, popup) = context_menu(&["C:\\Windows\\win.ini".into()]).unwrap();
        let count = unsafe { GetMenuItemCount(Some(popup)) };
        assert!(count > 5, "only {count} items");
        let _ = unsafe { DestroyMenu(popup) };
    }
}
