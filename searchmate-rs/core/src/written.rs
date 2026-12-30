//! What a page writes, string by string, with the parts it borrows from elsewhere put in place.

use pdf_extract::content::{Content, Operation};
use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream, dictionary};

const DEEPEST: usize = 8;
const MOST_STEPS: usize = 2_000_000;
const KINDS: [&[u8]; 7] = [b"Font", b"XObject", b"ExtGState", b"ColorSpace", b"Pattern", b"Shading", b"Properties"];

/// Where a step was written: in the page itself, or in a part with this name.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub part: Option<Vec<u8>>,
    pub step: usize,
    /// Set in front of the names that a part uses, so that they do not mix with those of the page.
    pub prefix: String,
    /// Inside a part of a part.
    pub deep: bool,
}

pub struct Sheet {
    pub steps: Vec<Operation>,
    pub sources: Vec<Source>,
    pub resources: Dictionary,
    pub has_parts: bool,
    parts: usize,
}

/// One string with the text settings it is written in.
#[derive(Clone, Debug)]
pub struct Piece {
    pub step: usize,
    /// The place in the list when one step writes more strings.
    pub at: usize,
    pub font: Vec<u8>,
    pub size: f64,
    pub letter_gap: f64,
    pub word_gap: f64,
    pub color: [f64; 3],
    /// Scans have such text over the picture, so that it can be searched.
    pub hidden: bool,
}

pub fn follow<'a>(doc: &'a Document, of: &'a Object) -> Option<&'a Object> {
    doc.dereference(of).ok().map(|(_, o)| o)
}

pub fn inherited<'a>(doc: &'a Document, page: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    let mut at = page;
    for _ in 0..32 {
        if let Ok(found) = at.get(key) {
            return follow(doc, found);
        }
        at = doc.get_dictionary(at.get(b"Parent").ok()?.as_reference().ok()?).ok()?;
    }
    None
}

/// A copy that can be changed without changing other pages.
pub fn own_resources(doc: &Document, from: Option<&Object>) -> Dictionary {
    let mut out = from.and_then(|r| r.as_dict().ok()).cloned().unwrap_or_default();
    for kind in KINDS {
        if let Some(inner) = out.get(kind).ok().and_then(|k| follow(doc, k)).and_then(|k| k.as_dict().ok()).cloned() {
            out.set(kind, inner);
        }
    }
    out
}

pub fn put(resources: &mut Dictionary, kind: &[u8], name: Vec<u8>, what: Object) {
    if resources.get(kind).and_then(|k| k.as_dict()).is_err() {
        resources.set(kind, Dictionary::new());
    }
    if let Ok(inner) = resources.get_mut(kind).and_then(|k| k.as_dict_mut()) {
        inner.set(name, what);
    }
}

pub fn steps_of(stream: &Stream) -> Option<Vec<Operation>> {
    Some(Content::decode(&data_of(stream)?).ok()?.operations)
}

pub fn data_of(stream: &Stream) -> Option<Vec<u8>> {
    if stream.filters().is_ok() { stream.decompressed_content().ok() } else { Some(stream.content.clone()) }
}

/// None when there is a mistake in it. `Content::decode` leaves out everything after one, so writing that back would lose it.
pub fn whole_steps(data: &[u8]) -> Option<Vec<Operation>> {
    Some(Content::decode_strict(data).ok()?.operations)
}

pub fn part<'a>(doc: &'a Document, resources: &'a Dictionary, name: &[u8]) -> Option<&'a Stream> {
    let found = follow(doc, resources.get(b"XObject").ok()?)?.as_dict().ok()?.get(name).ok()?;
    follow(doc, found)?.as_stream().ok()
}

fn is_form(part: &Stream) -> bool {
    part.dict.get(b"Subtype").and_then(|s| s.as_name()).is_ok_and(|s| s == b"Form")
}

pub fn numbers(doc: &Document, of: Option<&Object>) -> Vec<f64> {
    let list = of.and_then(|o| follow(doc, o)).and_then(|o| o.as_array().ok());
    list.into_iter().flatten().filter_map(|n| follow(doc, n)?.as_float().ok()).map(|n| n as f64).collect()
}

impl Sheet {
    pub fn read(doc: &Document, page: ObjectId) -> Option<Sheet> {
        let content = doc.get_page_content(page).ok()?;
        let steps = Content::decode(&content).ok()?.operations;
        let resources = own_resources(doc, inherited(doc, doc.get_dictionary(page).ok()?, b"Resources"));
        let mut sheet = Sheet { steps: Vec::new(), sources: Vec::new(), resources: resources.clone(), has_parts: false, parts: 0 };
        sheet.add(doc, steps, &resources, "", None, 0)?;
        Some(sheet)
    }

    fn add(&mut self, doc: &Document, steps: Vec<Operation>, names: &Dictionary, prefix: &str, inside: Option<&[u8]>, depth: usize) -> Option<()> {
        for (i, mut step) in steps.into_iter().enumerate() {
            if self.steps.len() > MOST_STEPS {
                return None;
            }
            let source = Source { part: inside.map(<[u8]>::to_vec), step: i, prefix: prefix.to_owned(), deep: depth > 1 };
            let name = step.operands.first().and_then(|n| n.as_name().ok()).map(<[u8]>::to_vec);
            let form = name.as_ref().filter(|_| step.operator == "Do" && depth < DEEPEST).and_then(|n| part(doc, names, n)).filter(|p| is_form(p));
            if let (Some(form), Some(name)) = (form, &name) {
                self.has_parts = true;
                self.push("q", Vec::new(), &source);
                let matrix = numbers(doc, form.dict.get(b"Matrix").ok());
                if matrix.len() == 6 {
                    self.push("cm", matrix, &source);
                }
                let area = numbers(doc, form.dict.get(b"BBox").ok());
                if let [left, low, right, high] = area[..] {
                    self.push("re", vec![left, low, right - left, high - low], &source);
                    self.push("W", Vec::new(), &source);
                    self.push("n", Vec::new(), &source);
                }
                let inner = form.dict.get(b"Resources").ok().and_then(|r| follow(doc, r));
                self.parts += 1;
                let (own, prefix) = match inner {
                    Some(inner) => (own_resources(doc, Some(inner)), format!("P{}_", self.parts)),
                    None => (names.clone(), prefix.to_owned()),
                };
                if inner.is_some() {
                    self.borrow(&own, &prefix);
                }
                self.add(doc, steps_of(form)?, &own, &prefix, Some(inside.unwrap_or(name)), depth + 1)?;
                self.push("Q", Vec::new(), &source);
                continue;
            }
            if !prefix.is_empty() && matches!(step.operator.as_str(), "Tf" | "Do" | "gs" | "cs" | "CS" | "scn" | "SCN" | "sh" | "BDC" | "DP") {
                let last = step.operands.len().saturating_sub(1);
                let at = if matches!(step.operator.as_str(), "scn" | "SCN" | "BDC" | "DP") { last } else { 0 };
                if let Some(Object::Name(name)) = step.operands.get_mut(at) {
                    let plain = matches!(step.operator.as_str(), "cs" | "CS") && (name.starts_with(b"Device") || name == b"Pattern");
                    if !plain {
                        name.splice(0..0, prefix.bytes());
                    }
                }
            }
            self.steps.push(step);
            self.sources.push(source);
        }
        Some(())
    }

    fn push(&mut self, name: &str, values: Vec<f64>, source: &Source) {
        self.steps.push(Operation::new(name, values.into_iter().map(|v| Object::Real(v as f32)).collect()));
        self.sources.push(source.clone());
    }

    fn borrow(&mut self, own: &Dictionary, prefix: &str) {
        for kind in KINDS {
            let Ok(inner) = own.get(kind).and_then(|k| k.as_dict()) else { continue };
            for (name, what) in inner.iter() {
                put(&mut self.resources, kind, [prefix.as_bytes(), name].concat(), what.clone());
            }
        }
    }

    /// Writes the page out in one piece. Only for reading: see-through groups can look different this way.
    pub fn flatten(self, doc: &mut Document, page: ObjectId) {
        let Ok(data) = (Content { operations: self.steps }).encode() else { return };
        let contents = doc.add_object(Stream::new(dictionary! {}, data));
        if let Ok(page) = doc.get_dictionary_mut(page) {
            page.set("Contents", contents);
            page.set("Resources", self.resources);
        }
    }

    pub fn pieces(&self) -> Vec<Piece> {
        let start = Piece { step: 0, at: 0, font: Vec::new(), size: 0.0, letter_gap: 0.0, word_gap: 0.0, color: [0.0; 3], hidden: false };
        let (mut now, mut kept, mut out) = (start, Vec::new(), Vec::new());
        for (i, step) in self.steps.iter().enumerate() {
            let number = |at: usize| step.operands.get(at).and_then(|n| n.as_float().ok()).unwrap_or(0.0) as f64;
            match step.operator.as_str() {
                "q" => kept.push(now.clone()),
                "Q" => now = kept.pop().unwrap_or(now),
                "Tc" => now.letter_gap = number(0),
                "Tw" => now.word_gap = number(0),
                "Tr" => now.hidden = number(0) == 3.0,
                "Tf" => {
                    now.font = step.operands.first().and_then(|n| n.as_name().ok()).unwrap_or_default().to_vec();
                    now.size = number(1);
                }
                "g" | "rg" | "k" | "sc" | "scn" | "cs" => {
                    let values: Vec<f64> = step.operands.iter().filter_map(|v| v.as_float().ok()).map(|v| v as f64).collect();
                    now.color = color(&values);
                }
                "Tj" => out.push(Piece { step: i, at: 0, ..now.clone() }),
                "TJ" => {
                    let list = step.operands.first().and_then(|l| l.as_array().ok()).into_iter().flatten();
                    let strings = list.enumerate().filter(|(_, o)| matches!(o, Object::String(..)));
                    out.extend(strings.map(|(at, _)| Piece { step: i, at, ..now.clone() }));
                }
                _ => {}
            }
        }
        out
    }

    pub fn font(&self, doc: &Document, name: &[u8]) -> Option<Dictionary> {
        let font = self.resources.get(b"Font").ok()?.as_dict().ok()?.get(name).ok()?;
        follow(doc, font)?.as_dict().ok().cloned()
    }
}

pub fn color(values: &[f64]) -> [f64; 3] {
    match *values {
        [gray] => [gray; 3],
        [r, g, b] => [r, g, b],
        [c, m, y, k] => [c, m, y].map(|v| (1.0 - v) * (1.0 - k)),
        _ => [0.0; 3],
    }
}

/// Name, bold and slanted, told from the name inside the file.
pub fn style(doc: &Document, font: &Dictionary) -> (String, bool, bool) {
    let inner = font.get(b"DescendantFonts").ok().and_then(|d| follow(doc, d)).and_then(|d| d.as_array().ok());
    let inner = inner.and_then(|d| follow(doc, d.first()?)).and_then(|d| d.as_dict().ok()).unwrap_or(font);
    let about = inner.get(b"FontDescriptor").ok().and_then(|d| follow(doc, d)).and_then(|d| d.as_dict().ok());
    let flags = about.and_then(|d| d.get(b"Flags").ok()?.as_i64().ok()).unwrap_or(0);
    let name = font.get(b"BaseFont").and_then(|n| n.as_name()).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
    let name = name.split_once('+').filter(|(tag, _)| tag.len() == 6).map(|(_, n)| n.to_owned()).unwrap_or(name);
    let low = name.to_lowercase();
    let bold = ["bold", "black", "heavy", "semibold", "demi"].iter().any(|w| low.contains(w)) || flags & (1 << 18) != 0;
    let slanted = low.contains("italic") || low.contains("oblique") || flags & (1 << 6) != 0;
    let plain = low.split(['-', ',']).next().unwrap_or_default().trim_end_matches("mt").trim_end_matches("ps").replace(' ', "");
    let known = [
        ("timesnewroman", "Times New Roman"),
        ("times", "Times New Roman"),
        ("helvetica", "Arial"),
        ("arial", "Arial"),
        ("couriernew", "Courier New"),
        ("courier", "Courier New"),
        ("segoeui", "Segoe UI"),
        ("trebuchet", "Trebuchet MS"),
        ("georgia", "Georgia"),
        ("verdana", "Verdana"),
        ("tahoma", "Tahoma"),
        ("calibri", "Calibri"),
        ("cambria", "Cambria"),
        ("garamond", "Garamond"),
    ];
    // Light and other kinds that Windows lists as fonts of their own.
    let exact = name.split(',').next().unwrap_or_default().replace("PSMT", "").replace('-', " ");
    // Windows says yes to these names, but has other fonts for them.
    let old = ["helvetica", "times", "courier"].contains(&plain.as_str());
    if !bold && !slanted && !old && crate::face::exists(exact.trim()) {
        return (exact.trim().to_owned(), false, false);
    }
    let family = known.iter().find(|k| plain.starts_with(k.0)).map(|k| k.1.to_owned());
    let family = family.unwrap_or_else(|| {
        let raw = name.split(['-', ',']).next().unwrap_or_default();
        let mut spaced = String::new();
        for c in raw.chars() {
            if c.is_uppercase() && spaced.chars().last().is_some_and(char::is_lowercase) {
                spaced.push(' ');
            }
            spaced.push(c);
        }
        if crate::face::exists(&spaced) {
            spaced
        } else if flags & 1 != 0 {
            "Courier New".into()
        } else if flags & 2 != 0 {
            "Times New Roman".into()
        } else {
            "Arial".into()
        }
    });
    (family, bold, slanted)
}
