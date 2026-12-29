use crate::icon::Rgba;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP,
    ReleaseDC,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, GetDiskFreeSpaceExW, GetLogicalDrives, GetVolumeInformationW,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::Shell::{
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGSI_ICON, SHGetFileInfoW, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_RECYCLER,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

pub(crate) fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// Shell icon lookups on a background thread need COM set up on that thread.
pub fn init_thread() {
    unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
}

pub fn folder_icon() -> Option<Rgba> {
    icon("folder", FILE_ATTRIBUTE_DIRECTORY, SHGFI_USEFILEATTRIBUTES)
}

pub fn type_icon(ext: &str) -> Option<Rgba> {
    icon(&format!("file.{ext}"), FILE_ATTRIBUTE_NORMAL, SHGFI_USEFILEATTRIBUTES)
}

pub fn bin_icon() -> Option<Rgba> {
    unsafe {
        let mut info: SHSTOCKICONINFO = std::mem::zeroed();
        info.cbSize = size_of::<SHSTOCKICONINFO>() as u32;
        if SHGetStockIconInfo(SIID_RECYCLER, SHGSI_ICON, &mut info) != 0 || info.hIcon.is_null() {
            return None;
        }
        let out = icon_pixels(info.hIcon);
        DestroyIcon(info.hIcon);
        out
    }
}

pub fn path_icon(path: &str) -> Option<Rgba> {
    icon(path, 0, 0)
}

fn icon(path: &str, attributes: u32, flags: u32) -> Option<Rgba> {
    let path = wide(path);
    unsafe {
        let mut info: SHFILEINFOW = std::mem::zeroed();
        let ok = SHGetFileInfoW(
            path.as_ptr(),
            attributes,
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | flags,
        );
        if ok == 0 || info.hIcon.is_null() {
            return None;
        }
        let out = icon_pixels(info.hIcon);
        DestroyIcon(info.hIcon);
        out
    }
}

unsafe fn icon_pixels(icon: HICON) -> Option<Rgba> {
    unsafe {
        let mut parts: ICONINFO = std::mem::zeroed();
        if GetIconInfo(icon, &mut parts) == 0 {
            return None;
        }
        let color = (!parts.hbmColor.is_null()).then(|| bitmap_pixels(parts.hbmColor)).flatten();
        let mask = bitmap_pixels(parts.hbmMask);
        DeleteObject(parts.hbmColor as _);
        DeleteObject(parts.hbmMask as _);

        let mut img = color?;
        if img.pixels.chunks_exact(4).all(|p| p[3] == 0) {
            let mask = mask?;
            for (p, m) in img.pixels.chunks_exact_mut(4).zip(mask.pixels.chunks_exact(4)) {
                p[3] = if m[0] == 0 { 255 } else { 0 };
            }
        }
        Some(img)
    }
}

unsafe fn bitmap_pixels(bitmap: HBITMAP) -> Option<Rgba> {
    unsafe {
        let mut bm: BITMAP = std::mem::zeroed();
        if GetObjectW(bitmap as _, size_of::<BITMAP>() as i32, &mut bm as *mut _ as _) == 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(null_mut());
        let lines = GetDIBits(dc, bitmap, 0, h as u32, pixels.as_mut_ptr() as _, &mut info, DIB_RGB_COLORS);
        ReleaseDC(null_mut(), dc);
        if lines == 0 {
            return None;
        }
        pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
        Some(Rgba { pixels, width: w as u32, height: h as u32 })
    }
}

/// Windows' own window for choosing a folder. Blocks until it closes, so call it on a thread of its own.
pub fn pick_folder(owner: isize) -> Option<std::path::PathBuf> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
    init_thread();
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        dialog.SetOptions(dialog.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dialog.Show(Some(HWND(owner as _))).ok()?;
        let text = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as _));
        path.map(Into::into)
    }
}

/// Windows' own window for choosing a file, or a name to save under. `kind` is a name and a pattern like "*.pdf". Blocks like `pick_folder`.
pub fn pick_file(owner: isize, kind: (&str, &str), save_as: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FileOpenDialog, FileSaveDialog, IFileDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH};
    use windows::core::{HSTRING, PCWSTR};
    init_thread();
    let (name, pattern) = (HSTRING::from(kind.0), HSTRING::from(kind.1));
    unsafe {
        let class = if save_as.is_some() { FileSaveDialog } else { FileOpenDialog };
        let dialog: IFileDialog = CoCreateInstance(&class, None, CLSCTX_ALL).ok()?;
        dialog.SetOptions(dialog.GetOptions().ok()? | FOS_FORCEFILESYSTEM).ok()?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(pattern.as_ptr()) }]).ok()?;
        if let Some(path) = save_as {
            dialog.SetFileName(&HSTRING::from(path.file_name()?)).ok()?;
            dialog.SetDefaultExtension(&HSTRING::from(kind.1.trim_start_matches("*."))).ok()?;
            if let Some(folder) = path.parent().and_then(|p| SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(p), None).ok()) {
                let _ = dialog.SetFolder(&folder);
            }
        }
        dialog.Show(Some(HWND(owner as _))).ok()?;
        let text = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as _));
        path.map(Into::into)
    }
}

/// Picture previews where Windows has one, otherwise the large icon. The pixels have premultiplied alpha.
pub fn thumbnail(path: &str, size: u32) -> Option<Rgba> {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT};
    use windows::core::HSTRING;
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let bitmap = factory.GetImage(SIZE { cx: size as i32, cy: size as i32 }, SIIGBF_RESIZETOFIT).ok()?;
        let mut img = bitmap_pixels(bitmap.0);
        DeleteObject(bitmap.0 as _);
        if let Some(img) = &mut img {
            if img.pixels.chunks_exact(4).all(|p| p[3] == 0) {
                img.pixels.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            }
            // Pictures come back premultiplied but icons do not, and only the pixels tell them apart.
            if img.pixels.chunks_exact(4).any(|p| p[..3].iter().any(|&c| c > p[3])) {
                for p in img.pixels.chunks_exact_mut(4) {
                    let alpha = p[3] as u16;
                    p[..3].iter_mut().for_each(|c| *c = (*c as u16 * alpha / 255) as u8);
                }
            }
        }
        img
    }
}

pub struct Drive {
    pub root: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
}

/// Can block for seconds on a disconnected network drive, so never call it on the UI thread.
pub fn drives() -> Vec<Drive> {
    let bits = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| bits & (1 << i) != 0)
        .map(|i| {
            let letter = (b'A' + i) as char;
            let root = format!("{letter}:\\");
            let w = wide(&root);
            let mut name = [0u16; 261];
            let (mut free, mut total) = (0u64, 0u64);
            unsafe {
                GetVolumeInformationW(
                    w.as_ptr(), name.as_mut_ptr(), 261, null_mut(), null_mut(), null_mut(), null_mut(), 0,
                );
                GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, null_mut());
            }
            let end = name.iter().position(|&c| c == 0).unwrap_or(0);
            let volume = String::from_utf16_lossy(&name[..end]);
            let volume = if volume.is_empty() { "Local Disk".to_owned() } else { volume };
            Drive { root, label: format!("{volume} ({letter}:)"), total, free }
        })
        .collect()
}

pub fn format_time(ticks: u64) -> String {
    if ticks == 0 {
        return String::new();
    }
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        let mut t: SYSTEMTIME = std::mem::zeroed();
        FileTimeToSystemTime(&ft, &mut utc);
        SystemTimeToTzSpecificLocalTime(null(), &utc, &mut t);
        format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
    }
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 { format!("{value:.0} {}", UNITS[unit]) } else { format!("{value:.1} {}", UNITS[unit]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_have_visible_pixels() {
        for img in [folder_icon(), type_icon("txt"), path_icon("C:\\Windows\\notepad.exe")] {
            let img = img.expect("Windows returned no icon");
            assert!(img.width >= 16);
            assert!(img.pixels.chunks_exact(4).any(|p| p[3] > 0));
        }
    }

    #[test]
    fn thumbnails_are_large() {
        init_thread();
        let img = thumbnail("C:\\Windows\\notepad.exe", 128).expect("no thumbnail");
        assert_eq!(img.width.max(img.height), 128);
        assert!(img.pixels.chunks_exact(4).all(|p| p[..3].iter().all(|&c| c <= p[3])));
        assert!(img.pixels.chunks_exact(4).any(|p| p[3] > 0));
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(250 * 1024 * 1024), "250 MB");
    }
}
