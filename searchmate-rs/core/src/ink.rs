//! Signatures: drawn with the mouse, typed in a handwriting font, or taken from a photo of paper.

use crate::pen::Picture;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

/// Drawn this many times larger and then averaged, for smooth edges.
const FINER: i32 = 3;
const PEN: i32 = 7;
pub const COLOR: [u8; 3] = [18, 32, 110];
/// Paper in a photo is rarely quite white, and ink rarely quite black.
const PAPER: f32 = 175.0;
const INK: f32 = 90.0;

/// The signature that was used last.
pub fn kept() -> Option<PathBuf> {
    Some(crate::config::dir()?.join("signature.png"))
}

/// Black on white, `draw` gets the size to fill.
fn draw(wide: i32, high: i32, draw: impl FnOnce(HDC, i32, i32)) -> Option<Picture> {
    let (w, h) = (wide * FINER, high * FINER);
    let mut gray = vec![0u8; (wide * high) as usize];
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let before = SelectObject(dc, bitmap);
        FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, GetStockObject(WHITE_BRUSH));
        draw(dc, w, h);
        GdiFlush();
        let pixels = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        for (i, out) in gray.iter_mut().enumerate() {
            let (x, y) = (i as i32 % wide * FINER, i as i32 / wide * FINER);
            let spots = (0..FINER * FINER).map(|n| pixels[(((y + n / FINER) * w + x + n % FINER) * 4) as usize] as i32);
            *out = 255 - (spots.sum::<i32>() / (FINER * FINER)) as u8;
        }
        SelectObject(dc, before);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
    trim(&gray, wide as usize, COLOR)
}

/// `solid` tells how much ink each spot has. The empty edges go.
fn trim(solid: &[u8], wide: usize, color: [u8; 3]) -> Option<Picture> {
    let inked = |i: &usize| solid[*i] > 24;
    let spots: Vec<usize> = (0..solid.len()).filter(inked).collect();
    let (top, bottom) = (spots.first()? / wide, spots.last()? / wide);
    let (left, right) = (spots.iter().map(|i| i % wide).min()?, spots.iter().map(|i| i % wide).max()?);
    let row = |y: usize| solid[y * wide + left..=y * wide + right].iter().flat_map(|a| [color[0], color[1], color[2], *a]);
    let pixels = (top..=bottom).flat_map(row).collect();
    Some(Picture { pixels, width: (right - left + 1) as u32, height: (bottom - top + 1) as u32 })
}

/// Lines through points, each from 0 to 1 over the box they were drawn in, which is `shape` times as wide as high.
pub fn drawn(lines: &[Vec<(f32, f32)>], shape: f32) -> Option<Picture> {
    let high = 400;
    let wide = (high as f32 * shape) as i32;
    draw(wide, high, |dc, w, h| unsafe {
        let ink = LOGBRUSH { lbStyle: BS_SOLID, lbColor: 0, lbHatch: 0 };
        let pen = ExtCreatePen((PS_GEOMETRIC | PS_ENDCAP_ROUND | PS_JOIN_ROUND) as u32, (PEN * FINER) as u32, &ink, 0, std::ptr::null());
        let before = SelectObject(dc, pen);
        for line in lines {
            let place = |p: &(f32, f32)| ((p.0 * w as f32) as i32, (p.1 * h as f32) as i32);
            let Some((x, y)) = line.first().map(place) else { continue };
            MoveToEx(dc, x, y, std::ptr::null_mut());
            // Halfway points as the ends of curves make the corners of a fast hand round.
            for pair in line.windows(2) {
                let ((ax, ay), (bx, by)) = (place(&pair[0]), place(&pair[1]));
                let mut now = std::mem::zeroed();
                GetCurrentPositionEx(dc, &mut now);
                let point = |x, y| windows_sys::Win32::Foundation::POINT { x, y };
                let (mx, my) = ((ax + bx) / 2, (ay + by) / 2);
                let toward = |from: i32, to: i32| from + (to - from) * 2 / 3;
                let curve = [point(toward(now.x, ax), toward(now.y, ay)), point(toward(mx, ax), toward(my, ay)), point(mx, my)];
                PolyBezierTo(dc, curve.as_ptr(), 3);
            }
            let (x, y) = line.last().map(place).unwrap_or((x, y));
            LineTo(dc, x + (line.len() == 1) as i32, y);
        }
        SelectObject(dc, before);
        DeleteObject(pen);
    })
}

pub fn typed(name: &str) -> Option<Picture> {
    let name: Vec<u16> = name.trim().encode_utf16().take(80).collect();
    if name.is_empty() {
        return None;
    }
    let wide = 160 * name.len() as i32 + 400;
    draw(wide.min(6000), 480, |dc, w, h| unsafe {
        let family: Vec<u16> = "Segoe Script\0".encode_utf16().collect();
        let font = CreateFontW(-220 * FINER, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, ANTIALIASED_QUALITY as u32, 0, family.as_ptr());
        let before = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        let mut area = RECT { left: 100 * FINER, top: 0, right: w, bottom: h };
        DrawTextW(dc, name.as_ptr(), name.len() as i32, &mut area, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        SelectObject(dc, before);
        DeleteObject(font);
    })
}

/// Takes the paper away from a photo or scan. A picture that is see-through already stays as it is.
pub fn from_photo(photo: &Picture) -> Option<Picture> {
    let clear = photo.pixels.chunks_exact(4).filter(|p| p[3] < 128).count();
    if clear * 10 > photo.pixels.len() / 4 {
        return Some(Picture { pixels: photo.pixels.clone(), ..*photo });
    }
    let ink = |p: &[u8]| {
        let light = p[0] as f32 * 0.3 + p[1] as f32 * 0.59 + p[2] as f32 * 0.11;
        ((PAPER - light) / (PAPER - INK) * 255.0).clamp(0.0, 255.0) as u8
    };
    let solid: Vec<u8> = photo.pixels.chunks_exact(4).map(ink).collect();
    trim(&solid, photo.width as usize, COLOR)
}

pub fn save(picture: &Picture, to: &Path) -> bool {
    let write = || -> Option<()> {
        std::fs::create_dir_all(to.parent()?).ok()?;
        let mut encoder = png::Encoder::new(BufWriter::new(std::fs::File::create(to).ok()?), picture.width, picture.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&picture.pixels).ok()?;
        writer.finish().ok()
    };
    write().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_signatures() {
        let line = vec![(0.2, 0.5), (0.4, 0.3), (0.6, 0.7), (0.8, 0.5)];
        let picture = drawn(&[line], 3.0).unwrap();
        assert!(picture.width > 650 && picture.width < 800, "{}", picture.width);
        assert_eq!(picture.pixels.len(), (picture.width * picture.height * 4) as usize);
        assert!(typed("Sam Doe").is_some_and(|p| p.width > p.height));
        assert!(drawn(&[], 3.0).is_none() && typed("  ").is_none());
    }

    #[test]
    fn takes_the_paper_away() {
        let mut photo = Picture { pixels: [200, 198, 190, 255].repeat(100), width: 10, height: 10 };
        for i in [33, 34, 35, 44] {
            photo.pixels[i * 4..i * 4 + 3].fill(20);
        }
        let ink = from_photo(&photo).unwrap();
        assert_eq!((ink.width, ink.height), (3, 2));
        assert_eq!([ink.pixels[3], ink.pixels[15]], [255, 0]);
    }
}
