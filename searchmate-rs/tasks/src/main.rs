#![windows_subsystem = "windows"]

mod computer;
mod hardware;
mod limits;
mod list;
mod program;
mod takeover;
#[cfg(test)]
mod tests;

use computer::Computer;
use hardware::Hardware;
use list::{Ended, Row, Sampler, Sort};
use program::{About, Line};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Sender, channel};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TITLE: &str = "SearchMate Tasks";
const FIND: i32 = 1;
const LIST: i32 = 2;
const END: i32 = 3;
const PLACE: i32 = 4;
const FACTS: i32 = 5;
const COMPUTER: i32 = 6;
const COPY: i32 = 7;
const TASKS: i32 = 8;
const PARTS: i32 = 9;
const ONLINE: i32 = 10;
const COPY_ALL: i32 = 11;
const EVERY_MS: u32 = 1000;
/// `SS_RIGHT | SS_CENTERIMAGE`, which the windows-sys crate does not have.
const RIGHT_AND_MIDDLE: u32 = 0x202;
/// Another program was chosen. The list tells it before it has changed the choice itself, so the panel follows a moment later.
const CHOSEN: u32 = WM_APP;
/// Another start of this program asks the open window to come forward. The answer is 1.
const COME: u32 = WM_APP + 1;
/// A picture is ready: `w` is its number, `l` a `String` in a box with the name of the program.
const PICTURE: u32 = WM_APP + 2;
/// `l` is an `About` in a box.
const KNOWN: u32 = WM_APP + 3;
/// `l` is a `Hardware` in a box.
const HARDWARE: u32 = WM_APP + 4;
/// Opens a second window, while the first one is still closing.
const AGAIN: &str = "--again";
const BACK: [u32; 2] = [0x00ffffff, 0x001e1c1c];
const INK: [u32; 2] = [0x00202020, 0x00ececec];
const FIELD: [u32; 2] = [0x00f3f3f3, 0x002c2a2a];

struct State {
    window: HWND,
    /// What had the keyboard before another window came to the front.
    focused: HWND,
    find: HWND,
    list: HWND,
    end: HWND,
    total: HWND,
    facts: HWND,
    computer: HWND,
    tabs: [HWND; 2],
    online: HWND,
    /// The tab with the parts of the computer is open.
    on_parts: bool,
    hardware: Option<Hardware>,
    font: HFONT,
    bold: HFONT,
    back: HBRUSH,
    field: HBRUSH,
    dark: bool,
    sampler: Sampler,
    last: Vec<(list::Raw, f32)>,
    rows: Vec<Row>,
    sort: Sort,
    backwards: bool,
    icons: HashMap<String, i32>,
    /// What programs have before their own picture is there.
    plain: i32,
    pictures: Sender<(String, Vec<u32>)>,
    about: Option<About>,
    parts: Computer,
    /// The lines of the panel, with long ones cut to its width.
    lines: Vec<Line>,
    whole: Vec<Line>,
    /// Which one of `whole` each of `lines` is a part of.
    origins: Vec<usize>,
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
    let arg = std::env::args().nth(1);
    if let Some(code) = takeover::ran(arg.as_deref()) {
        std::process::exit(code);
    }
    if takeover::started_newest() {
        return;
    }
    unsafe {
        let class = wide("SearchMateTasks");
        let open = FindWindowW(class.as_ptr(), null());
        if !open.is_null() && arg.as_deref() != Some(AGAIN) && came_forward(open) {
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
        let mut now = RECT::default();
        GetWindowRect(window, &mut now);
        let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut screen);
        let [x, y, wide, tall] = fit([now.left, now.top, px(1020), px(700)], screen.rcWork);
        SetWindowPos(window, null_mut(), x, y, wide, tall, SWP_NOZORDER | SWP_NOACTIVATE);
        ChangeWindowMessageFilterEx(window, COME, MSGFLT_ALLOW, null_mut());
        ShowWindow(window, SW_SHOWNORMAL);
        computer::watch();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if !shortcut(&msg) && IsDialogMessageW(window, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// The window restores itself, because Windows does not let us do that when it has administrator rights and we don't.
/// False when it does not answer.
unsafe fn came_forward(open: HWND) -> bool {
    const LONGEST_MS: u32 = 1000;
    let (mut process, mut answer) = (0, 0);
    unsafe {
        GetWindowThreadProcessId(open, &mut process);
        AllowSetForegroundWindow(process);
        SendMessageTimeoutW(open, COME, 0, 0, SMTO_ABORTIFHUNG, LONGEST_MS, &mut answer) != 0 && answer == 1
    }
}

/// Moves and shrinks a window until all of it is on the screen.
fn fit([x, y, wide, tall]: [i32; 4], screen: RECT) -> [i32; 4] {
    let (wide, tall) = (wide.min(screen.right - screen.left), tall.min(screen.bottom - screen.top));
    [x.min(screen.right - wide).max(screen.left), y.min(screen.bottom - tall).max(screen.top), wide, tall]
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
    let Some((window, find, list, facts, on_parts)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.window, s.find, s.list, s.facts, s.on_parts))) else { return false };
    let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
    unsafe {
        match msg.wParam as u16 {
            VK_TAB if ctrl => open_tab(!on_parts),
            VK_ESCAPE if on_parts => open_tab(false),
            VK_F if ctrl => {
                open_tab(false);
                SetFocus(find);
                SendMessageW(find, EM_SETSEL, 0, -1);
            }
            VK_DELETE if msg.hwnd == list => end_selected(window),
            VK_C if ctrl && msg.hwnd == facts => copy_facts(window, false),
            VK_DOWN if msg.hwnd == find => drop(SetFocus(list)),
            VK_ESCAPE if GetWindowTextLengthW(find) > 0 => drop(SetWindowTextW(find, [0].as_ptr())),
            VK_ESCAPE if selected().is_some() => show_computer(),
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
        let tab = |text, style, id| child("BUTTON", text, style | (BS_AUTORADIOBUTTON | BS_PUSHLIKE) as u32, id);
        let tabs = [tab("Programs", WS_TABSTOP | WS_GROUP, TASKS), tab("My computer", 0, PARTS)];
        SendMessageW(tabs[0], BM_SETCHECK, BST_CHECKED as WPARAM, 0);
        let find = child("EDIT", "", WS_GROUP | WS_TABSTOP | ES_AUTOHSCROLL as u32, FIND);
        SendMessageW(find, EM_SETCUEBANNER, 1, wide("Find a program").as_ptr() as LPARAM);
        let total = child("STATIC", "", RIGHT_AND_MIDDLE, 0);
        let style = LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS | LVS_SINGLESEL | LVS_SHAREIMAGELISTS;
        let list = child("SysListView32", "Programs", WS_TABSTOP | style, LIST);
        let facts = child("SysListView32", "Details", WS_TABSTOP | LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS | LVS_NOCOLUMNHEADER, FACTS);
        let computer = child("BUTTON", "Show this computer", WS_TABSTOP, COMPUTER);
        let end = child("BUTTON", "End program", WS_TABSTOP, END);
        let online = child("BUTTON", "Look up online", WS_TABSTOP, ONLINE);
        for (list, names) in [(list, &["Name", "CPU", "Memory", "Graphics", "Read and write"][..]), (facts, &["", ""])] {
            SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as LPARAM);
            for (i, name) in names.iter().enumerate() {
                let mut text = wide(name);
                let column = LVCOLUMNW {
                    mask: LVCF_TEXT | LVCF_FMT,
                    fmt: if i == 0 || list == facts { LVCFMT_LEFT } else { LVCFMT_RIGHT },
                    pszText: text.as_mut_ptr(),
                    ..std::mem::zeroed()
                };
                SendMessageW(list, LVM_INSERTCOLUMNW, i, &raw const column as LPARAM);
            }
        }
        let mut info = SHFILEINFOW::default();
        let images = SHGetFileInfoW(wide(".exe").as_ptr(), 0x80, &mut info, size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_SMALLICON | SHGFI_USEFILEATTRIBUTES);
        SendMessageW(list, LVM_SETIMAGELIST, LVSIL_SMALL as WPARAM, images as LPARAM);
        SetWindowSubclass(list, Some(list_proc), 1, 0);
        STATE.set(Some(State {
            window,
            focused: find,
            find,
            list,
            end,
            total,
            facts,
            computer,
            tabs,
            online,
            on_parts: false,
            hardware: None,
            font: null_mut(),
            bold: null_mut(),
            back: CreateSolidBrush(BACK[dark as usize]),
            field: CreateSolidBrush(FIELD[dark as usize]),
            dark,
            sampler: Sampler::default(),
            last: Vec::new(),
            rows: Vec::new(),
            sort: Sort::Memory,
            backwards: false,
            icons: HashMap::new(),
            plain: info.iIcon,
            pictures: draw_pictures(window as isize),
            about: None,
            parts: Computer::default(),
            lines: Vec::new(),
            whole: Vec::new(),
            origins: Vec::new(),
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
            for control in [s.list, s.facts, s.computer, s.end, s.find, s.online, s.tabs[0], s.tabs[1]] {
                SetWindowTheme(control, wide(if s.dark { "DarkMode_Explorer" } else { "Explorer" }).as_ptr(), null());
            }
            let header = SendMessageW(s.list, LVM_GETHEADER, 0, 0) as HWND;
            SetWindowTheme(header, wide(if s.dark { "DarkMode_ItemsView" } else { "ItemsView" }).as_ptr(), null());
            let (back, ink) = (BACK[s.dark as usize] as LPARAM, INK[s.dark as usize] as LPARAM);
            for list in [s.list, s.facts] {
                SendMessageW(list, LVM_SETBKCOLOR, 0, back);
                SendMessageW(list, LVM_SETTEXTBKCOLOR, 0, back);
                SendMessageW(list, LVM_SETTEXTCOLOR, 0, ink);
            }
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
    let Some((find, list, end, total, facts, computer, online, tabs, on_parts, old)) = STATE.with_borrow(|s| {
        s.as_ref().map(|s| (s.find, s.list, s.end, s.total, s.facts, s.computer, s.online, s.tabs, s.on_parts, [s.font, s.bold]))
    }) else { return };
    unsafe {
        let mut r = RECT::default();
        GetClientRect(window, &mut r);
        let scale = GetDpiForWindow(window) as f32 / 96.0;
        let px = |n: i32| (n as f32 * scale).round() as i32;
        let font = |weight| CreateFontW(-px(14), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as _, 0, 0, CLEARTYPE_QUALITY as _, 0, wide("Segoe UI Variable Text").as_ptr());
        let (font, bold) = (font(400), font(700));
        for control in [find, list, end, total, facts, computer, online, tabs[0], tabs[1]] {
            SendMessageW(control, WM_SETFONT, font as WPARAM, 1);
        }
        for old in old {
            DeleteObject(old);
        }
        STATE.with_borrow_mut(|s| {
            let s = s.as_mut().unwrap();
            (s.font, s.bold) = (font, bold);
        });
        let (pad, line, w, h) = (px(12), px(28), r.right, r.bottom);
        for (i, tab) in tabs.into_iter().enumerate() {
            MoveWindow(tab, pad + px(124) * i as i32, pad, px(120), line, 1);
        }
        for control in [find, total, list, computer, end] {
            ShowWindow(control, if on_parts { SW_HIDE } else { SW_SHOWNA });
        }
        ShowWindow(online, if on_parts { SW_SHOWNA } else { SW_HIDE });
        let second = pad * 2 + line;
        MoveWindow(find, pad + px(6), second + px(4), px(220), line - px(8), 1);
        MoveWindow(total, pad + px(240), second, (w - px(240) - pad * 2).max(0), line, 1);
        let panel = match w {
            _ if on_parts => w,
            _ if w > px(800) => (w * 2 / 5).min(px(480)),
            _ => 0,
        };
        let top = if on_parts { second } else { second + pad + line };
        let (tall, left) = ((h - top - pad * 2 - line).max(0), w - panel);
        MoveWindow(list, 0, top, left, tall, 1);
        MoveWindow(facts, left + pad, top, (panel - pad).max(0), tall, 1);
        ShowWindow(facts, if panel > 0 { SW_SHOWNA } else { SW_HIDE });
        MoveWindow(computer, w - pad * 2 - px(280), h - pad - line, px(160), line, 1);
        MoveWindow(online, w - pad - px(140), h - pad - line, px(140), line, 1);
        MoveWindow(end, w - pad - px(120), h - pad - line, px(120), line, 1);
        let bar = GetSystemMetricsForDpi(SM_CXVSCROLL, GetDpiForWindow(window));
        for (i, width) in [(left - px(70) - px(90) - px(80) - px(120) - bar).max(px(120)), px(70), px(90), px(80), px(120)].into_iter().enumerate() {
            SendMessageW(list, LVM_SETCOLUMNWIDTH, i, width as LPARAM);
        }
        for (i, width) in [px(150), (panel - pad - px(150) - bar).max(0)].into_iter().enumerate() {
            SendMessageW(facts, LVM_SETCOLUMNWIDTH, i, width as LPARAM);
        }
        InvalidateRect(window, null(), 1);
    }
    show_facts();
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
            let live = computer::live();
            for (raw, _) in &mut s.last {
                raw.gpu = live.gpu_of.get(&raw.pid).copied().unwrap_or(0.0);
            }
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
    show_facts();
}

fn open_tab(on_parts: bool) {
    let Some((window, tabs, before, is_known, next)) = STATE.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        let before = std::mem::replace(&mut s.on_parts, on_parts);
        Some((s.window, s.tabs, before, s.hardware.is_some(), if on_parts { s.facts } else { s.list }))
    }) else { return };
    if before == on_parts {
        return;
    }
    unsafe {
        for (i, tab) in tabs.into_iter().enumerate() {
            let chosen = (i == 1) == on_parts;
            SendMessageW(tab, BM_SETCHECK, if chosen { BST_CHECKED } else { BST_UNCHECKED } as WPARAM, 0);
            let style = GetWindowLongW(tab, GWL_STYLE) & !(WS_TABSTOP as i32);
            SetWindowLongW(tab, GWL_STYLE, style | if chosen { WS_TABSTOP as i32 } else { 0 });
        }
        if on_parts && !is_known {
            let window = window as isize;
            std::thread::spawn(move || tell(window, HARDWARE, 0, Hardware::read()));
        }
        layout(window);
        if !tabs.contains(&GetFocus()) {
            SetFocus(next);
        }
    }
    if !on_parts {
        refresh(true);
    }
}

/// Opens the search page with the name of this computer, for what its main board does not say.
fn look_up_online() {
    let Some(words) = STATE.with_borrow(|s| s.as_ref()?.hardware.as_ref().map(|h| h.search.clone())) else { return };
    let address = wide(&format!("https://www.google.com/search?q={}", hardware::for_address(&words)));
    unsafe { ShellExecuteW(null_mut(), null(), address.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

/// Fills the panel with what is known about the selected program, or else about the computer.
fn show_facts() {
    let on_parts = STATE.with_borrow(|s| s.as_ref().is_some_and(|s| s.on_parts));
    let row = selected().filter(|_| !on_parts);
    let Some((facts, computer, end, font, list)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.facts, s.computer, s.end, s.font, s.list))) else { return };
    unsafe {
        for button in [computer, end] {
            if !on_parts && IsWindowEnabled(button) != row.is_some() as i32 {
                if GetFocus() == button {
                    SetFocus(list);
                }
                EnableWindow(button, row.is_some() as i32);
            }
        }
        if IsWindowVisible(facts) == 0 {
            return;
        }
        let width = SendMessageW(facts, LVM_GETCOLUMNWIDTH, 1, 0) as i32 - 14 * GetDpiForWindow(facts) as i32 / 96;
        let (count, other) = STATE.with_borrow_mut(|s| {
            let s = s.as_mut().unwrap();
            let live = computer::live();
            let main = row.as_ref().and_then(|row| program::main_process(row, &s.last));
            let title = s.whole.first().cloned();
            s.whole = match (&row, main) {
                _ if on_parts => s.hardware.as_ref().map_or_else(|| vec![program::line("Reading the parts...", "")], |h| h.lines.clone()),
                (Some(row), Some(main)) => {
                    let about = match s.about.take() {
                        Some(about) if about.process == (main.pid, main.started) => about,
                        _ => {
                            let (window, row, main, all) = (s.window as isize, row.clone(), main.clone(), s.last.clone());
                            let waiting = About::waiting(&row, &main);
                            std::thread::spawn(move || tell(window, KNOWN, 0, About::read(&row, &main, &all)));
                            waiting
                        }
                    };
                    let lines = about.lines(row, main, &s.last, &live.gpu_memory_of);
                    s.about = Some(about);
                    lines
                }
                _ => s.parts.lines(s.last.iter().map(|r| r.1).sum(), &live),
            };
            let dc = GetDC(facts);
            let old = SelectObject(dc, font);
            let parts = s.whole.iter().enumerate().flat_map(|(i, line)| fold(dc, line, width).into_iter().map(move |part| (i, part)));
            (s.origins, s.lines) = parts.unzip();
            SelectObject(dc, old);
            ReleaseDC(facts, dc);
            (s.lines.len(), s.whole.first() != title.as_ref())
        });
        SendMessageW(facts, LVM_SETITEMCOUNT, count, (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as LPARAM);
        if other {
            let mut item: LVITEMW = std::mem::zeroed();
            item.stateMask = LVIS_SELECTED | LVIS_FOCUSED;
            SendMessageW(facts, LVM_SETITEMSTATE, usize::MAX, &raw const item as LPARAM);
            SendMessageW(facts, LVM_ENSUREVISIBLE, 0, 0);
        }
        InvalidateRect(facts, null(), 0);
    }
}

/// Cuts a long value into lines that fit, at a space or a backslash where there is one.
fn fold(dc: HDC, (label, value): &Line, width: i32) -> Vec<Line> {
    let mut rest = &wide(value)[..];
    rest = &rest[..rest.len() - 1];
    let mut lines = Vec::new();
    loop {
        let (mut fits, mut size) = (0, SIZE::default());
        unsafe { GetTextExtentExPointW(dc, rest.as_ptr(), rest.len() as i32, width, &mut fits, null_mut(), &mut size) };
        let mut cut = (fits as usize).max(1);
        if cut >= rest.len() {
            cut = rest.len();
        } else if let Some(gap) = rest[..cut].iter().rposition(|c| [b' ' as u16, b'\\' as u16].contains(c)).filter(|&gap| gap > cut / 3) {
            cut = gap + 1;
        }
        lines.push((if lines.is_empty() { label.clone() } else { String::new() }, String::from_utf16_lossy(&rest[..cut])));
        rest = &rest[cut..];
        if rest.is_empty() {
            return lines;
        }
    }
}

fn show_computer() {
    let Some(list) = STATE.with_borrow(|s| s.as_ref().map(|s| s.list)) else { return };
    unsafe {
        let mut item: LVITEMW = std::mem::zeroed();
        item.stateMask = LVIS_SELECTED;
        SendMessageW(list, LVM_SETITEMSTATE, usize::MAX, &raw const item as LPARAM);
        SetFocus(list);
    }
    show_facts();
}

/// The places in `whole` of what is selected in the panel.
fn chosen_facts() -> Vec<usize> {
    let Some(facts) = STATE.with_borrow(|s| s.as_ref().map(|s| s.facts)) else { return Vec::new() };
    let next = |after: isize| unsafe { SendMessageW(facts, LVM_GETNEXTITEM, after as usize, LVNI_SELECTED as LPARAM) };
    let rows: Vec<isize> = std::iter::successors(Some(next(-1)), |&row| Some(next(row))).take_while(|&row| row >= 0).collect();
    STATE.with_borrow(|s| {
        let mut chosen: Vec<usize> = s.iter().flat_map(|s| rows.iter().filter_map(|&row| s.origins.get(row as usize).copied())).collect();
        chosen.dedup();
        chosen
    })
}

fn copy_facts(window: HWND, all: bool) {
    let chosen = chosen_facts();
    let text = STATE.with_borrow(|s| s.as_ref().map(|s| if all { program::all_as_text(&s.whole) } else { program::as_text(&s.whole, &chosen) })).unwrap_or_default();
    if text.is_empty() {
        return;
    }
    let text = wide(&text);
    unsafe {
        if OpenClipboard(window) == 0 {
            return;
        }
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2);
        let place = GlobalLock(memory) as *mut u16;
        if !place.is_null() {
            std::ptr::copy_nonoverlapping(text.as_ptr(), place, text.len());
            GlobalUnlock(memory);
            const TEXT: u32 = 13;
            SetClipboardData(TEXT, memory);
        }
        CloseClipboard();
    }
}

fn answer_facts(info: &mut NMLVDISPINFOW) {
    STATE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        let Some((label, value)) = s.lines.get(info.item.iItem as usize) else { return };
        if info.item.mask & LVIF_TEXT != 0 {
            s.text = wide(if info.item.iSubItem == 0 { label } else { value });
            info.item.pszText = s.text.as_mut_ptr();
        }
    });
}

/// Headings are bold and take the whole width.
unsafe fn draw_facts(draw: &NMLVCUSTOMDRAW) -> u32 {
    let draw = &draw.nmcd;
    if draw.dwDrawStage == CDDS_PREPAINT {
        return CDRF_NOTIFYITEMDRAW;
    }
    let heading = STATE.with_borrow(|s| {
        let s = s.as_ref()?;
        let (label, value) = s.lines.get(draw.dwItemSpec)?;
        (value.is_empty() && !label.is_empty()).then(|| (s.facts, wide(label), s.bold, s.back, s.dark))
    });
    let (CDDS_ITEMPREPAINT, Some((facts, text, bold, back, dark))) = (draw.dwDrawStage, heading) else { return CDRF_DODEFAULT };
    unsafe {
        let mut r = RECT { left: LVIR_BOUNDS as i32, ..Default::default() };
        SendMessageW(facts, LVM_GETITEMRECT, draw.dwItemSpec, &raw mut r as LPARAM);
        FillRect(draw.hdc, &r, back);
        let old = SelectObject(draw.hdc, bold);
        SetTextColor(draw.hdc, INK[dark as usize]);
        SetBkMode(draw.hdc, TRANSPARENT as i32);
        r.left += 6 * GetDpiForWindow(facts) as i32 / 96;
        DrawTextW(draw.hdc, text.as_ptr(), -1, &mut r, DT_SINGLELINE | DT_BOTTOM | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(draw.hdc, old);
    }
    CDRF_SKIPDEFAULT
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
                2 => list::size(row.memory),
                3 if row.gpu < 0.05 => "0%".into(),
                3 => format!("{:.1}%", row.gpu),
                _ => list::rate(row.io),
            });
            info.item.pszText = s.text.as_mut_ptr();
        }
        if info.item.mask & LVIF_IMAGE != 0 {
            info.item.iImage = *s.icons.entry(row.name.clone()).or_insert_with(|| {
                let _ = s.pictures.send((row.name.clone(), row.pids.clone()));
                s.plain
            });
        }
    });
}

/// Reads the pictures on a thread of its own, because a program can be on a network drive that does not answer.
fn draw_pictures(window: isize) -> Sender<(String, Vec<u32>)> {
    let (send, asked) = channel::<(String, Vec<u32>)>();
    std::thread::spawn(move || {
        unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        for (name, pids) in asked {
            if let Some(icon) = icon(&pids) {
                tell(window, PICTURE, icon as usize, name);
            }
        }
    });
    send
}

fn icon(pids: &[u32]) -> Option<i32> {
    let path = pids.iter().find_map(|&p| list::path_of(p))?;
    let mut info = SHFILEINFOW::default();
    let found = unsafe { SHGetFileInfoW(wide(&path).as_ptr(), 0, &mut info, size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_SMALLICON) };
    (found != 0).then_some(info.iIcon)
}

/// Sends something from another thread. `taken` gets it out again.
fn tell<T>(window: isize, message: u32, w: usize, what: T) {
    let what = Box::into_raw(Box::new(what));
    unsafe {
        if PostMessageW(window as HWND, message, w, what as LPARAM) == 0 {
            drop(Box::from_raw(what));
        }
    }
}

/// # Safety
/// `l` came from `tell` with the same type.
unsafe fn taken<T>(l: LPARAM) -> T {
    unsafe { *Box::from_raw(l as *mut T) }
}

fn say(window: HWND, text: &str, buttons: u32) -> i32 {
    unsafe { MessageBoxW(window, wide(text).as_ptr(), wide(TITLE).as_ptr(), buttons) }
}

fn end_selected(window: HWND) {
    let Some(row) = selected() else { return };
    let is_vital = || {
        say(window, &format!("{} is a part of Windows. The computer would stop working without it.", row.name), MB_ICONINFORMATION);
    };
    if list::is_vital(&row) {
        return is_vital();
    }
    let parts = if row.pids.len() > 1 { format!(" and its {} parts", row.pids.len()) } else { String::new() };
    let question = format!("End {}{parts}? Work that is not saved in it is lost.", row.name);
    if say(window, &question, MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2) != IDOK {
        return;
    }
    match list::end(&row) {
        Ended::All => {}
        Ended::Vital => is_vital(),
        Ended::Failed => drop(say(window, &format!("Windows could not end {}.", row.name), MB_ICONWARNING)),
        Ended::NotAllowed if unsafe { IsUserAnAdmin() } != 0 => {
            say(window, &format!("Windows protects {}, so it can't be ended here.", row.name), MB_ICONINFORMATION);
        }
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

fn facts_menu(window: HWND) {
    unsafe {
        let mut at = POINT::default();
        GetCursorPos(&mut at);
        let menu = CreatePopupMenu();
        if !chosen_facts().is_empty() {
            AppendMenuW(menu, MF_STRING, COPY as usize, wide("Copy\tCtrl+C").as_ptr());
        }
        AppendMenuW(menu, MF_STRING, COPY_ALL as usize, wide("Copy all details").as_ptr());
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
        let by = [Sort::Name, Sort::Cpu, Sort::Memory, Sort::Gpu, Sort::Io][column.clamp(0, 4) as usize];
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
                let seen = IsIconic(hwnd) == 0;
                computer::WATCHED.store(seen, std::sync::atomic::Ordering::SeqCst);
                if seen && !STATE.with_borrow(|s| s.as_ref().is_some_and(|s| s.on_parts)) {
                    refresh(true);
                }
            }
            WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize => {
                let focused = GetFocus();
                if IsChild(hwnd, focused) != 0 {
                    STATE.with_borrow_mut(|s| s.as_mut().map(|s| s.focused = focused));
                }
            }
            WM_SETFOCUS => {
                if let Some((focused, list)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.focused, s.list))) {
                    SetFocus(if IsWindowEnabled(focused) != 0 { focused } else { list });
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
            CHOSEN => show_facts(),
            PICTURE => {
                let name: String = taken(l);
                let list = STATE.with_borrow_mut(|s| {
                    let s = s.as_mut()?;
                    s.icons.insert(name, w as i32);
                    Some(s.list)
                });
                if let Some(list) = list {
                    InvalidateRect(list, null(), 0);
                }
            }
            KNOWN => {
                let about: About = taken(l);
                STATE.with_borrow_mut(|s| {
                    if let Some(now) = s.as_mut().and_then(|s| s.about.as_mut()).filter(|now| now.process == about.process) {
                        *now = about;
                    }
                });
                show_facts();
            }
            HARDWARE => {
                let hardware: Hardware = taken(l);
                STATE.with_borrow_mut(|s| s.as_mut().map(|s| s.hardware = Some(hardware)));
                show_facts();
            }
            COME => {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
                return 1;
            }
            WM_COMMAND => match ((w & 0xffff) as i32, (w >> 16) as u32) {
                (FIND, EN_CHANGE) => refresh(false),
                (END, _) => end_selected(hwnd),
                (PLACE, _) => show_in_folder(hwnd),
                (COMPUTER, _) => show_computer(),
                (COPY, _) => copy_facts(hwnd, false),
                (COPY_ALL, _) => copy_facts(hwnd, true),
                (TASKS, BN_CLICKED) => open_tab(false),
                (PARTS, BN_CLICKED) => open_tab(true),
                (ONLINE, _) => look_up_online(),
                _ => {}
            },
            WM_NOTIFY => {
                let about = &*(l as *const NMHDR);
                if about.idFrom == LIST as usize {
                    match about.code {
                        LVN_GETDISPINFOW => answer(&mut *(l as *mut NMLVDISPINFOW)),
                        LVN_ODFINDITEMW => {
                            let search = &*(l as *const NMLVFINDITEMW);
                            let letters = program::text_at(search.lvfi.psz);
                            let from = search.iStart.max(0) as usize;
                            let found = STATE.with_borrow(|s| list::starting_with(&s.as_ref()?.rows, &letters, from));
                            return found.map_or(-1, |i| i as LRESULT);
                        }
                        LVN_COLUMNCLICK => sort_by((*(l as *const NMLISTVIEW)).iSubItem),
                        NM_RCLICK => menu(hwnd),
                        NM_CLICK | LVN_KEYDOWN => drop(PostMessageW(hwnd, CHOSEN, 0, 0)),
                        _ => {}
                    }
                } else if about.idFrom == FACTS as usize {
                    match about.code {
                        LVN_GETDISPINFOW => answer_facts(&mut *(l as *mut NMLVDISPINFOW)),
                        NM_CUSTOMDRAW => return draw_facts(&*(l as *const NMLVCUSTOMDRAW)) as LRESULT,
                        NM_RCLICK => facts_menu(hwnd),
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
                if let Some((back, field, on_parts)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.back, s.field, s.on_parts))) {
                    let mut r = RECT::default();
                    GetClientRect(hwnd, &mut r);
                    FillRect(w as HDC, &r, back);
                    let px = |n: i32| n * GetDpiForWindow(hwnd) as i32 / 96;
                    let search = RECT { left: px(12), top: px(52), right: px(244), bottom: px(80) };
                    if !on_parts {
                        FillRect(w as HDC, &search, field);
                    }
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
