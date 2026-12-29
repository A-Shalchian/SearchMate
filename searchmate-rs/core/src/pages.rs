use crate::icon::Rgba;
use std::path::Path;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::core::{GUID, HRESULT, HSTRING, Result};

/// Windows saves pages as PNG if nothing else is asked for, and packing and unpacking that takes most of the time.
const AS_BMP: GUID = GUID::from_u128(0x69be8bb4_d66d_47c8_865a_ed1589433782);
const WRONG_PASSWORD: HRESULT = HRESULT(0x8007052Bu32 as i32);

pub struct Pdf(PdfDocument);

/// Rows from top to bottom, with red, green and blue for each pixel.
pub struct Sheet {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    NeedsPassword,
    Damaged,
}

impl Pdf {
    pub fn open(path: &Path) -> Result<Pdf> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
        Ok(Pdf(PdfDocument::LoadFromFileAsync(&file)?.join()?))
    }

    pub fn unlock(path: &Path, password: &str) -> std::result::Result<Pdf, Refused> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path)).and_then(|f| f.join());
        let opened = file.and_then(|f| PdfDocument::LoadFromFileWithPasswordAsync(&f, &HSTRING::from(password))?.join());
        opened.map(Pdf).map_err(|e| if e.code() == WRONG_PASSWORD { Refused::NeedsPassword } else { Refused::Damaged })
    }

    /// Width and height at 96 dots per inch.
    pub fn size(&self, i: u32) -> Option<(f32, f32)> {
        let size = self.0.GetPage(i).and_then(|p| p.Size()).ok()?;
        (size.Width > 0.0 && size.Height > 0.0).then_some((size.Width, size.Height))
    }

    pub fn sheet(&self, i: u32, width: u32) -> Option<Sheet> {
        from_bmp(&self.page_file(i, width, Some(AS_BMP)).ok()?)
    }

    pub fn pages(&self) -> u32 {
        self.0.PageCount().unwrap_or(0)
    }

    pub fn page(&self, i: u32, width: u32) -> Option<Rgba> {
        let png = self.page_file(i, width, None).ok()?;
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
        let mut reader = decoder.read_info().ok()?;
        let mut pixels = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut pixels).ok()?;
        pixels.truncate(info.buffer_size());
        (pixels.len() == (info.width * info.height * 4) as usize).then_some(Rgba { pixels, width: info.width, height: info.height })
    }

    fn page_file(&self, i: u32, width: u32, kind: Option<GUID>) -> Result<Vec<u8>> {
        let page = self.0.GetPage(i)?;
        let stream = InMemoryRandomAccessStream::new()?;
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth(width)?;
        if let Some(kind) = kind {
            options.SetBitmapEncoderId(kind)?;
        }
        page.RenderWithOptionsToStreamAsync(&stream, &options)?.join()?;
        let size = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut data = vec![0; size as usize];
        reader.ReadBytes(&mut data)?;
        Ok(data)
    }
}

fn from_bmp(file: &[u8]) -> Option<Sheet> {
    let number = |at: usize| Some(i32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?));
    let (start, width, height) = (number(10)? as usize, number(18)?, number(22)?);
    let bytes = match u16::from_le_bytes(file.get(28..30)?.try_into().ok()?) {
        24 => 3,
        32 => 4,
        _ => return None,
    };
    let (w, h) = (usize::try_from(width).ok().filter(|w| *w > 0)?, height.unsigned_abs() as usize);
    let row = (w * bytes).next_multiple_of(4);
    let data = file.get(start..start.checked_add(row.checked_mul(h)?)?)?;
    let mut pixels = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let from = if height > 0 { h - 1 - y } else { y } * row;
        pixels.extend(data[from..from + w * bytes].chunks_exact(bytes).flat_map(|p| [p[2], p[1], p[0]]));
    }
    Some(Sheet { pixels, width: w as u32, height: h as u32 })
}

/// Three bytes for each pixel, as a PNG file.
pub fn png(pixels: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(pixels).ok()?;
    writer.finish().ok()?;
    Some(out)
}

#[cfg(test)]
pub fn sample(words: &str) -> Vec<u8> {
    let text = format!("BT /F1 24 Tf 50 100 Td ({words}) Tj ET");
    let parts = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut starts = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        starts.push(out.len());
        out += &format!("{} 0 obj\n{part}\nendobj\n", i + 1);
    }
    let table = out.len();
    out += &format!("xref\n0 {}\n0000000000 65535 f \n", parts.len() + 1);
    starts.iter().for_each(|at| out += &format!("{at:010} 00000 n \n"));
    out += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", parts.len() + 1);
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_a_page() {
        crate::shell::init_thread();
        let file = std::env::temp_dir().join(format!("sm-page-{}.pdf", std::process::id()));
        std::fs::write(&file, sample("Hello")).unwrap();
        let pdf = Pdf::open(&file).unwrap();
        assert_eq!(pdf.pages(), 1);
        let page = pdf.page(0, 600).unwrap();
        assert_eq!((page.width, page.height), (600, 300));
        assert!(page.pixels.chunks_exact(4).any(|p| p[0] < 100) && page.pixels.chunks_exact(4).any(|p| p[0] > 250));
        let size = pdf.size(0).unwrap();
        assert!((size.0 - 533.33).abs() < 0.01 && (size.1 - 266.67).abs() < 0.01, "{size:?}");
        let sheet = pdf.sheet(0, 600).unwrap();
        assert_eq!((sheet.width, sheet.height, sheet.pixels.len()), (600, 300, 600 * 300 * 3));
        let same = |(a, b): (&[u8], &[u8])| a[..3].iter().zip(b).all(|(a, b)| a.abs_diff(*b) < 3);
        assert!(page.pixels.chunks_exact(4).zip(sheet.pixels.chunks_exact(3)).all(same), "both ways draw the same page");
        drop(pdf);
        std::fs::remove_file(file).unwrap();
    }
}
