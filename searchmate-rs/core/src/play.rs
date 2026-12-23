use crate::shell::wide;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Media::MediaFoundation::{
    IMFPMediaPlayer, MFP_MEDIAPLAYER_STATE_PLAYING, MFP_OPTION_NONE, MFP_POSITIONTYPE_100NS, MFPCreateMediaPlayer,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::HSTRING;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HTTRANSPARENT, MoveWindow, WM_NCHITTEST, WNDCLASSW, WS_CHILD, WS_VISIBLE, DefWindowProcW,
    RegisterClassW,
};

const TICKS: f64 = 10_000_000.0;

/// Plays a video inside a small child window, or a sound with no picture. Use it on the window's own thread.
pub struct Player {
    player: IMFPMediaPlayer,
    screen: isize,
}

/// Lets clicks fall through to our own window, which draws the controls.
unsafe extern "system" fn screen_proc(hwnd: *mut core::ffi::c_void, message: u32, w: usize, l: isize) -> isize {
    if message == WM_NCHITTEST { HTTRANSPARENT as isize } else { unsafe { DefWindowProcW(hwnd, message, w, l) } }
}

impl Player {
    /// `area` is left, top, width and height in real pixels.
    pub fn start(owner: isize, path: &Path, area: [i32; 4]) -> Option<Player> {
        let class = wide("SearchMateScreen");
        unsafe {
            let info = WNDCLASSW {
                lpfnWndProc: Some(screen_proc),
                lpszClassName: class.as_ptr(),
                hbrBackground: windows_sys::Win32::Graphics::Gdi::GetStockObject(windows_sys::Win32::Graphics::Gdi::BLACK_BRUSH) as _,
                ..std::mem::zeroed()
            };
            RegisterClassW(&info);
            let [x, y, w, h] = area;
            let style = WS_CHILD | WS_VISIBLE;
            let screen = CreateWindowExW(0, class.as_ptr(), null(), style, x, y, w, h, owner as _, null_mut(), null_mut(), null());
            if screen.is_null() {
                return None;
            }
            let mut player = None;
            let made = MFPCreateMediaPlayer(&HSTRING::from(path), true, MFP_OPTION_NONE, None, Some(HWND(screen)), Some(&mut player));
            match (made, player) {
                (Ok(()), Some(player)) => Some(Player { player, screen: screen as isize }),
                _ => {
                    DestroyWindow(screen);
                    None
                }
            }
        }
    }

    pub fn place(&self, [x, y, w, h]: [i32; 4]) {
        unsafe {
            MoveWindow(self.screen as _, x, y, w, h, 1);
            let _ = self.player.UpdateVideo();
        }
    }

    /// Width and height of the picture, or `None` for a sound.
    pub fn picture(&self) -> Option<(i32, i32)> {
        let (mut size, mut shown) = (SIZE::default(), SIZE::default());
        unsafe { self.player.GetNativeVideoSize(Some(&mut size), Some(&mut shown)) }.ok()?;
        (shown.cx > 0 && shown.cy > 0).then_some((shown.cx, shown.cy))
    }

    pub fn playing(&self) -> bool {
        unsafe { self.player.GetState() }.is_ok_and(|s| s == MFP_MEDIAPLAYER_STATE_PLAYING)
    }

    pub fn toggle(&self) {
        unsafe {
            let _ = if self.playing() { self.player.Pause() } else { self.player.Play() };
        }
    }

    /// Seconds played and total seconds.
    pub fn times(&self) -> (f64, f64) {
        let seconds = |v: windows::core::Result<PROPVARIANT>| v.ok().and_then(|v| i64::try_from(&v).ok()).unwrap_or(0) as f64 / TICKS;
        unsafe { (seconds(self.player.GetPosition(&MFP_POSITIONTYPE_100NS)), seconds(self.player.GetDuration(&MFP_POSITIONTYPE_100NS))) }
    }

    pub fn seek(&self, seconds: f64) {
        let to = PROPVARIANT::from((seconds * TICKS) as i64);
        unsafe {
            let _ = self.player.SetPosition(&MFP_POSITIONTYPE_100NS, &to);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            let _ = self.player.Shutdown();
            DestroyWindow(self.screen as _);
        }
    }
}
