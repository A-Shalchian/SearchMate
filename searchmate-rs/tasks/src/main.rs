#![windows_subsystem = "windows"]

mod list;
#[cfg(test)]
mod tests;

use list::{Ended, Row, Sampler, Sort};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TITLE: &str = "SearchMate Tasks";
const FIND: i32 = 1;
const LIST: i32 = 2;
const END: i32 = 3;
const PLACE: i32 = 4;
const EVERY_MS: u32 = 1000;
/// `SS_RIGHT | SS_CENTERIMAGE`, which the windows-sys crate does not have.
const RIGHT_AND_MIDDLE: u32 = 0x202;
/// Opens a second window, while the first one is still closing.
const AGAIN: &str = "--again";
const BACK: [u32; 2] = [0x00ffffff, 0x001e1c1c];
const INK: [u32; 2] = [0x00202020, 0x00ececec];
const FIELD: [u32; 2] = [0x00f3f3f3, 0x002c2a2a];

struct State {
    window: HWND,
    find: HWND,
    list: HWND,
    end: HWND,
    total: HWND,
    font: HFONT,
    back: HBRUSH,
    field: HBRUSH,
    dark: bool,
    sampler: Sampler,
    last: Vec<(list::Raw, f32)>,
    rows: Vec<Row>,
    sort: Sort,
    backwards: bool,
    icons: HashMap<String, i32>,
    /// What the list asks for is copied here, because it reads the text after the answer.
    text: Vec<u16>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn is_dark() -> bool {
    let (mut light, mut size) = (1u32, 4u32);
    let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let name = wide("AppsUseLightTheme");
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&raw mut light).cast(), &mut size) };
    light == 0
}

/// Windows has no public call for dark menus and scroll bars. This number is the one its own programs use.
fn allow_dark() {
    unsafe {
        let module = LoadLibraryExW(wide("uxtheme.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if let Some(set) = GetProcAddress(module, 135 as *const u8) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            set(1);
        }
    }
}

fn main() {
    unsafe {
        let class = wide("SearchMateTasks");
        let open = FindWindowW(class.as_ptr(), null());
        if !open.is_null() && std::env::args().nth(1).as_deref() != Some(AGAIN) {
            ShowWindow(open, SW_RESTORE);
            SetForegroundWindow(open);
            return;
        }
        allow_dark();
        let controls = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES };
        InitCommonControlsEx(&controls);
        let module = GetModuleHandleW(null());
        let info = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(module, 1 as *const u16),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&info);
        let title = wide(TITLE);
        let (x, y) = place_for_testing().unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        let window = CreateWindowExW(
            0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, x, y, 760, 640, null_mut(), null_mut(), module, null(),
        );
        if window.is_null() {
            return;
        }
        let px = |n: i32| n * GetDpiForWindow(window) as i32 / 96;
        SetWindowPos(window, null_mut(), 0, 0, px(620), px(560), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        ShowWindow(window, SW_SHOWNORMAL);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if !shortcut(&msg) && IsDialogMessageW(window, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// SEARCHMATE_AT=x,y opens the window at that spot, so testing can stay away from the main screen.
fn place_for_testing() -> Option<(i32, i32)> {
    let at = std::env::var("SEARCHMATE_AT").ok()?;
    let (x, y) = at.split_once(',')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

fn shortcut(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN {
        return false;
    }
    let Some((window, find, list)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.window, s.find, s.list))) else { return false };
    let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
    unsafe {
        match msg.wParam as u16 {
            VK_F if ctrl => {
                SetFocus(find);
                SendMessageW(find, EM_SETSEL, 0, -1);
            }
            VK_DELETE if msg.hwnd == list => end_selected(window),
            VK_DOWN if msg.hwnd == find => drop(SetFocus(list)),
            VK_ESCAPE if GetWindowTextLengthW(find) > 0 => drop(SetWindowTextW(find, [0].as_ptr())),
            _ => return false,
        }
    }
    true
}

fn create(window: HWND) {
    let dark = is_dark();
    unsafe {
        let module = GetModuleHandleW(null());
        let child = |class: &str, text: &str, style: u32, id: i32| {
            let (class, text) = (wide(class), wide(text));
            CreateWindowExW(0, class.as_ptr(), text.as_ptr(), WS_CHILD | WS_VISIBLE | style, 0, 0, 0, 0, window, id as isize as HMENU, module, null())
        };
        let find = child("EDIT", "", WS_TABSTOP | ES_AUTOHSCROLL as u32, FIND);
        SendMessageW(find, EM_SETCUEBANNER, 1, wide("Find a program").as_ptr() as LPARAM);
        let total = child("STATIC", "", RIGHT_AND_MIDDLE, 0);
        let style = LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS | LVS_SINGLESEL | LVS_SHAREIMAGELISTS;
        let list = child("SysListView32", "Programs", WS_TABSTOP | style, LIST);
        let end = child("BUTTON", "End program", WS_TABSTOP, END);
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM);
        for (i, name) in ["Name", "CPU", "Memory"].iter().enumerate() {
            let mut text = wide(name);
            let column = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_FMT,
                fmt: if i == 0 { LVCFMT_LEFT } else { LVCFMT_RIGHT },
                pszText: text.as_mut_ptr(),
                ..std::mem::zeroed()
            };
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &raw const column as LPARAM);
        }
        let mut info = SHFILEINFOW::default();
        let images = SHGetFileInfoW(wide(".exe").as_ptr(), 0x80, &mut info, size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES);
        SendMessageW(list, LVM_SETIMAGELIST, LVSIL_SMALL as WPARAM, images as LPARAM);
        SetWindowSubclass(list, Some(list_proc), 1, 0);
        STATE.set(Some(State {
            window,
            find,
            list,
            end,
            total,
            font: null_mut(),
            back: CreateSolidBrush(BACK[dark as usize]),
            field: CreateSolidBrush(FIELD[dark as usize]),
            dark,
            sampler: Sampler::default(),
            last: Vec::new(),
            rows: Vec::new(),
            sort: Sort::Memory,
            backwards: false,
            icons: HashMap::new(),
            text: Vec::new(),
        }));
        paint_colors();
        SetTimer(window, 1, EVERY_MS, None);
        SetFocus(find);
    }
    refresh(true);
}

fn paint_colors() {
    STATE.with_borrow(|s| {
        let Some(s) = s else { return };
        let on = s.dark as i32;
        unsafe {
            DwmSetWindowAttribute(s.window, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&raw const on).cast(), 4);
            for control in [s.list, s.end, s.find] {
                SetWindowTheme(control, wide(if s.dark { "DarkMode_Explorer" } else { "Explorer" }).as_ptr(), null());
            }
            let header = SendMessageW(s.list, LVM_GETHEADER, 0, 0) as HWND;
            SetWindowTheme(header, wide(if s.dark { "DarkMode_ItemsView" } else { "ItemsView" }).as_ptr(), null());
            let (back, ink) = (BACK[s.dark as usize] as LPARAM, INK[s.dark as usize] as LPARAM);
            SendMessageW(s.list, LVM_SETBKCOLOR, 0, back);
            SendMessageW(s.list, LVM_SETTEXTBKCOLOR, 0, back);
            SendMessageW(s.list, LVM_SETTEXTCOLOR, 0, ink);
        }
    });
}

/// The header asks its parent, the list, how to draw its words. Windows itself always takes black.
unsafe extern "system" fn list_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if message == WM_NOTIFY && (*(l as *const NMHDR)).code == NM_CUSTOMDRAW {
            let draw = &*(l as *const NMCUSTOMDRAW);
            if draw.dwDrawStage == CDDS_PREPAINT {
                return CDRF_NOTIFYITEMDRAW as LRESULT;
            }
            if draw.dwDrawStage == CDDS_ITEMPREPAINT {
                let dark = STATE.try_with(|s| s.try_borrow().is_ok_and(|s| s.as_ref().is_some_and(|s| s.dark))).unwrap_or(false);
                SetTextColor(draw.hdc, INK[dark as usize]);
                return CDRF_DODEFAULT as LRESULT;
            }
        }
        DefSubclassProc(hwnd, message, w, l)
    }
}

fn layout(window: HWND) {
    let Some((find, list, end, total, old)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.find, s.list, s.end, s.total, s.font))) else { return };
    unsafe {
        let mut r = RECT::default();
        GetClientRect(window, &mut r);
        let scale = GetDpiForWindow(window) as f32 / 96.0;
        let px = |n: i32| (n as f32 * scale).round() as i32;
        let font = CreateFontW(-px(14), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as _, 0, 0, CLEARTYPE_QUALITY as _, 0, wide("Segoe UI Variable Text").as_ptr());
        for control in [find, list, end, total] {
            SendMessageW(control, WM_SETFONT, font as WPARAM, 1);
        }
        DeleteObject(old);
        STATE.with_borrow_mut(|s| s.as_mut().unwrap().font = font);
        let (pad, line, w, h) = (px(12), px(28), r.right, r.bottom);
        MoveWindow(find, pad + px(6), pad + px(4), px(220), line - px(8), 1);
        MoveWindow(total, pad + px(240), pad, (w - px(240) - pad * 2).max(0), line, 1);
        MoveWindow(list, 0, pad * 2 + line, w, (h - pad * 4 - line * 2).max(0), 1);
        MoveWindow(end, w - pad - px(120), h - pad - line, px(120), line, 1);
        let bar = GetSystemMetrics(SM_CXVSCROLL);
        for (i, width) in [(w - px(210) - bar).max(px(120)), px(90), px(120)].into_iter().enumerate() {
            SendMessageW(list, LVM_SETCOLUMNWIDTH, i, width as LPARAM);
        }
        InvalidateRect(window, null(), 1);
    }
}

fn selected() -> Option<Row> {
    let list = STATE.with_borrow(|s| s.as_ref().map(|s| s.list))?;
    let i = unsafe { SendMessageW(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM) };
    STATE.with_borrow(|s| s.as_ref()?.rows.get(usize::try_from(i).ok()?).cloned())
}

/// The list calls back into this program while it changes, so nothing may be borrowed during `SendMessageW`.
fn refresh(sample: bool) {
    let before = selected();
    let Some((list, find, total)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.list, s.find, s.total))) else { return };
    let mut text = [0u16; 128];
    let len = unsafe { GetWindowTextW(find, text.as_mut_ptr(), text.len() as i32) } as usize;
    let words = String::from_utf16_lossy(&text[..len]);
    let (count, place, cpu) = STATE.with_borrow_mut(|s| {
        let s = s.as_mut().unwrap();
        if sample {
            s.last = s.sampler.sample();
        }
        s.rows = list::group(&s.last, words.trim());
        list::sort(&mut s.rows, s.sort, s.backwards);
        let place = before.as_ref().and_then(|b| s.rows.iter().position(|r| r.name == b.name));
        (s.rows.len(), place, s.last.iter().map(|r| r.1).sum::<f32>())
    });
    unsafe {
        SendMessageW(list, LVM_SETITEMCOUNT, count, (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM);
        let mut item: LVITEMW = std::mem::zeroed();
        item.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
        if before.is_some() {
            SendMessageW(list, LVM_SETITEMSTATE, usize::MAX, &raw const item as LPARAM);
        }
        if let Some(place) = place {
            item.state = LVIS_SELECTED | LVIS_FOCUSED;
            SendMessageW(list, LVM_SETITEMSTATE, place, &raw const item as LPARAM);
        }
        InvalidateRect(list, null(), 0);
        let (used, all) = list::memory();
        let text = format!("CPU {:.0}%     Memory {} of {}", cpu.min(100.0), list::size(used), list::size(all));
        SetWindowTextW(total, wide(&text).as_ptr());
    }
}

fn answer(info: &mut NMLVDISPINFOW) {
    STATE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        let Some(row) = s.rows.get(info.item.iItem as usize) else { return };
        if info.item.mask & LVIF_TEXT != 0 {
            s.text = wide(&match info.item.iSubItem {
                0 if row.pids.len() > 1 => format!("{} ({})", row.name, row.pids.len()),
                0 => row.name.clone(),
                1 if row.cpu < 0.05 => "0%".into(),
                1 => format!("{:.1}%", row.cpu),
                _ => list::size(row.memory),
            });
            info.item.pszText = s.text.as_mut_ptr();
        }
        if info.item.mask & LVIF_IMAGE != 0 {
            let pids = row.pids.clone();
            info.item.iImage = *s.icons.entry(row.name.clone()).or_insert_with(|| icon(&pids));
        }
    });
}

fn icon(pids: &[u32]) -> i32 {
    let path = pids.iter().find_map(|&p| list::path_of(p));
    let flags = SHGFI_SYSICONINDEX | SHGFI_SMALLICON | if path.is_none() { SHGFI_USEFILEATTRIBUTES } else { 0 };
    let mut info = SHFILEINFOW::default();
    unsafe { SHGetFileInfoW(wide(path.as_deref().unwrap_or(".exe")).as_ptr(), 0x80, &mut info, size_of::<SHFILEINFOW>() as u32, flags) };
    info.iIcon
}

fn say(window: HWND, text: &str, buttons: u32) -> i32 {
    unsafe { MessageBoxW(window, wide(text).as_ptr(), wide(TITLE).as_ptr(), buttons) }
}

fn end_selected(window: HWND) {
    let Some(row) = selected() else { return };
    if list::is_vital(&row) {
        say(window, &format!("{} is a part of Windows. The computer would stop working without it.", row.name), MB_ICONINFORMATION);
        return;
    }
    let parts = if row.pids.len() > 1 { format!(" and its {} parts", row.pids.len()) } else { String::new() };
    let question = format!("End {}{parts}? Work that is not saved in it is lost.", row.name);
    if say(window, &question, MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2) != IDOK {
        return;
    }
    match list::end(&row) {
        Ended::All => {}
        Ended::Failed => drop(say(window, &format!("Windows could not end {}.", row.name), MB_ICONWARNING)),
        Ended::NotAllowed => {
            let text = format!("Ending {} needs administrator rights. Open this window again with them?", row.name);
            if say(window, &text, MB_YESNO | MB_ICONINFORMATION) == IDYES && restart_as_admin() {
                unsafe { DestroyWindow(window) };
                return;
            }
        }
    }
    refresh(true);
}

fn restart_as_admin() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let (exe, verb) = (wide(&exe.to_string_lossy()), wide("runas"));
    unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), exe.as_ptr(), wide(AGAIN).as_ptr(), null(), SW_SHOWNORMAL) as isize > 32 }
}

fn menu(window: HWND) {
    if selected().is_none() {
        return;
    }
    unsafe {
        let mut at = POINT::default();
        GetCursorPos(&mut at);
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, END as usize, wide("End program\tDelete").as_ptr());
        AppendMenuW(menu, MF_STRING, PLACE as usize, wide("Show in folder").as_ptr());
        TrackPopupMenu(menu, TPM_RIGHTBUTTON, at.x, at.y, 0, window, null());
        DestroyMenu(menu);
    }
}

fn show_in_folder(window: HWND) {
    let Some(path) = selected().and_then(|r| r.pids.iter().find_map(|&p| list::path_of(p))) else {
        say(window, "Windows does not say where this program is.", MB_ICONINFORMATION);
        return;
    };
    let words = wide(&format!("/select,\"{path}\""));
    unsafe { ShellExecuteW(null_mut(), null(), wide("explorer.exe").as_ptr(), words.as_ptr(), null(), SW_SHOWNORMAL) };
}

fn sort_by(column: i32) {
    STATE.with_borrow_mut(|s| {
        let s = s.as_mut().unwrap();
        let by = [Sort::Name, Sort::Cpu, Sort::Memory][column.clamp(0, 2) as usize];
        s.backwards = s.sort == by && !s.backwards;
        s.sort = by;
    });
    refresh(false);
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_CREATE => create(hwnd),
            WM_SIZE | WM_DPICHANGED => {
                if message == WM_DPICHANGED {
                    let r = &*(l as *const RECT);
                    SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                layout(hwnd);
            }
            WM_TIMER => {
                if IsIconic(hwnd) == 0 {
                    refresh(true);
                }
            }
            WM_SETTINGCHANGE => {
                let dark = is_dark();
                let changed = STATE.with_borrow_mut(|s| {
                    let s = s.as_mut()?;
                    if s.dark == dark {
                        return None;
                    }
                    DeleteObject(s.back);
                    DeleteObject(s.field);
                    (s.dark, s.back, s.field) = (dark, CreateSolidBrush(BACK[dark as usize]), CreateSolidBrush(FIELD[dark as usize]));
                    Some(())
                });
                if changed.is_some() {
                    paint_colors();
                    InvalidateRect(hwnd, null(), 1);
                }
            }
            WM_COMMAND => match ((w & 0xffff) as i32, (w >> 16) as u32) {
                (FIND, EN_CHANGE) => refresh(false),
                (END, _) => end_selected(hwnd),
                (PLACE, _) => show_in_folder(hwnd),
                _ => {}
            },
            WM_NOTIFY => {
                let about = &*(l as *const NMHDR);
                if about.idFrom == LIST as usize {
                    match about.code {
                        LVN_GETDISPINFOW => answer(&mut *(l as *mut NMLVDISPINFOW)),
                        LVN_COLUMNCLICK => sort_by((*(l as *const NMLISTVIEW)).iSubItem),
                        NM_RCLICK => menu(hwnd),
                        _ => {}
                    }
                }
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let colors = STATE.with_borrow(|s| s.as_ref().map(|s| (s.dark, s.back, s.field)));
                if let Some((dark, back, field)) = colors {
                    let edit = message == WM_CTLCOLOREDIT;
                    SetTextColor(w as HDC, INK[dark as usize]);
                    SetBkColor(w as HDC, if edit { FIELD } else { BACK }[dark as usize]);
                    return if edit { field } else { back } as LRESULT;
                }
            }
            WM_ERASEBKGND => {
                if let Some((back, field)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.back, s.field))) {
                    let mut r = RECT::default();
                    GetClientRect(hwnd, &mut r);
                    FillRect(w as HDC, &r, back);
                    let px = |n: i32| n * GetDpiForWindow(hwnd) as i32 / 96;
                    let search = RECT { left: px(12), top: px(12), right: px(244), bottom: px(40) };
                    FillRect(w as HDC, &search, field);
                }
                return 1;
            }
            WM_GETMINMAXINFO => {
                (*(l as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 480, y: 320 };
            }
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, message, w, l),
        }
        0
    }
}
