use crate::pages::{Pdf, Sheet};
use std::path::Path;
use windows::Win32::Foundation::{GlobalFree, HWND};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps, HALFTONE, HDC, HORZRES, LOGPIXELSX, SRCCOPY, SetStretchBltMode,
    StretchDIBits, VERTRES,
};
use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::Win32::UI::Controls::Dialogs::{
    PD_ALLPAGES, PD_NOSELECTION, PD_PAGENUMS, PD_RETURNDC, PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGW, PrintDlgW,
};
use windows::core::{HSTRING, PCWSTR};

/// Finer than this is hard to see on paper, and a page would take hundreds of megabytes.
const MOST_DOTS: f32 = 300.0;

#[derive(Debug, PartialEq)]
pub enum Printed {
    Done,
    Cancelled,
    Failed,
}

/// Shows the Windows print window, and waits until everything went to the printer.
pub fn ask(owner: isize, path: &Path, password: &str) -> Printed {
    let Ok(pdf) = Pdf::unlock(path, password) else { return Printed::Failed };
    let last = pdf.pages().min(u16::MAX as u32) as u16;
    let mut dialog = PRINTDLGW {
        lStructSize: size_of::<PRINTDLGW>() as u32,
        hwndOwner: HWND(owner as _),
        Flags: PD_ALLPAGES | PD_NOSELECTION | PD_RETURNDC | PD_USEDEVMODECOPIESANDCOLLATE,
        nFromPage: 1,
        nToPage: last,
        nMinPage: 1,
        nMaxPage: last,
        nCopies: 1,
        ..Default::default()
    };
    unsafe {
        let picked = PrintDlgW(&mut dialog).as_bool();
        let _ = GlobalFree(Some(dialog.hDevMode));
        let _ = GlobalFree(Some(dialog.hDevNames));
        if !picked || dialog.hDC.is_invalid() {
            return Printed::Cancelled;
        }
        let (from, to) = if dialog.Flags.contains(PD_PAGENUMS) { (dialog.nFromPage, dialog.nToPage) } else { (1, last) };
        let pages = from.min(to).max(1) as u32 - 1..to.max(from).min(last) as u32;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let done = pages_to(dialog.hDC, &pdf, pages, &name, None);
        let _ = DeleteDC(dialog.hDC);
        if done { Printed::Done } else { Printed::Failed }
    }
}

fn pages_to(dc: HDC, pdf: &Pdf, pages: std::ops::Range<u32>, name: &str, file: Option<&Path>) -> bool {
    let (name, file) = (HSTRING::from(name), file.map(HSTRING::from));
    let about = DOCINFOW {
        cbSize: size_of::<DOCINFOW>() as i32,
        lpszDocName: PCWSTR(name.as_ptr()),
        lpszOutput: file.as_ref().map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr())),
        ..Default::default()
    };
    unsafe {
        if StartDocW(dc, &about) <= 0 {
            return false;
        }
        for i in pages {
            if StartPage(dc) <= 0 || !draw(dc, pdf, i) || EndPage(dc) <= 0 {
                AbortDoc(dc);
                return false;
            }
        }
        EndDoc(dc) > 0
    }
}

/// Real size if that fits the paper, smaller if not, in the middle, and turned when the paper lies the other way.
fn draw(dc: HDC, pdf: &Pdf, i: u32) -> bool {
    let (room_w, room_h, dots) = unsafe { (GetDeviceCaps(Some(dc), HORZRES), GetDeviceCaps(Some(dc), VERTRES), GetDeviceCaps(Some(dc), LOGPIXELSX)) };
    let Some((w, h)) = pdf.size(i) else { return false };
    let turn = (w > h) != (room_w > room_h);
    let (paper_w, paper_h) = if turn { (h, w) } else { (w, h) };
    let real = dots as f32 / 96.0;
    let scale = real.min(room_w as f32 / paper_w).min(room_h as f32 / paper_h);
    let sharp = w * scale * (MOST_DOTS / dots as f32).min(1.0);
    let Some(sheet) = pdf.sheet(i, (sharp.round() as u32).max(1)) else { return false };
    let sheet = if turn { turned(&sheet) } else { sheet };
    let (to_w, to_h) = ((paper_w * scale).round() as i32, (paper_h * scale).round() as i32);
    let rows = to_rows(&sheet);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sheet.width as i32,
            biHeight: -(sheet.height as i32),
            biPlanes: 1,
            biBitCount: 24,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        SetStretchBltMode(dc, HALFTONE);
        let (x, y) = ((room_w - to_w) / 2, (room_h - to_h) / 2);
        let (from_w, from_h) = (sheet.width as i32, sheet.height as i32);
        StretchDIBits(dc, x, y, to_w, to_h, 0, 0, from_w, from_h, Some(rows.as_ptr() as _), &info, DIB_RGB_COLORS, SRCCOPY) > 0
    }
}

/// Windows wants blue first, and rows that end at a multiple of four bytes.
fn to_rows(sheet: &Sheet) -> Vec<u8> {
    let row = sheet.width as usize * 3;
    let mut out = Vec::with_capacity(row.next_multiple_of(4) * sheet.height as usize);
    for line in sheet.pixels.chunks_exact(row) {
        out.extend(line.chunks_exact(3).flat_map(|p| [p[2], p[1], p[0]]));
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn turned(sheet: &Sheet) -> Sheet {
    let (w, h) = (sheet.width as usize, sheet.height as usize);
    let mut pixels = Vec::with_capacity(sheet.pixels.len());
    for x in 0..w {
        for y in (0..h).rev() {
            let at = (y * w + x) * 3;
            pixels.extend_from_slice(&sheet.pixels[at..at + 3]);
        }
    }
    Sheet { pixels, width: sheet.height, height: sheet.width }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::CreateDCW;
    use windows::core::w;

    #[test]
    fn turns_a_page() {
        let sheet = Sheet { pixels: vec![1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 5, 5, 6, 6, 6], width: 3, height: 2 };
        let turned = turned(&sheet);
        assert_eq!((turned.width, turned.height), (2, 3));
        assert_eq!(turned.pixels.iter().step_by(3).copied().collect::<Vec<_>>(), [4, 1, 5, 2, 6, 3]);
        assert_eq!(to_rows(&turned).len(), 8 * 3);
    }

    #[test]
    fn prints_to_a_file() {
        crate::shell::init_thread();
        let (from, to) = ["from", "to"].map(|n| std::env::temp_dir().join(format!("sm-print-{n}-{}.pdf", std::process::id()))).into();
        std::fs::write(&from, crate::pages::sample("On paper")).unwrap();
        let pdf = Pdf::unlock(&from, "").unwrap();
        let dc = unsafe { CreateDCW(w!("WINSPOOL"), w!("Microsoft Print to PDF"), None, None) };
        if dc.is_invalid() {
            return;
        }
        assert!(pages_to(dc, &pdf, 0..1, "test", Some(&to)));
        let _ = unsafe { DeleteDC(dc) };
        let started = std::time::Instant::now();
        let printed = loop {
            if let Ok(pdf) = Pdf::unlock(&to, "") {
                break pdf;
            }
            assert!(started.elapsed().as_secs() < 30, "the printer made no file");
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        assert_eq!(printed.pages(), 1);
        let sheet = printed.sheet(0, 600).unwrap();
        assert!(sheet.pixels.iter().any(|p| *p < 100) && sheet.pixels.iter().any(|p| *p > 250));
        drop((pdf, printed));
        let _ = std::fs::remove_file(from);
        let _ = std::fs::remove_file(to);
    }
}
