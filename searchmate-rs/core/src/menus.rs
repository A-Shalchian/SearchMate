//! Draws the right-click menus. Windows gives its own ones small text and narrow rows that can't be changed.

use crate::shell::wide;
use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
    ExcludeClipRect, FW_NORMAL, FillRect, GetDC, GetMonitorInfoW, GetStockObject, GetTextExtentPoint32W, GetTextFaceW, HBRUSH, HDC, HFONT,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, NULL_PEN, ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_CHECKED, ODS_GRAYED, ODS_SELECTED, ODT_MENU};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMenuItemCount, GetMenuItemInfoW, HMENU, MENUINFO, MENUITEMINFOW, MFT_OWNERDRAW, MFT_SEPARATOR, MIIM_DATA, MIIM_FTYPE, MIIM_STRING,
    MIIM_SUBMENU, MIM_BACKGROUND, MNC_SELECT, SetMenuInfo, SetMenuItemInfoW, WM_DRAWITEM, WM_EXITMENULOOP, WM_INITMENUPOPUP, WM_MEASUREITEM,
    WM_MENUCHAR,
};

/// The font with the pictures for buttons. Windows 10 has only the older one, with the same pictures at the same numbers.
pub fn icon_font() -> &'static str {
    const NEW: &str = "Segoe Fluent Icons";
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let found = *FOUND.get_or_init(|| unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let font = CreateFontW(16, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, wide(NEW).as_ptr());
        let before = SelectObject(dc, font);
        let mut name = [0u16; 32];
        let long = GetTextFaceW(dc, 32, name.as_mut_ptr()).max(1) as usize - 1;
        SelectObject(dc, before);
        DeleteObject(font);
        DeleteDC(dc);
        String::from_utf16_lossy(&name[..long]) == NEW
    });
    if found { NEW } else { "Segoe MDL2 Assets" }
}

const ROW: i32 = 34;
const SMALLEST_ROW: i32 = 24;
const LINE: i32 = 9;
const TEXT_AT: i32 = 44;
const EDGE: i32 = 14;
const GAP: i32 = 36;
const NARROWEST: i32 = 230;

static DARK: AtomicBool = AtomicBool::new(true);
static ZOOM: AtomicU32 = AtomicU32::new(100);

thread_local! {
    static OPEN: RefCell<Vec<Menu>> = const { RefCell::new(Vec::new()) };
}

struct Menu {
    handle: HMENU,
    items: Vec<Box<Item>>,
    back: HBRUSH,
    text_font: HFONT,
    icon_font: HFONT,
}

/// What Windows reads out loud for an item that a program draws. It has to be the first thing the item's data points to.
#[repr(C)]
struct Spoken {
    signature: u32,
    length: u32,
    text: *const u16,
}

#[repr(C)]
struct Item {
    spoken: Spoken,
    full: Vec<u16>,
    title: String,
    keys: String,
    has_menu: bool,
    is_line: bool,
    old_type: u32,
    row: i32,
    scale: f32,
    text_font: HFONT,
    icon_font: HFONT,
}

struct Colors {
    back: u32,
    picked: u32,
    text: u32,
    faint: u32,
    line: u32,
}

fn colors() -> Colors {
    if DARK.load(Relaxed) {
        Colors { back: 0x2a2a2a, picked: 0x424242, text: 0xf2f2f2, faint: 0x8e8e8e, line: 0x444444 }
    } else {
        Colors { back: 0xfafafa, picked: 0xe6e6e6, text: 0x1b1b1b, faint: 0x7a7a7a, line: 0xdcdcdc }
    }
}

pub fn look(dark: bool, zoom: f32) {
    DARK.store(dark, Relaxed);
    ZOOM.store((zoom * 100.0) as u32, Relaxed);
}

/// Every menu this window opens from now on is drawn here.
pub fn attach(window: isize) {
    unsafe { SetWindowSubclass(window as HWND, Some(handle), 0x534d, 0) };
}

unsafe extern "system" fn handle(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        match message {
            WM_INITMENUPOPUP if (l >> 16) & 0xffff == 0 => {
                let result = DefSubclassProc(window, message, w, l);
                take_over(window, w as HMENU);
                return result;
            }
            WM_MEASUREITEM => {
                let measure = &mut *(l as *mut MEASUREITEMSTRUCT);
                if measure.CtlType == ODT_MENU
                    && let Some((width, height)) = with_item(measure.itemData, |item| size(window, item))
                {
                    (measure.itemWidth, measure.itemHeight) = (width as u32, height as u32);
                    return 1;
                }
            }
            WM_DRAWITEM => {
                let drawing = &*(l as *const DRAWITEMSTRUCT);
                if drawing.CtlType == ODT_MENU && with_item(drawing.itemData, |item| draw(drawing, item)).is_some() {
                    return 1;
                }
            }
            WM_MENUCHAR => {
                if let Some(i) = starting_with(l as HMENU, (w & 0xffff) as u16) {
                    return (MNC_SELECT << 16 | i as u32) as LRESULT;
                }
            }
            WM_EXITMENULOOP => give_back(),
            _ => {}
        }
        DefSubclassProc(window, message, w, l)
    }
}

/// Only for data that belongs to a menu taken over here, since other menus can have data of their own.
fn with_item<T>(data: usize, f: impl FnOnce(&Item) -> T) -> Option<T> {
    OPEN.with_borrow(|open| open.iter().flat_map(|m| &m.items).find(|i| &***i as *const Item as usize == data).map(|i| f(i)))
}

fn starting_with(menu: HMENU, key: u16) -> Option<usize> {
    let key = char::from_u32(key as u32)?.to_lowercase().next()?;
    OPEN.with_borrow(|open| {
        let items = &open.iter().find(|m| m.handle == menu)?.items;
        items.iter().position(|i| i.title.to_lowercase().starts_with(key))
    })
}

fn info(mask: u32) -> MENUITEMINFOW {
    MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: mask, ..unsafe { std::mem::zeroed() } }
}

unsafe fn take_over(window: HWND, menu: HMENU) {
    if OPEN.with_borrow(|open| open.iter().any(|m| m.handle == menu)) {
        return;
    }
    unsafe {
        let count = GetMenuItemCount(menu).max(0) as u32;
        let scale = GetDpiForWindow(window).max(96) as f32 / 96.0 * ZOOM.load(Relaxed) as f32 / 100.0;
        let font = |name: &str, height: f32| {
            let name = wide(name);
            CreateFontW(-(height * scale) as i32, 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY as u32, 0, name.as_ptr())
        };
        let (text_font, icon_font) = (font("Segoe UI", 14.5), font(icon_font(), 16.0));
        let mut items = Vec::new();
        for i in 0..count {
            let mut text = vec![0u16; 512];
            let mut about = info(MIIM_FTYPE | MIIM_STRING | MIIM_SUBMENU);
            (about.dwTypeData, about.cch) = (text.as_mut_ptr(), text.len() as u32);
            GetMenuItemInfoW(menu, i, 1, &mut about);
            let is_line = about.fType & MFT_SEPARATOR != 0;
            text.truncate(if is_line { 0 } else { about.cch as usize });
            let all = String::from_utf16_lossy(&text).replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&");
            let (title, keys) = all.split_once('\t').unwrap_or((&all, ""));
            let (title, keys) = (title.to_owned(), keys.to_owned());
            text.push(0);
            items.push(Box::new(Item {
                spoken: Spoken { signature: 0xAA0D_F00D, length: text.len() as u32 - 1, text: text.as_ptr() },
                full: text,
                title,
                keys,
                has_menu: !about.hSubMenu.is_null(),
                is_line,
                old_type: about.fType,
                row: 0,
                scale,
                text_font,
                icon_font,
            }));
        }
        let lines = items.iter().filter(|i| i.is_line).count() as i32;
        let row = row_height(items.len() as i32 - lines, lines, scale, room(window));
        for (i, item) in items.iter_mut().enumerate() {
            item.row = row;
            let mut change = info(MIIM_FTYPE | MIIM_DATA);
            change.fType = item.old_type | MFT_OWNERDRAW;
            change.dwItemData = &**item as *const Item as usize;
            SetMenuItemInfoW(menu, i as u32, 1, &change);
        }
        let back = CreateSolidBrush(colors().back);
        let style = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, hbrBack: back, ..std::mem::zeroed() };
        SetMenuInfo(menu, &style);
        OPEN.with_borrow_mut(|open| open.push(Menu { handle: menu, items, back, text_font, icon_font }));
    }
}

/// The menus go on living after they close, so nothing in them may point at what is freed here.
fn give_back() {
    for menu in OPEN.take() {
        unsafe {
            for (i, item) in menu.items.iter().enumerate() {
                let mut change = info(if item.is_line { MIIM_FTYPE | MIIM_DATA } else { MIIM_FTYPE | MIIM_DATA | MIIM_STRING });
                change.fType = item.old_type;
                change.dwTypeData = item.full.as_ptr() as *mut u16;
                SetMenuItemInfoW(menu.handle, i as u32, 1, &change);
            }
            let style = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, ..std::mem::zeroed() };
            SetMenuInfo(menu.handle, &style);
            for object in [menu.back, menu.text_font, menu.icon_font] {
                DeleteObject(object);
            }
        }
    }
}

fn room(window: HWND) -> i32 {
    unsafe {
        let mut about: MONITORINFO = std::mem::zeroed();
        about.cbSize = size_of::<MONITORINFO>() as u32;
        match GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut about) {
            0 => i32::MAX,
            _ => about.rcWork.bottom - about.rcWork.top,
        }
    }
}

/// Rows get lower when the whole menu would not fit on the screen.
fn row_height(rows: i32, lines: i32, scale: f32, room: i32) -> i32 {
    let px = |n: i32| (n as f32 * scale) as i32;
    let left = room.saturating_sub(px(16) + lines * px(LINE));
    (left / rows.max(1)).clamp(px(SMALLEST_ROW), px(ROW))
}

fn text_width(dc: HDC, text: &str) -> i32 {
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe { GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size) };
    size.cx
}

fn size(window: HWND, item: &Item) -> (i32, i32) {
    let px = |n: i32| (n as f32 * item.scale) as i32;
    if item.is_line {
        return (px(NARROWEST), px(LINE));
    }
    unsafe {
        let dc = GetDC(window);
        let old = SelectObject(dc, item.text_font);
        let keys = if item.keys.is_empty() { 0 } else { px(GAP) + text_width(dc, &item.keys) };
        let width = px(TEXT_AT + EDGE) + text_width(dc, &item.title) + keys + if item.has_menu { px(GAP) } else { 0 };
        SelectObject(dc, old);
        ReleaseDC(window, dc);
        (width.max(px(NARROWEST)), item.row)
    }
}

fn draw(drawing: &DRAWITEMSTRUCT, item: &Item) {
    let px = |n: i32| (n as f32 * item.scale) as i32;
    let (dc, area, colors) = (drawing.hDC, drawing.rcItem, colors());
    let fill = |area: &RECT, color: u32| unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, area, brush);
        DeleteObject(brush);
    };
    fill(&area, colors.back);
    if item.is_line {
        let y = (area.top + area.bottom) / 2;
        let thick = (item.scale as i32).max(1);
        return fill(&RECT { left: area.left + px(12), top: y, right: area.right - px(12), bottom: y + thick }, colors.line);
    }
    let off = drawing.itemState & ODS_GRAYED != 0;
    unsafe {
        if drawing.itemState & ODS_SELECTED != 0 && !off {
            let brush = CreateSolidBrush(colors.picked);
            let (old_brush, old_pen) = (SelectObject(dc, brush), SelectObject(dc, GetStockObject(NULL_PEN)));
            RoundRect(dc, area.left + px(4), area.top + px(1), area.right - px(4), area.bottom - px(1), px(8), px(8));
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            DeleteObject(brush);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        let write = |text: &str, font: HFONT, color: u32, left: i32, right: i32, side: u32| {
            // Windows reads the address of an empty text too, and Rust has no valid one for it.
            if text.is_empty() {
                return;
            }
            let text: Vec<u16> = text.encode_utf16().collect();
            let mut place = RECT { left, top: area.top, right, bottom: area.bottom };
            let old = SelectObject(dc, font);
            SetTextColor(dc, color);
            DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut place, side | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(dc, old);
        };
        let color = if off { colors.faint } else { colors.text };
        let icon = if drawing.itemState & ODS_CHECKED != 0 { "\u{e73e}" } else { icon(&item.title) };
        write(icon, item.icon_font, color, area.left + px(EDGE), area.left + px(TEXT_AT), DT_LEFT);
        write(&item.title, item.text_font, color, area.left + px(TEXT_AT), area.right, DT_LEFT);
        write(&item.keys, item.text_font, colors.faint, area.left, area.right - px(EDGE), DT_RIGHT);
        if item.has_menu {
            write("\u{e76c}", item.icon_font, colors.faint, area.left, area.right - px(EDGE - 2), DT_RIGHT);
            // Windows would draw its own arrow over this one.
            ExcludeClipRect(dc, area.left, area.top, area.right, area.bottom);
        }
    }
}

fn icon(title: &str) -> &'static str {
    const ICONS: &[(&str, &str)] = &[
        ("Open in new tab", "\u{f7ed}"),
        ("Open in new window", "\u{e78b}"),
        ("Open in", "\u{e8a7}"),
        ("Open with", "\u{e7ac}"),
        ("Open", "\u{e8e5}"),
        ("Run as", "\u{e7ef}"),
        ("Cut", "\u{e8c6}"),
        ("Copy path", "\u{e71b}"),
        ("Copy to", "\u{f413}"),
        ("Copy name", "\u{e8ac}"),
        ("Copy", "\u{e8c8}"),
        ("Paste", "\u{e77f}"),
        ("Duplicate", "\u{f5ed}"),
        ("Move to folder", "\u{e8de}"),
        ("Move to Recycle Bin", "\u{e74d}"),
        ("Rename", "\u{e8ac}"),
        ("Compress", "\u{f012}"),
        ("Extract", "\u{e8b7}"),
        ("Create shortcut", "\u{e71b}"),
        ("Pin ", "\u{e718}"),
        ("Unpin", "\u{e77a}"),
        ("Remove from", "\u{e711}"),
        ("Change folder", "\u{e70f}"),
        ("Use the Windows", "\u{e777}"),
        ("Set as desktop", "\u{e91b}"),
        ("Color tag", "\u{e8ec}"),
        ("Properties", "\u{e946}"),
        ("Show more", "\u{e712}"),
        ("New folder", "\u{e8f4}"),
        ("New file", "\u{e8a5}"),
        ("Undo", "\u{e7a7}"),
        ("Sort by", "\u{e8cb}"),
        ("Select all", "\u{e8b3}"),
        ("Refresh", "\u{e72c}"),
        ("Restore", "\u{e7a7}"),
        ("Empty Recycle Bin", "\u{e74d}"),
    ];
    ICONS.iter().find(|(start, _)| title.starts_with(start)).map_or("", |(_, icon)| icon)
}

/// Asks Windows whether the user turned animations off.
pub fn animations_on() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
    let mut on = 1i32;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut i32 as *mut _, 0) };
    on != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::{AppendMenuW, CreatePopupMenu, DestroyMenu, GetMenuStringW, MF_BYPOSITION, MF_STRING};

    #[test]
    fn rows_shrink_only_when_the_menu_is_too_tall() {
        assert_eq!(row_height(20, 4, 1.0, 1040), 34);
        assert_eq!(row_height(24, 5, 1.5, 1040), 39);
        assert_eq!(row_height(100, 0, 1.0, 700), 24);
    }

    #[test]
    fn a_menu_is_the_same_after_it_was_drawn_here() {
        unsafe {
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING, 7, wide("Copy path\tCtrl+Shift+C").as_ptr());
            take_over(null_mut(), menu);
            let mut about = info(MIIM_FTYPE | MIIM_DATA);
            GetMenuItemInfoW(menu, 0, 1, &mut about);
            assert!(about.fType & MFT_OWNERDRAW != 0);
            let found = with_item(about.dwItemData, |i| (i.title.clone(), i.keys.clone(), size(null_mut(), i)));
            let (title, keys, (width, height)) = found.unwrap();
            assert_eq!((&title[..], &keys[..]), ("Copy path", "Ctrl+Shift+C"));
            assert!(width >= NARROWEST && height >= SMALLEST_ROW);
            assert_eq!(starting_with(menu, b'C' as u16), Some(0));
            give_back();
            let mut text = [0u16; 64];
            let n = GetMenuStringW(menu, 0, text.as_mut_ptr(), 64, MF_BYPOSITION);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "Copy path\tCtrl+Shift+C");
            GetMenuItemInfoW(menu, 0, 1, &mut about);
            assert!(about.fType & MFT_OWNERDRAW == 0 && about.dwItemData == 0);
            DestroyMenu(menu);
        }
    }

    #[test]
    fn every_row_shows_its_text() {
        use windows_sys::Win32::Graphics::Gdi::{CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, GetPixel};
        unsafe {
            let menu = CreatePopupMenu();
            for title in ["Open\tEnter", "Cut\tCtrl+X", "Properties\tAlt+Enter"] {
                AppendMenuW(menu, MF_STRING, 7, wide(title).as_ptr());
            }
            take_over(null_mut(), menu);
            let screen = GetDC(null_mut());
            let (dc, picture) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, 300, 40));
            let old = SelectObject(dc, picture);
            for i in 0..3 {
                let mut about = info(MIIM_DATA);
                GetMenuItemInfoW(menu, i, 1, &mut about);
                let mut drawing: DRAWITEMSTRUCT = std::mem::zeroed();
                (drawing.hDC, drawing.rcItem) = (dc, RECT { left: 0, top: 0, right: 300, bottom: 34 });
                with_item(about.dwItemData, |item| draw(&drawing, item)).unwrap();
                let back = GetPixel(dc, 0, 0);
                let drawn = |from: i32, to: i32| (from..to).flat_map(|x| (0..34).map(move |y| (x, y))).filter(|&(x, y)| GetPixel(dc, x, y) != back).count();
                assert!(drawn(0, 44) > 20 && drawn(44, 120) > 20 && drawn(200, 300) > 20, "row {i}: {} {} {}", drawn(0, 44), drawn(44, 120), drawn(200, 300));
            }
            SelectObject(dc, old);
            DeleteObject(picture);
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
            give_back();
            DestroyMenu(menu);
        }
    }

    #[test]
    fn a_real_menu_is_drawn_and_closes() {
        use std::sync::atomic::AtomicUsize;
        use windows_sys::Win32::Graphics::Gdi::{
            BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, GetDIBits,
        };
        use windows_sys::Win32::Storage::Xps::PrintWindow;
        use windows_sys::Win32::System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, EndMenu, FindWindowW, GetWindowRect, KillTimer, SetTimer, TPM_RETURNCMD, TrackPopupMenu, WS_POPUP,
        };
        static ROWS_SEEN: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "system" fn look_and_close(window: HWND, _: u32, id: usize, _: u32) {
            unsafe {
                KillTimer(window, id);
                let menu = FindWindowW(wide("#32768").as_ptr(), null());
                let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetWindowRect(menu, &mut area);
                let (width, height) = (area.right - area.left, area.bottom - area.top);
                let screen = GetDC(null_mut());
                let (dc, picture) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, width, height));
                let old = SelectObject(dc, picture);
                PrintWindow(menu, dc, 0);
                SelectObject(dc, old);
                let mut about: BITMAPINFO = std::mem::zeroed();
                about.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..std::mem::zeroed()
                };
                let mut pixels = vec![0u32; (width * height).max(0) as usize];
                GetDIBits(dc, picture, 0, height as u32, pixels.as_mut_ptr() as *mut _, &mut about, DIB_RGB_COLORS);
                if let Some(file) = std::env::var_os("SEARCHMATE_MENU_PICTURE") {
                    let bytes: Vec<u8> = [width as u32, height as u32].iter().chain(&pixels).flat_map(|p| p.to_le_bytes()).collect();
                    std::fs::write(file, bytes).unwrap();
                }
                let bright = |row: &[u32]| row.iter().filter(|&&p| p & 0xff > 0xb0).count();
                let written = pixels.chunks(width.max(1) as usize).map(|row| bright(&row[4..row.len() - 4]) > 0);
                let mut before = false;
                for now in written {
                    ROWS_SEEN.fetch_add((now && !before) as usize, Relaxed);
                    before = now;
                }
                DeleteObject(picture);
                DeleteDC(dc);
                ReleaseDC(null_mut(), screen);
                EndMenu();
            }
        }

        std::thread::spawn(|| unsafe {
            // A desktop of its own, so nothing shows up on the screen and no window loses the focus.
            let desktop = CreateDesktopW(wide("SearchMateMenuTest").as_ptr(), null(), null(), 0, 0x1000_0000, null());
            assert!(!desktop.is_null() && SetThreadDesktop(desktop) != 0);
            let window = CreateWindowExW(0, wide("Static").as_ptr(), null(), WS_POPUP, 0, 0, 10, 10, null_mut(), null_mut(), null_mut(), null());
            attach(window as isize);
            let more = CreatePopupMenu();
            AppendMenuW(more, MF_STRING, 9, wide("Windows menu").as_ptr());
            let menu = CreatePopupMenu();
            let titles = ["Open\tEnter", "Open in new tab\tCtrl+Enter", "", "Cut\tCtrl+X", "Copy\tCtrl+C", "Rename\tF2", "", "Properties\tAlt+Enter"];
            for (i, title) in titles.iter().enumerate() {
                AppendMenuW(menu, if title.is_empty() { MFT_SEPARATOR } else { MF_STRING }, i + 1, wide(title).as_ptr());
            }
            AppendMenuW(menu, 0x10, more as usize, wide("Show more options").as_ptr());
            SetTimer(window, 1, 400, Some(look_and_close));
            assert_eq!(TrackPopupMenu(menu, TPM_RETURNCMD, 50, 50, 0, window, null()), 0);
            assert!(OPEN.with_borrow(|open| open.is_empty()), "everything is given back");
            DestroyMenu(menu);
            DestroyWindow(window);
        })
        .join()
        .unwrap();
        assert_eq!(ROWS_SEEN.load(Relaxed), 7);
    }
}
