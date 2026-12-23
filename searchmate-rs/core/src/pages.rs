use crate::icon::Rgba;
use std::path::Path;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::core::{HSTRING, Result};

pub struct Pdf(PdfDocument);

impl Pdf {
    pub fn open(path: &Path) -> Result<Pdf> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
        Ok(Pdf(PdfDocument::LoadFromFileAsync(&file)?.join()?))
    }

    pub fn pages(&self) -> u32 {
        self.0.PageCount().unwrap_or(0)
    }

    pub fn page(&self, i: u32, width: u32) -> Option<Rgba> {
        let png = self.page_png(i, width).ok()?;
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
        let mut reader = decoder.read_info().ok()?;
        let mut pixels = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut pixels).ok()?;
        pixels.truncate(info.buffer_size());
        (pixels.len() == (info.width * info.height * 4) as usize).then_some(Rgba { pixels, width: info.width, height: info.height })
    }

    fn page_png(&self, i: u32, width: u32) -> Result<Vec<u8>> {
        let page = self.0.GetPage(i)?;
        let stream = InMemoryRandomAccessStream::new()?;
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth(width)?;
        page.RenderWithOptionsToStreamAsync(&stream, &options)?.join()?;
        let size = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut data = vec![0; size as usize];
        reader.ReadBytes(&mut data)?;
        Ok(data)
    }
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
        drop(pdf);
        std::fs::remove_file(file).unwrap();
    }
}
