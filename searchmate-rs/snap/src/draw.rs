use crate::shot::{Area, Canvas};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::core::GUID;

const PNG: GUID = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
const FORMAT_32_RGB: i32 = 0x22009;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn start() -> bool {
    let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    let mut token = 0;
    unsafe { GdiplusStartup(&mut token, &input, null_mut()) == 0 }
}

pub fn has_font(name: &str) -> bool {
    let mut family = null_mut();
    unsafe {
        let found = GdipCreateFontFamilyFromName(wide(name).as_ptr(), null_mut(), &mut family) == 0;
        if found {
            GdipDeleteFontFamily(family);
        }
        found
    }
}

fn with_font(name: &str, size: f32, with: impl FnOnce(*mut GpFont)) {
    let (mut family, mut font) = (null_mut(), null_mut());
    unsafe {
        if GdipCreateFontFamilyFromName(wide(name).as_ptr(), null_mut(), &mut family) == 0 {
            GdipCreateFont(family, size, 0, UnitPixel, &mut font);
            with(font);
            GdipDeleteFont(font);
            GdipDeleteFontFamily(family);
        }
    }
}

/// Smooth lines and text on a device context.
pub struct Painter(*mut GpGraphics);

impl Painter {
    pub fn on(dc: HDC) -> Painter {
        let mut g = null_mut();
        unsafe {
            GdipCreateFromHDC(dc, &mut g);
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(g, TextRenderingHintAntiAlias);
        }
        Painter(g)
    }

    pub fn only(&self, a: Area) {
        unsafe { GdipSetClipRectI(self.0, a.x, a.y, a.w, a.h, CombineModeReplace) };
    }

    pub fn fill(&self, a: Area, color: u32) {
        unsafe {
            let mut brush = null_mut();
            GdipCreateSolidFill(color, &mut brush);
            // Smooth edges would let the picture below shine through between two parts side by side.
            GdipSetSmoothingMode(self.0, SmoothingModeNone);
            GdipFillRectangleI(self.0, brush.cast(), a.x, a.y, a.w, a.h);
            GdipSetSmoothingMode(self.0, SmoothingModeAntiAlias);
            GdipDeleteBrush(brush.cast());
        }
    }

    pub fn round(&self, a: Area, r: i32, color: u32) {
        let (d, x, y) = (r * 2, a.x + a.w - r * 2 - 1, a.y + a.h - r * 2 - 1);
        unsafe {
            let (mut path, mut brush) = (null_mut(), null_mut());
            GdipCreatePath(FillModeAlternate, &mut path);
            for (x, y, from) in [(a.x, a.y, 180.0), (x, a.y, 270.0), (x, y, 0.0), (a.x, y, 90.0)] {
                GdipAddPathArcI(path, x, y, d, d, from, 90.0);
            }
            GdipClosePathFigure(path);
            GdipCreateSolidFill(color, &mut brush);
            GdipFillPath(self.0, brush.cast(), path);
            GdipDeleteBrush(brush.cast());
            GdipDeletePath(path);
        }
    }

    fn pen(&self, color: u32, width: f32, then: impl FnOnce(*mut GpPen)) {
        unsafe {
            let mut pen = null_mut();
            GdipCreatePen1(color, width, UnitPixel, &mut pen);
            GdipSetPenLineJoin(pen, LineJoinRound);
            GdipSetPenStartCap(pen, LineCapRound);
            GdipSetPenEndCap(pen, LineCapRound);
            then(pen);
            GdipDeletePen(pen);
        }
    }

    pub fn frame(&self, a: Area, color: u32, width: f32) {
        self.pen(color, width, |pen| unsafe {
            GdipDrawRectangleI(self.0, pen, a.x, a.y, a.w, a.h);
        });
    }

    pub fn line(&self, points: &[(i32, i32)], color: u32, width: f32) {
        let points: Vec<Point> = points.iter().map(|&(x, y)| Point { X: x, Y: y }).collect();
        self.pen(color, width, |pen| unsafe {
            GdipDrawLinesI(self.0, pen, points.as_ptr(), points.len() as i32);
        });
    }

    pub fn arrow(&self, from: (i32, i32), to: (i32, i32), color: u32, width: f32) {
        let (dx, dy) = ((to.0 - from.0) as f32, (to.1 - from.1) as f32);
        let long = dx.hypot(dy).max(1.0);
        let (ux, uy) = (dx / long, dy / long);
        let head = (width * 4.5).min(long);
        let at = |back: f32, side: f32| Point {
            X: (to.0 as f32 - ux * back - uy * side) as i32,
            Y: (to.1 as f32 - uy * back + ux * side) as i32,
        };
        let neck = at(head * 0.8, 0.0);
        self.line(&[from, (neck.X, neck.Y)], color, width);
        let tip = [at(0.0, 0.0), at(head, head * 0.5), at(head, -head * 0.5)];
        unsafe {
            let mut brush = null_mut();
            GdipCreateSolidFill(color, &mut brush);
            GdipFillPolygonI(self.0, brush.cast(), tip.as_ptr(), 3, FillModeAlternate);
            GdipDeleteBrush(brush.cast());
        }
    }

    pub fn text(&self, s: &str, font: &str, size: f32, (x, y): (i32, i32), color: u32) {
        let place = RectF { X: x as f32, Y: y as f32, Width: 0.0, Height: 0.0 };
        with_font(font, size, |font| unsafe {
            let mut brush = null_mut();
            GdipCreateSolidFill(color, &mut brush);
            GdipDrawString(self.0, wide(s).as_ptr(), -1, font, &place, null(), brush.cast());
            GdipDeleteBrush(brush.cast());
        });
    }

    pub fn measure(&self, s: &str, font: &str, size: f32) -> (f32, f32) {
        let mut took = RectF::default();
        with_font(font, size, |font| unsafe {
            GdipMeasureString(self.0, wide(s).as_ptr(), -1, font, &RectF::default(), null(), &mut took, null_mut(), null_mut());
        });
        (took.Width, took.Height)
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        unsafe { GdipDeleteGraphics(self.0) };
    }
}

pub fn save(picture: &Canvas, path: &Path) -> bool {
    let name = wide(&path.to_string_lossy());
    let bits = picture.pixels().as_ptr() as *const u8;
    unsafe {
        let mut image = null_mut();
        if GdipCreateBitmapFromScan0(picture.w, picture.h, picture.w * 4, FORMAT_32_RGB, bits, &mut image) != 0 {
            return false;
        }
        let ok = GdipSaveImageToFile(image.cast(), name.as_ptr(), &PNG, null()) == 0;
        GdipDisposeImage(image.cast());
        ok
    }
}
