use crate::icon::Rgba;
use crate::shell::wide;
use std::path::{Path, PathBuf};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, w};
use windows_sys::Win32::UI::Shell::StrCmpLogicalW;

/// Files that get zoom and the keys to the next picture.
pub const KINDS: [&str; 14] = ["png", "jpg", "jpeg", "jpe", "jfif", "gif", "bmp", "webp", "tif", "tiff", "heic", "heif", "avif", "ico"];
const GENERIC_READ: u32 = 0x8000_0000;
/// About 160 MB of pixels.
const MOST_PIXELS: f64 = 40e6;

pub struct Photo {
    /// Premultiplied, turned the way the camera was held.
    pub image: Rgba,
    /// The size of the picture in the file, turned the same way.
    pub full: (u32, u32),
}

pub fn is_photo(path: &Path) -> bool {
    path.extension().is_some_and(|e| KINDS.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// Every photo in the same folder, in the order that Windows sorts names.
pub fn beside(path: &Path) -> Vec<PathBuf> {
    let files = path.parent().and_then(|p| std::fs::read_dir(p).ok()).into_iter().flatten().flatten();
    let mut found: Vec<(Vec<u16>, PathBuf)> =
        files.map(|f| f.path()).filter(|p| is_photo(p)).map(|p| (wide(&p.file_name().unwrap_or_default().to_string_lossy()), p)).collect();
    found.sort_by(|a, b| unsafe { StrCmpLogicalW(a.0.as_ptr(), b.0.as_ptr()) }.cmp(&0));
    found.into_iter().map(|f| f.1).collect()
}

/// `fit` gets the full size and gives the width that will be shown. `turns` are quarter turns to the right.
pub fn load(path: &Path, turns: u8, fit: impl Fn((u32, u32)) -> u32) -> windows::core::Result<Photo> {
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let access = windows::Win32::Foundation::GENERIC_ACCESS_RIGHTS(GENERIC_READ);
        let decoder = factory.CreateDecoderFromFilename(&HSTRING::from(path), None, access, WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(largest(&decoder)?)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        let turn = turned(camera_turn(&frame), turns);
        let sideways = turn.0 & 1 == 1;
        let full = if sideways { (h, w) } else { (w, h) };

        let most = (MOST_PIXELS / (w as f64 * h as f64)).sqrt().min(1.0);
        let scale = (fit(full) as f64 / full.0 as f64).min(most);
        let small = |n: u32| ((n as f64 * scale).round() as u32).max(1);
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&frame, small(w), small(h), WICBitmapInterpolationModeFant)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        // Turning reads its source many times over, so the pixels have to be in memory by then.
        let ready = factory.CreateBitmapFromSource(&converter, WICBitmapCacheOnLoad)?;
        let rotator = factory.CreateBitmapFlipRotator()?;
        rotator.Initialize(&ready, turn)?;
        let (mut width, mut height) = (0, 0);
        rotator.GetSize(&mut width, &mut height)?;
        let mut pixels = vec![0; width as usize * height as usize * 4];
        rotator.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
        Ok(Photo { image: Rgba { pixels, width, height }, full })
    }
}

/// Icon files hold the same picture in many sizes.
unsafe fn largest(decoder: &IWICBitmapDecoder) -> windows::core::Result<u32> {
    unsafe {
        if decoder.GetContainerFormat()? != GUID_ContainerFormatIco {
            return Ok(0);
        }
        let size = |i: u32| {
            let (mut w, mut h) = (0, 0);
            decoder.GetFrame(i).and_then(|f| f.GetSize(&mut w, &mut h)).map_or(0, |_| w * h)
        };
        Ok((0..decoder.GetFrameCount()?).max_by_key(|&i| size(i)).unwrap_or(0))
    }
}

unsafe fn camera_turn(frame: &IWICBitmapFrameDecode) -> u16 {
    unsafe {
        let Ok(about) = frame.GetMetadataQueryReader() else { return 1 };
        [w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}")]
            .into_iter()
            .find_map(|name| {
                let mut value = PROPVARIANT::default();
                about.GetMetadataByName(name, &mut value).ok()?;
                u16::try_from(&value).ok()
            })
            .unwrap_or(1)
    }
}

/// The numbers are the ones that cameras write. Windows flips after it turns.
fn turned(camera: u16, more: u8) -> WICBitmapTransformOptions {
    let (turn, flip) = match camera {
        2 => (0, true),
        3 => (2, false),
        4 => (2, true),
        5 => (1, true),
        6 => (1, false),
        7 => (3, true),
        8 => (3, false),
        _ => (0, false),
    };
    let turn = (turn + if flip { 4 - more as i32 % 4 } else { more as i32 }) % 4;
    WICBitmapTransformOptions(turn | if flip { WICBitmapTransformFlipHorizontal.0 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("sm-photo-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// Left half red, right half blue, and the top row white.
    fn save(path: &Path) {
        let mut data = Vec::new();
        for y in 0..20 {
            for x in 0..40 {
                data.extend(if y == 0 { [255, 255, 255] } else if x < 20 { [255, 0, 0] } else { [0, 0, 255] });
            }
        }
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), 40, 20);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&data).unwrap();
    }

    fn at(p: &Photo, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * p.image.width + x) * 4) as usize;
        p.image.pixels[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn loads_turns_and_shrinks() {
        crate::shell::init_thread();
        let folder = picture("load");
        let file = folder.join("a.png");
        save(&file);
        let p = load(&file, 0, |full| full.0).unwrap();
        assert_eq!((p.full, at(&p, 5, 10), at(&p, 35, 10)), ((40, 20), [255, 0, 0, 255], [0, 0, 255, 255]));
        let p = load(&file, 1, |full| full.0).unwrap();
        assert_eq!((p.full, at(&p, 10, 5), at(&p, 10, 35), at(&p, 19, 5)), ((20, 40), [255, 0, 0, 255], [0, 0, 255, 255], [255; 4]));
        let p = load(&file, 0, |_| 20).unwrap();
        assert_eq!((p.full, p.image.width, p.image.height), ((40, 20), 20, 10));
        assert!(load(&folder.join("missing.png"), 0, |f| f.0).is_err());
        std::fs::write(folder.join("bad.png"), "not a picture").unwrap();
        assert!(load(&folder.join("bad.png"), 0, |f| f.0).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn photos_beside_are_in_the_order_of_windows() {
        let folder = picture("order");
        for name in ["b10.png", "b2.JPG", "a.webp", "notes.txt"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let names: Vec<_> = beside(&folder.join("b2.JPG")).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.webp", "b2.JPG", "b10.png"]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_mirrored_photo_still_turns_to_the_right() {
        assert_eq!(turned(6, 0).0, 1);
        assert_eq!(turned(6, 1).0, 2);
        assert_eq!(turned(2, 1).0, 3 | WICBitmapTransformFlipHorizontal.0);
    }
}
