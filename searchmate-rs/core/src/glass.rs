use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, IsIconic, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON, SW_RESTORE,
    SendMessageW, SetForegroundWindow, ShowWindow, WM_SETICON,
};

/// Applies Windows 11 acrylic blur, DWM rounded corners and a DWM border. The UI must not
/// draw its own rounded border: DWM clips the window to its own fixed radius, and a second
/// curve inside it leaves a visible wedge in each corner. Falls back to the older
/// blur-behind effect on Windows 10.
pub fn apply(window: &impl HasWindowHandle, dark: bool) {
    let tint = |strength| if dark { (32, 32, 34, strength) } else { (246, 246, 248, strength) };
    if window_vibrancy::apply_acrylic(window, Some(tint(140))).is_err() {
        let _ = window_vibrancy::apply_blur(window, Some(tint(180)));
    }
    color_title_bar(window, dark);
    if let Ok(h) = window.window_handle() {
        if let RawWindowHandle::Win32(w) = h.as_raw() {
            let hwnd = w.hwnd.get() as _;
            let pref = DWMWCP_ROUND;
            let border: u32 = if dark { 0x0050_5050 } else { 0x00c8_c8c8 };
            unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    &pref as *const _ as *const _,
                    std::mem::size_of_val(&pref) as u32,
                );
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR as u32,
                    &border as *const _ as *const _,
                    std::mem::size_of_val(&border) as u32,
                );
            }
        }
    }
}

fn color_title_bar(window: &impl HasWindowHandle, dark: bool) {
    if let Ok(h) = window.window_handle() {
        if let RawWindowHandle::Win32(w) = h.as_raw() {
            let on = dark as i32;
            unsafe {
                DwmSetWindowAttribute(
                    w.hwnd.get() as _,
                    DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                    &on as *const _ as *const _,
                    std::mem::size_of_val(&on) as u32,
                );
            }
        }
    }
}

/// Numbers of the pictures inside the exe.
pub const SEARCH_ICON: u16 = 1;
pub const EXPLORER_ICON: u16 = 2;

pub fn small_icon_size() -> u32 {
    unsafe { GetSystemMetrics(SM_CXSMICON) as u32 }
}

/// Uses the icons inside the exe, which are drawn for each size. Windows would shrink the window's one big picture badly.
pub fn sharp_icon(window: &impl HasWindowHandle, icon: u16) {
    for (kind, size) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
        unsafe {
            let size = GetSystemMetrics(size);
            let icon = LoadImageW(GetModuleHandleW(std::ptr::null()), icon as usize as _, IMAGE_ICON, size, size, LR_SHARED);
            if !icon.is_null() {
                SendMessageW(hwnd(window) as _, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

pub fn bring_forward(window: isize) {
    unsafe {
        if IsIconic(window as _) != 0 {
            ShowWindow(window as _, SW_RESTORE);
        }
        SetForegroundWindow(window as _);
    }
}

pub fn hwnd(window: &impl HasWindowHandle) -> isize {
    match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(w)) => w.hwnd.get(),
        _ => 0,
    }
}

pub fn windows_is_dark() -> bool {
    let theme = windows_registry::CURRENT_USER.open("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    theme.and_then(|key| key.get_u32("AppsUseLightTheme")).is_ok_and(|light| light == 0)
}

/// The part of the screen under the mouse that the taskbar leaves free, as left, top, right, bottom.
pub fn free_area() -> Option<[i32; 4]> {
    unsafe {
        let mut mouse = std::mem::zeroed();
        GetCursorPos(&mut mouse);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let found = GetMonitorInfoW(MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST), &mut info) != 0;
        found.then_some([info.rcWork.left, info.rcWork.top, info.rcWork.right, info.rcWork.bottom])
    }
}

/// Windows has no documented way to ask for dark right-click menus. These two uxtheme exports
/// are only reachable by number, so a missing one is skipped and the menus stay light.
pub fn menus(dark: bool) {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    const SET_PREFERRED_APP_MODE: usize = 135;
    const FLUSH_MENU_THEMES: usize = 136;
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    unsafe {
        let lib = LoadLibraryExW(crate::shell::wide("uxtheme.dll").as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if lib.is_null() {
            return;
        }
        let set = GetProcAddress(lib, SET_PREFERRED_APP_MODE as *const u8);
        let flush = GetProcAddress(lib, FLUSH_MENU_THEMES as *const u8);
        if let (Some(set), Some(flush)) = (set, flush) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            set(if dark { FORCE_DARK } else { FORCE_LIGHT });
            flush();
        }
    }
}
