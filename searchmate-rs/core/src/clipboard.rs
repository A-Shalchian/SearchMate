use crate::fileops::{misread, plain, real};
use crate::shell::wide;
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{GlobalFree, POINT};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE};
use windows_sys::Win32::UI::Shell::{DROPFILES, DragQueryFileW};

/// Tells Windows Explorer and other apps whether the files were copied or cut.
fn effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr()) }
}

struct Open;

impl Open {
    fn new() -> Option<Open> {
        for _ in 0..10 {
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                return Some(Open);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }

    unsafe fn put(&self, format: u32, bytes: &[u8]) -> bool {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if memory.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory) as *mut u8, bytes.len());
            GlobalUnlock(memory);
            let ok = !SetClipboardData(format, memory).is_null();
            if !ok {
                GlobalFree(memory);
            }
            ok
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

pub fn set_files(paths: &[PathBuf], cut: bool) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let header = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, pt: POINT { x: 0, y: 0 }, fNC: 0, fWide: 1 };
    let mut bytes =
        unsafe { std::slice::from_raw_parts(&header as *const _ as *const u8, size_of::<DROPFILES>()) }.to_vec();
    for path in paths {
        // Other apps would take the wrong file for a name that ends in a dot. They refuse this form of it.
        let path = if misread(path) { real(path) } else { path.clone() };
        bytes.extend(path.as_os_str().encode_wide().chain(Some(0)).flat_map(u16::to_le_bytes));
    }
    bytes.extend([0, 0]);
    let effect = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };

    let Some(clipboard) = Open::new() else { return false };
    unsafe {
        EmptyClipboard();
        clipboard.put(CF_HDROP as u32, &bytes) && clipboard.put(effect_format(), &effect.to_le_bytes())
    }
}

pub fn files() -> Option<(Vec<PathBuf>, bool)> {
    let _clipboard = Open::new()?;
    unsafe {
        let drop = GetClipboardData(CF_HDROP as u32);
        if drop.is_null() {
            return None;
        }
        let count = DragQueryFileW(drop as _, u32::MAX, null_mut(), 0);
        let paths: Vec<PathBuf> = (0..count)
            .map(|i| {
                let len = DragQueryFileW(drop as _, i, null_mut(), 0) as usize;
                let mut name = vec![0u16; len + 1];
                DragQueryFileW(drop as _, i, name.as_mut_ptr(), name.len() as u32);
                let path = PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&name[..len]));
                plain(&path)
            })
            .collect();
        let effect = GetClipboardData(effect_format());
        let mut cut = false;
        if !effect.is_null() && GlobalSize(effect) >= 4 {
            cut = *(GlobalLock(effect) as *const u32) & DROPEFFECT_MOVE != 0;
            GlobalUnlock(effect);
        }
        (!paths.is_empty()).then_some((paths, cut))
    }
}

pub fn clear() {
    if let Some(_clipboard) = Open::new() {
        unsafe { EmptyClipboard() };
    }
}
