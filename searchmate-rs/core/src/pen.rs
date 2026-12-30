//! Changes PDFs: puts text and pictures on pages, and writes over text that is there.

use crate::face::{Face, Glyph};
use crate::letters::{self, Drawn, View};
use crate::written::{self, Sheet, own_resources, put};
use pdf_extract::content::{Content, Operation};
use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream, StringFormat, dictionary};
use std::collections::{BTreeMap, HashMap};

/// Of the letter size. The window shows text with the same numbers.
pub const LINE: f64 = 1.15;
pub const RISE: f64 = 0.905;
const SPACE: f64 = 0.25;

pub enum Item {
    /// The place is the left top corner, as a part of the page. The size is in points.
    Text { page: u32, x: f64, y: f64, size: f64, color: [f64; 3], text: String },
    Picture { page: u32, x: f64, y: f64, w: f64, h: f64, picture: Picture },
}

/// Four bytes for each pixel: red, green, blue and how solid it is.
pub struct Picture {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn page_id(doc: &Document, number: u32) -> Option<ObjectId> {
    doc.get_pages().get(&(number + 1)).copied()
}

fn name_for(resources: &Dictionary, kind: &[u8]) -> Vec<u8> {
    let taken = resources.get(kind).and_then(|k| k.as_dict()).ok();
    (1..).map(|i| format!("Smate{i}").into_bytes()).find(|name| taken.is_none_or(|t| !t.has(name))).unwrap_or_default()
}

fn codes(glyphs: &[Glyph]) -> Object {
    Object::String(glyphs.iter().flat_map(|g| g.id.to_be_bytes()).collect(), StringFormat::Hexadecimal)
}

fn reals(values: &[f64]) -> Vec<Object> {
    values.iter().map(|v| Object::Real(*v as f32)).collect()
}

/// Puts new things on top of the page.
pub fn place(doc: &mut Document, item: &Item) -> Result<(), String> {
    let gone = || "That page is not in this PDF any more.".to_owned();
    let (Item::Text { page, .. } | Item::Picture { page, .. }) = item;
    let page = page_id(doc, *page).ok_or_else(gone)?;
    let dict = doc.get_dictionary(page).map_err(|_| gone())?;
    let view = View::of(doc, dict).ok_or_else(gone)?;
    let mut resources = own_resources(doc, written::inherited(doc, dict, b"Resources"));
    let mut steps = Vec::new();
    let mut step = |name: &str, values: Vec<Object>| steps.push(Operation::new(name, values));
    step("q", vec![]);
    match item {
        Item::Text { x, y, size, color, text, .. } => {
            let mut lines = Vec::new();
            for line in text.lines() {
                let found = Face::for_text("Arial", false, false, line);
                lines.push(found.ok_or("Some of these letters are not in the fonts of this PC.")?);
            }
            step("rg", reals(color));
            step("BT", vec![]);
            step("Tr", vec![0.into()]);
            for (at, (face, glyphs)) in lines.iter().enumerate() {
                if glyphs.is_empty() {
                    continue;
                }
                let font = face.embed(doc, glyphs.iter()).ok_or("The font can't be put into the PDF.")?;
                let name = name_for(&resources, b"Font");
                put(&mut resources, b"Font", name.clone(), font.into());
                step("Tf", vec![Object::Name(name), Object::Real(*size as f32)]);
                step("Tm", reals(&view.upright(*x, *y, 0.0, at as f64 * LINE * size + RISE * size)));
                step("TJ", vec![Object::Array(spaced(face, glyphs))]);
            }
            step("ET", vec![]);
        }
        Item::Picture { x, y, w, h, picture, .. } => {
            let image = add_picture(doc, picture).ok_or("The picture can't be used.")?;
            let name = name_for(&resources, b"XObject");
            put(&mut resources, b"XObject", name.clone(), image.into());
            let (wide, high) = view.size();
            let m = view.upright(*x, *y, 0.0, h * high);
            let (w, h) = (w * wide, h * high);
            step("cm", reals(&[m[0] * w, m[1] * w, m[2] * h, m[3] * h, m[4], m[5]]));
            step("Do", vec![Object::Name(name)]);
        }
    }
    step("Q", vec![]);
    let data = Content { operations: steps }.encode().map_err(|e| e.to_string())?;
    // What the page wrote before may have left its own settings behind.
    let before = doc.add_object(Stream::new(dictionary! {}, b"q\n".to_vec()));
    let after = doc.add_object(Stream::new(dictionary! {}, [b"\nQ\n".as_slice(), &data].concat()));
    let mut contents = vec![Object::from(before)];
    contents.extend(doc.get_page_contents(page).into_iter().map(Object::from));
    contents.push(after.into());
    let page = doc.get_dictionary_mut(page).map_err(|_| gone())?;
    page.set("Contents", contents);
    page.set("Resources", resources);
    Ok(())
}

/// The font tells its own widths, so only what differs from them is written.
fn spaced(face: &Face, glyphs: &[Glyph]) -> Vec<Object> {
    let mut out = Vec::new();
    for glyph in glyphs {
        out.push(codes(std::slice::from_ref(glyph)));
        let more = face.width(glyph.id) - glyph.width;
        if more.abs() > 0.002 {
            out.push(Object::Real((more * 1000.0) as f32));
        }
    }
    out
}

fn add_picture(doc: &mut Document, picture: &Picture) -> Option<ObjectId> {
    let count = picture.width as usize * picture.height as usize;
    if count == 0 || picture.pixels.len() != count * 4 {
        return None;
    }
    let mut about = |space: &str, data: Vec<u8>, solid: Option<ObjectId>| {
        let mut dict = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => picture.width as i64,
            "Height" => picture.height as i64,
            "BitsPerComponent" => 8,
            "ColorSpace" => Object::Name(space.as_bytes().to_vec()),
        };
        if let Some(solid) = solid {
            dict.set("SMask", solid);
        }
        let mut stream = Stream::new(dict, data);
        let _ = stream.compress();
        doc.add_object(stream)
    };
    let solid = about("DeviceGray", picture.pixels.chunks_exact(4).map(|p| p[3]).collect(), None);
    Some(about("DeviceRGB", picture.pixels.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect(), Some(solid)))
}

/// Something to write in the place of old letters.
struct Run {
    font: Vec<u8>,
    size: f64,
    list: Vec<Object>,
    /// In the units of the letter size of 1.
    long: f64,
}

/// Writes `text` where the letters `from..to` of a page are, in the same font when it has all the letters.
pub fn retype(doc: &mut Document, page: u32, from: usize, to: usize, text: &str) -> Result<(), String> {
    const LOST: &str = "This text can't be changed. It may be a picture, or drawn in a special way.";
    let id = page_id(doc, page).ok_or(LOST)?;
    let sheet = Sheet::read(doc, id).ok_or(LOST)?;
    let pieces = sheet.pieces();
    let Drawn { letters, of, glyphs, strings } = letters::drawn(doc, page + 1).ok_or(LOST)?;
    if strings != pieces.len() || from >= to || to > letters.len() {
        return Err(LOST.into());
    }
    let to = from + letters[from..to].iter().rposition(|l| l.c != ' ').map_or(0, |i| i + 1);
    let old: Vec<char> = letters[from..to].iter().map(|l| l.c).collect();
    let new: Vec<char> = text.trim_end().chars().filter(|c| !c.is_control()).collect();
    if old.iter().chain(&new).any(|c| ('\u{590}'..='\u{8ff}').contains(c) || ('\u{fb1d}'..='\u{fefc}').contains(c)) {
        return Err("Text that is written from right to left can't be changed yet.".into());
    }
    if old == new {
        return Ok(());
    }
    let glyph = |i: usize| of[from + i].map(|g| g as usize);
    let mut same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    while same > 0 && same < old.len() && glyph(same - 1).is_some() && glyph(same - 1) == glyph(same) {
        same -= 1;
    }
    let mut tail = old[same..].iter().rev().zip(new[same..].iter().rev()).take_while(|(a, b)| a == b).count();
    while tail > 0 && tail < old.len() - same && glyph(old.len() - tail).is_some() && glyph(old.len() - tail) == glyph(old.len() - tail - 1) {
        tail -= 1;
    }
    let removed: Vec<usize> = unique((same..old.len()).filter_map(glyph));
    let kept: Vec<usize> = unique((old.len() - tail..old.len()).filter_map(glyph));
    let before = (0..same).rev().find_map(glyph);
    let start = removed.first().copied().or(before).ok_or(LOST)?;
    if removed.iter().chain([&start]).any(|g| pieces[glyphs[*g].piece].hidden) {
        return Err(LOST.into());
    }
    let source = |g: usize| &sheet.sources[pieces[glyphs[g].piece].step];
    let home = source(start).clone();
    let elsewhere = |g: &usize| source(*g).part != home.part || source(*g).prefix != home.prefix;
    if home.deep || removed.iter().any(elsewhere) {
        return Err(LOST.into());
    }

    let mut counts: HashMap<usize, usize> = HashMap::new();
    glyphs.iter().for_each(|g| *counts.entry(g.piece).or_default() += 1);
    let string = |piece: usize| -> Option<&[u8]> {
        let p = &pieces[piece];
        match sheet.steps[p.step].operands.first()? {
            Object::String(s, _) => Some(s),
            Object::Array(list) => list.get(p.at)?.as_str().ok(),
            _ => None,
        }
    };
    let code = |g: usize| -> Option<&[u8]> {
        let (s, count) = (string(glyphs[g].piece)?, counts[&glyphs[g].piece]);
        let long = s.len() / count;
        (long > 0 && s.len() == long * count).then(|| &s[glyphs[g].place * long..(glyphs[g].place + 1) * long])
    };
    let first = &glyphs[start];
    let looks = &pieces[first.piece];
    let tall = first.tall();
    if looks.size == 0.0 || tall == 0.0 {
        return Err(LOST.into());
    }
    let plain = |font: &[u8]| font[home.prefix.len().min(font.len())..].to_vec();
    let mut runs: Vec<Run> = Vec::new();
    let mut fresh = None;

    let middle: String = new[same..new.len() - tail].iter().collect();
    if !middle.is_empty() {
        let mut known: HashMap<&str, usize> = HashMap::new();
        for (i, g) in glyphs.iter().enumerate().filter(|(_, g)| pieces[g.piece].font == looks.font) {
            known.entry(g.text.as_str()).or_insert(i);
        }
        let gap = looks.letter_gap / looks.size;
        let mut own = Run { font: plain(&looks.font), size: looks.size, list: Vec::new(), long: 0.0 };
        let fits = middle.chars().all(|c| {
            let found = known.get(c.encode_utf8(&mut [0; 4]) as &str).and_then(|g| Some((code(*g)?, glyphs[*g].width)));
            let width = match found {
                Some((code, width)) => {
                    own.list.extend([Object::String(code.to_vec(), StringFormat::Hexadecimal), Object::Real((-1000.0 * gap) as f32)]);
                    width
                }
                None if c == ' ' => {
                    own.list.push(Object::Real((-1000.0 * (SPACE + gap)) as f32));
                    SPACE
                }
                None => return false,
            };
            own.long += width + gap;
            true
        });
        if fits {
            runs.push(own);
        } else {
            let (family, bold, slanted) = sheet.font(doc, &looks.font).map(|f| written::style(doc, &f)).unwrap_or(("Arial".into(), false, false));
            let (face, shapes) = Face::for_text(&family, bold, slanted, &middle).ok_or("Some of these letters are not in the fonts of this PC.")?;
            let mut run = Run { font: Vec::new(), size: looks.size, list: Vec::new(), long: 0.0 };
            for shape in &shapes {
                run.list.push(codes(std::slice::from_ref(shape)));
                run.list.push(Object::Real(((face.width(shape.id) - shape.width - gap) * 1000.0) as f32));
                run.long += shape.width + gap;
            }
            fresh = Some((face, shapes));
            runs.push(run);
        }
    }
    for (i, g) in kept.iter().enumerate() {
        let (glyph, looks) = (&glyphs[*g], &pieces[glyphs[*g].piece]);
        let ahead = match kept.get(i + 1) {
            Some(next) if glyph.size != 0.0 => glyph.along(&glyphs[*next]) / (glyph.size * glyph.wide()),
            _ => glyph.width,
        };
        let size = glyph.size * glyph.tall() / tall;
        let font = plain(&looks.font);
        if runs.last().is_none_or(|r| r.font != font || (r.size - size).abs() > 0.001) {
            runs.push(Run { font, size, list: Vec::new(), long: 0.0 });
        }
        let run = runs.last_mut().unwrap();
        run.list.push(Object::String(code(*g).ok_or(LOST)?.to_vec(), StringFormat::Hexadecimal));
        run.list.push(Object::Real(((glyph.width - ahead) * 1000.0) as f32));
        run.long += ahead;
    }

    let mut own = match &home.part {
        None => own_resources(doc, written::inherited(doc, doc.get_dictionary(id).map_err(|_| LOST)?, b"Resources")),
        Some(name) => {
            let part = written::part(doc, &sheet.resources, name).ok_or(LOST)?;
            let inner = part.dict.get(b"Resources").ok().and_then(|r| written::follow(doc, r));
            if inner.is_some() { own_resources(doc, inner) } else { sheet.resources.clone() }
        }
    };
    if let Some((face, shapes)) = &fresh {
        let font = face.embed(doc, shapes.iter()).ok_or("The font can't be put into the PDF.")?;
        let name = name_for(&own, b"Font");
        put(&mut own, b"Font", name.clone(), font.into());
        runs.iter_mut().filter(|r| r.font.is_empty()).for_each(|r| r.font.clone_from(&name));
    }

    let mut insert = Vec::new();
    if !runs.is_empty() {
        insert.push(Operation::new("Tc", vec![0.into()]));
        insert.push(Operation::new("Tw", vec![0.into()]));
        let long: f64 = runs.iter().map(|r| r.long * r.size).sum();
        for run in runs {
            insert.push(Operation::new("Tf", vec![Object::Name(run.font), Object::Real(run.size as f32)]));
            insert.push(Operation::new("TJ", vec![Object::Array(run.list)]));
        }
        insert.push(Operation::new("Tf", vec![Object::Name(plain(&looks.font)), Object::Real(looks.size as f32)]));
        insert.push(Operation::new("TJ", vec![Object::Array(vec![Object::Real((1000.0 * long / looks.size) as f32)])]));
        insert.push(Operation::new("Tc", reals(&[looks.letter_gap])));
        insert.push(Operation::new("Tw", reals(&[looks.word_gap])));
    }

    let mut steps = match &home.part {
        None => written::whole_steps(&doc.get_page_content(id).map_err(|_| LOST)?).ok_or(LOST)?,
        Some(name) => {
            let data = written::part(doc, &sheet.resources, name).and_then(written::data_of).ok_or(LOST)?;
            written::whole_steps(&data).ok_or(LOST)?
        }
    };
    let again = Content { operations: steps.clone() }.encode().ok().and_then(|data| Content::decode(&data).ok());
    if again.is_none_or(|again| again.operations.len() != steps.len()) {
        return Err(LOST.into());
    }
    let mut touched: BTreeMap<usize, usize> = BTreeMap::new();
    for g in removed.iter().chain([&start]) {
        let step = pieces[glyphs[*g].piece].step;
        touched.insert(sheet.sources[step].step, step);
    }
    let mut by_place: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    for (i, g) in glyphs.iter().enumerate() {
        by_place.entry((pieces[g.piece].step, pieces[g.piece].at)).or_default().push(i);
    }
    let mut insert = Some(insert);
    let after = removed.is_empty();
    for (mine, flat) in touched.into_iter().rev() {
        let list = match sheet.steps[flat].operands.first().ok_or(LOST)? {
            Object::Array(list) => list.clone(),
            one => vec![one.clone()],
        };
        let (mut out, mut line) = (Vec::new(), Vec::new());
        let flush = |line: &mut Vec<Object>, out: &mut Vec<Operation>| {
            if !line.is_empty() {
                out.push(Operation::new("TJ", vec![Object::Array(std::mem::take(line))]));
            }
        };
        for (at, part) in list.into_iter().enumerate() {
            let Some(inside) = by_place.get(&(flat, at)) else {
                line.push(part);
                continue;
            };
            for g in inside {
                if *g == start && !after {
                    flush(&mut line, &mut out);
                    out.extend(insert.take().unwrap_or_default());
                }
                let glyph = &glyphs[*g];
                if removed.contains(g) {
                    let gap = if glyph.size == 0.0 { 0.0 } else { glyph.gap / glyph.size };
                    line.push(Object::Real((-1000.0 * (glyph.width + gap)) as f32));
                } else {
                    line.push(Object::String(code(*g).ok_or(LOST)?.to_vec(), StringFormat::Hexadecimal));
                }
                if *g == start && after {
                    flush(&mut line, &mut out);
                    out.extend(insert.take().unwrap_or_default());
                }
            }
        }
        flush(&mut line, &mut out);
        steps.splice(mine..mine + 1, out);
    }

    let data = Content { operations: steps }.encode().map_err(|_| LOST)?;
    match &home.part {
        None => {
            let mut stream = Stream::new(dictionary! {}, data);
            let _ = stream.compress();
            let contents = doc.add_object(stream);
            let page = doc.get_dictionary_mut(id).map_err(|_| LOST)?;
            page.set("Contents", contents);
            page.set("Resources", own);
        }
        Some(name) => {
            let mut dict = written::part(doc, &sheet.resources, name).ok_or(LOST)?.dict.clone();
            ["Filter", "DecodeParms", "Length"].iter().for_each(|k| drop(dict.remove(k.as_bytes())));
            dict.set("Resources", own);
            let mut stream = Stream::new(dict, data);
            let _ = stream.compress();
            let part = doc.add_object(stream);
            let mut resources = own_resources(doc, written::inherited(doc, doc.get_dictionary(id).map_err(|_| LOST)?, b"Resources"));
            put(&mut resources, b"XObject", name.clone(), part.into());
            doc.get_dictionary_mut(id).map_err(|_| LOST)?.set("Resources", resources);
        }
    }
    Ok(())
}

fn unique(of: impl Iterator<Item = usize>) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for g in of {
        if out.last() != Some(&g) {
            out.push(g);
        }
    }
    out
}
