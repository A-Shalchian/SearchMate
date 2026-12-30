//! Windows fonts, cut down to the letters that are used, to write new text into a PDF.

use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use std::collections::BTreeMap;
use windows_sys::Win32::Graphics::Gdi::*;

const SIZE: i32 = 2048;
/// GetFontData's answer when a font lacks a table.
const NONE: u32 = u32::MAX;

pub struct Glyph {
    pub id: u16,
    /// As a part of the letter size.
    pub width: f64,
    pub text: String,
}

pub struct Face {
    dc: HDC,
    font: HFONT,
    before: HGDIOBJ,
    pub family: String,
}

impl Drop for Face {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            DeleteObject(self.font);
            DeleteDC(self.dc);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn exists(family: &str) -> bool {
    !family.is_empty() && Face::open(family, false, false).is_some()
}

impl Face {
    /// None when Windows does not have the font, or it can't be put into a PDF.
    pub fn open(family: &str, bold: bool, slanted: bool) -> Option<Face> {
        let face = unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let weight = if bold { 700 } else { 400 };
            let font = CreateFontW(-SIZE, 0, 0, 0, weight, slanted as u32, 0, 0, DEFAULT_CHARSET as u32, OUT_TT_ONLY_PRECIS as u32, 0, 0, 0, wide(family).as_ptr());
            Face { dc, font, before: SelectObject(dc, font), family: family.to_owned() }
        };
        let mut name = [0u16; 64];
        let long = unsafe { GetTextFaceW(face.dc, 64, name.as_mut_ptr()) };
        let name = String::from_utf16_lossy(&name[..(long.max(1) - 1) as usize]);
        let rules = face.table(b"OS/2").and_then(|t| Some(u16::from_be_bytes([*t.get(8)?, *t.get(9)?]))).unwrap_or(0);
        (name.eq_ignore_ascii_case(family) && face.table(b"glyf").is_some() && rules & 0xF != 2).then_some(face)
    }

    /// The font, or a common one when it lacks some of the letters.
    pub fn for_text(family: &str, bold: bool, slanted: bool, text: &str) -> Option<(Face, Vec<Glyph>)> {
        const OTHERS: [&str; 8] =
            ["Arial", "Segoe UI", "Segoe UI Symbol", "Microsoft YaHei", "Yu Gothic", "Malgun Gothic", "Microsoft JhengHei", "Nirmala UI"];
        [family].iter().chain(&OTHERS).find_map(|family| {
            let face = Face::open(family, bold, slanted)?;
            let glyphs = face.set(text)?;
            Some((face, glyphs))
        })
    }

    fn table(&self, tag: &[u8; 4]) -> Option<Vec<u8>> {
        let tag = u32::from_le_bytes(*tag);
        unsafe {
            let long = GetFontData(self.dc, tag, 0, std::ptr::null_mut(), 0);
            if long == NONE || long == 0 {
                return None;
            }
            let mut data = vec![0; long as usize];
            (GetFontData(self.dc, tag, 0, data.as_mut_ptr().cast(), long) == long).then_some(data)
        }
    }

    /// The width that the font itself gives a shape, as a part of the letter size.
    pub fn width(&self, id: u16) -> f64 {
        let read = |table: &[u8], at: usize| table.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as f64);
        let width = || {
            let long = read(&self.table(b"hhea")?, 34)?.max(1.0) as u16;
            Some(read(&self.table(b"hmtx")?, id.min(long - 1) as usize * 4)? / read(&self.table(b"head")?, 18)?.max(1.0))
        };
        width().unwrap_or(0.0)
    }

    /// The shapes from left to right, joined where the script asks for it. None when one is missing.
    pub fn set(&self, text: &str) -> Option<Vec<Glyph>> {
        let units: Vec<u16> = text.encode_utf16().collect();
        if units.is_empty() {
            return Some(Vec::new());
        }
        let count = units.len();
        let mut found = vec![0u16; count];
        let (mut order, mut widths, mut ids) = (vec![0u32; count], vec![0i32; count], vec![0u16; count]);
        let mut placed = GCP_RESULTSW {
            lStructSize: size_of::<GCP_RESULTSW>() as u32,
            lpOrder: order.as_mut_ptr(),
            lpDx: widths.as_mut_ptr(),
            lpGlyphs: ids.as_mut_ptr(),
            nGlyphs: count as u32,
            ..Default::default()
        };
        unsafe {
            GetGlyphIndicesW(self.dc, units.as_ptr(), count as i32, found.as_mut_ptr(), GGI_MARK_NONEXISTING_GLYPHS);
            if found.contains(&u16::MAX) {
                return None;
            }
            let can = GetFontLanguageInfo(self.dc);
            let flags = (GCP_REORDER | GCP_GLYPHSHAPE | GCP_LIGATE | GCP_USEKERNING) & can;
            if GetCharacterPlacementW(self.dc, units.as_ptr(), count as i32, 0, &mut placed, flags) == 0 {
                return None;
            }
        }
        let mut texts = vec![Vec::new(); placed.nGlyphs as usize];
        for (unit, at) in units.iter().zip(&order) {
            if let Some(text) = texts.get_mut(*at as usize) {
                text.push(*unit);
            }
        }
        let glyphs = texts.into_iter().enumerate();
        Some(glyphs.map(|(i, text)| Glyph { id: ids[i], width: widths[i] as f64 / SIZE as f64, text: String::from_utf16_lossy(&text) }).collect())
    }

    /// Adds the font with only these shapes. Text in it is written as two bytes for each shape.
    pub fn embed<'a>(&self, doc: &mut Document, used: impl Iterator<Item = &'a Glyph>) -> Option<ObjectId> {
        let mut texts = BTreeMap::new();
        for glyph in used {
            let text = texts.entry(glyph.id).or_insert(String::new());
            if text.is_empty() {
                text.clone_from(&glyph.text);
            }
        }
        let (head, line, metrics) = (self.table(b"head")?, self.table(b"hhea")?, self.table(b"hmtx")?);
        let unit = 1000.0 / u16::from_be_bytes([*head.get(18)?, *head.get(19)?]).max(1) as f64;
        let signed = |t: &[u8], at: usize| t.get(at..at + 2).map_or(0.0, |b| i16::from_be_bytes([b[0], b[1]]) as f64 * unit).round() as i64;
        let long = u16::from_be_bytes([*line.get(34)?, *line.get(35)?]).max(1);
        let mut widths = Vec::new();
        for id in texts.keys() {
            let at = (*id).min(long - 1) as usize * 4;
            let width = u16::from_be_bytes([*metrics.get(at)?, *metrics.get(at + 1)?]) as f64 * unit;
            widths.extend([Object::Integer(*id as i64), Object::Array(vec![Object::Real(width as f32)])]);
        }
        let program = self.cut(texts.keys().copied().collect())?;
        let name = format!("SMATEX+{}", self.family.replace(' ', ""));
        let mut program = Stream::new(dictionary! { "Length1" => program.len() as i64 }, program);
        let _ = program.compress();
        let program = doc.add_object(program);
        let about = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => Object::Name(name.clone().into_bytes()),
            "Flags" => 4,
            "FontBBox" => vec![signed(&head, 36).into(), signed(&head, 38).into(), signed(&head, 40).into(), signed(&head, 42).into()],
            "ItalicAngle" => 0,
            "Ascent" => signed(&line, 4),
            "Descent" => signed(&line, 6),
            "CapHeight" => 700,
            "StemV" => 80,
            "FontFile2" => program,
        });
        let inner = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => Object::Name(name.clone().into_bytes()),
            "CIDSystemInfo" => dictionary! { "Registry" => Object::string_literal("Adobe"), "Ordering" => Object::string_literal("Identity"), "Supplement" => 0 },
            "FontDescriptor" => about,
            "W" => widths,
            "CIDToGIDMap" => "Identity",
        });
        let mut meaning = Stream::new(Dictionary::new(), meaning(&texts).into_bytes());
        let _ = meaning.compress();
        let meaning = doc.add_object(meaning);
        Some(doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => Object::Name(name.into_bytes()),
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![inner.into()],
            "ToUnicode" => meaning,
        }))
    }

    /// The font file with all other shapes left empty, so the numbers of the shapes stay the same.
    fn cut(&self, mut keep: Vec<u16>) -> Option<Vec<u8>> {
        let (mut head, old_places, shapes) = (self.table(b"head")?, self.table(b"loca")?, self.table(b"glyf")?);
        let wide = *head.get(51)? != 0;
        let place = |i: usize| -> Option<usize> {
            if wide {
                Some(u32::from_be_bytes(old_places.get(i * 4..i * 4 + 4)?.try_into().ok()?) as usize)
            } else {
                Some(u16::from_be_bytes(old_places.get(i * 2..i * 2 + 2)?.try_into().ok()?) as usize * 2)
            }
        };
        let count = old_places.len() / if wide { 4 } else { 2 } - 1;
        let shape = |i: u16| shapes.get(place(i as usize)?..place(i as usize + 1)?);
        keep.push(0);
        let mut at = 0;
        while at < keep.len() {
            for part in shape(keep[at]).map(parts).unwrap_or_default() {
                if !keep.contains(&part) {
                    keep.push(part);
                }
            }
            at += 1;
        }
        let (mut places, mut kept) = (Vec::new(), Vec::new());
        for i in 0..count {
            places.extend((kept.len() as u32).to_be_bytes());
            if keep.contains(&(i as u16)) {
                kept.extend(shape(i as u16)?);
                kept.resize(kept.len().next_multiple_of(4), 0);
            }
        }
        places.extend((kept.len() as u32).to_be_bytes());
        head[50..52].copy_from_slice(&[0, 1]);
        head[8..12].fill(0);
        let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"glyf", kept), (b"head", head), (b"loca", places)];
        for tag in [b"cvt ", b"fpgm", b"hhea", b"hmtx", b"maxp", b"prep"] {
            tables.extend(self.table(tag).map(|t| (tag, t)));
        }
        tables.sort_by_key(|t| t.0);
        let power = tables.len().ilog2();
        let search = 16 << power;
        let mut out = vec![0, 1, 0, 0];
        for value in [tables.len() as u16, search, power as u16, tables.len() as u16 * 16 - search] {
            out.extend(value.to_be_bytes());
        }
        let mut start = 12 + tables.len() * 16;
        for (tag, data) in &tables {
            let sum = data.chunks(4).fold(0u32, |sum, c| {
                let mut word = [0; 4];
                word[..c.len()].copy_from_slice(c);
                sum.wrapping_add(u32::from_be_bytes(word))
            });
            out.extend(*tag);
            [sum, start as u32, data.len() as u32].iter().for_each(|v| out.extend(v.to_be_bytes()));
            start += data.len().next_multiple_of(4);
        }
        for (_, data) in tables {
            out.extend(data);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        Some(out)
    }
}

/// The shapes that a combined shape is made of.
fn parts(shape: &[u8]) -> Vec<u16> {
    let word = |at: usize| shape.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let mut out = Vec::new();
    if word(0).is_none_or(|contours| contours & 0x8000 == 0) {
        return out;
    }
    let mut at = 10;
    while let (Some(flags), Some(id)) = (word(at), word(at + 2)) {
        out.push(id);
        at += 4 + if flags & 1 != 0 { 4 } else { 2 };
        at += if flags & 0x8 != 0 { 2 } else if flags & 0x40 != 0 { 4 } else if flags & 0x80 != 0 { 8 } else { 0 };
        if flags & 0x20 == 0 {
            break;
        }
    }
    out
}

/// Lets programs read the text back from the shapes.
fn meaning(texts: &BTreeMap<u16, String>) -> String {
    let mut out = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    let known: Vec<_> = texts.iter().filter(|(_, text)| !text.is_empty()).collect();
    for some in known.chunks(100) {
        out += &format!("{} beginbfchar\n", some.len());
        for (id, text) in some {
            let text: String = text.encode_utf16().map(|u| format!("{u:04X}")).collect();
            out += &format!("<{id:04X}> <{text}>\n");
        }
        out += "endbfchar\n";
    }
    out + "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n"
}
