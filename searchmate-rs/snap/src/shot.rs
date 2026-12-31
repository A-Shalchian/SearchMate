use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    pub fn between(a: (i32, i32), b: (i32, i32)) -> Area {
        Area { x: a.0.min(b.0), y: a.1.min(b.1), w: (a.0 - b.0).abs(), h: (a.1 - b.1).abs() }
    }

    pub fn of(r: &RECT) -> Area {
        Area { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }

    pub fn has(&self, (x, y): (i32, i32)) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub fn within(&self, o: &Area) -> Area {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        Area { x, y, w: (r - x).max(0), h: (b - y).max(0) }
    }

    pub fn moved(&self, dx: i32, dy: i32) -> Area {
        Area { x: self.x + dx, y: self.y + dy, ..*self }
    }

    pub fn empty(&self) -> bool {
        self.w < 1 || self.h < 1
    }
}

/// A picture in memory that GDI can draw on. Pixels are 0xAARRGGBB, from the top row down.
pub struct Canvas {
    pub dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        unsafe {
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let before = SelectObject(dc, bitmap);
            Some(Canvas { dc, bitmap, before, bits: bits.cast(), w, h })
        }
    }

    pub fn pixels(&self) -> &[u32] {
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize)
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize)
        }
    }

    pub fn all(&self) -> Area {
        Area { x: 0, y: 0, w: self.w, h: self.h }
    }

    pub fn copy(&self, a: Area, to: HDC, x: i32, y: i32) {
        unsafe { BitBlt(to, x, y, a.w, a.h, self.dc, a.x, a.y, SRCCOPY) };
    }

    pub fn darker(&self) -> Option<Canvas> {
        let mut out = Canvas::new(self.w, self.h)?;
        for (to, from) in out.pixels_mut().iter_mut().zip(self.pixels()) {
            *to = (from >> 1) & 0x7f7f7f;
        }
        Some(out)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// All monitors together, in screen coordinates.
pub fn desktop() -> Area {
    unsafe {
        Area {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

pub fn take(a: Area) -> Option<Canvas> {
    let canvas = Canvas::new(a.w, a.h)?;
    unsafe {
        let screen = GetDC(null_mut());
        let ok = BitBlt(canvas.dc, 0, 0, a.w, a.h, screen, a.x, a.y, SRCCOPY | CAPTUREBLT);
        ReleaseDC(null_mut(), screen);
        (ok != 0).then_some(canvas)
    }
}

pub fn is_desktop(hwnd: HWND) -> bool {
    let mut name = [0u16; 16];
    let long = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) }.max(0) as usize;
    ["Progman", "WorkerW"].contains(&&String::from_utf16_lossy(&name[..long])[..])
}

/// Windows from front to back, then the monitors, relative to `desktop`.
pub fn targets(desktop: Area) -> Vec<Area> {
    let mut found: Vec<Area> = Vec::new();
    unsafe extern "system" fn window(hwnd: *mut core::ffi::c_void, found: isize) -> i32 {
        use windows_sys::Win32::Graphics::Dwm::*;
        unsafe {
            let mut hidden = 0u32;
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&raw mut hidden).cast(), 4);
            let click_through = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT != 0;
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || hidden != 0 || click_through {
                return 1;
            }
            // The desktop is one window over all screens. Without it a click there takes one screen.
            if is_desktop(hwnd) {
                return 1;
            }
            let mut r = RECT::default();
            if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, (&raw mut r).cast(), size_of::<RECT>() as u32) == 0 {
                (*(found as *mut Vec<Area>)).push(Area::of(&r));
            }
        }
        1
    }
    unsafe extern "system" fn monitor(_: HMONITOR, _: HDC, r: *mut RECT, found: isize) -> i32 {
        unsafe { (*(found as *mut Vec<Area>)).push(Area::of(&*r)) };
        1
    }
    unsafe {
        EnumWindows(Some(window), &raw mut found as isize);
        EnumDisplayMonitors(null_mut(), null(), Some(monitor), &raw mut found as isize);
    }
    let all = Area { x: 0, y: 0, ..desktop };
    found.iter().map(|a| a.moved(-desktop.x, -desktop.y).within(&all)).filter(|a| a.w > 20 && a.h > 20).collect()
}
