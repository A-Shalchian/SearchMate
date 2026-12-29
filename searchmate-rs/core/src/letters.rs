//! Where every letter of a PDF is, to search in it and to select text.

use crate::written::{Sheet, follow, inherited};
use pdf_extract::{Dictionary, Document, MediaBox, OutputDev, OutputError, Transform, output_doc_page};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Starts this program as a separate reader, so a broken PDF can only take the reader down.
pub const ARG: &str = "--read-letters";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL: u32 = 0x4000;
const MAX_FILE: u64 = 256 << 20;
const MAX_LETTERS: usize = 1 << 20;
/// A reader that stops at a broken page is started again behind it this many times.
const MAX_STARTS: usize = 20;
const FULL: f64 = u16::MAX as f64;

/// The box goes from 0 at the left and top of the page to `u16::MAX` at the right and bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Letter {
    pub c: char,
    pub left: u16,
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
}

impl Letter {
    fn middle(&self) -> f32 {
        (self.left as f32 + self.right as f32) / 2.0
    }

    fn on_line_of(&self, other: &Letter) -> bool {
        let shared = self.bottom.min(other.bottom) as i32 - self.top.max(other.top) as i32;
        let lower = (self.bottom - self.top).min(other.bottom - other.top) as i32;
        shared * 2 > lower
    }
}

/// Tells `found` the letters of each page, until it says no. Returns early when the file can't be read.
pub fn read(path: &Path, password: &str, pages: u32, mut found: impl FnMut(u32, Vec<Letter>) -> bool) {
    if path.metadata().map_or(true, |m| m.len() > MAX_FILE) {
        return;
    }
    let mut next = 0;
    for _ in 0..MAX_STARTS {
        let Ok(mut child) = start(path, password, next) else { return };
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut wanted = true;
        while let Ok(letters) = take(&mut output) {
            wanted = found(next, letters);
            next += 1;
            if !wanted || next >= pages {
                break;
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        if !wanted || next >= pages {
            return;
        }
        if !found(next, Vec::new()) {
            return;
        }
        next += 1;
    }
}

fn start(path: &Path, password: &str, from: u32) -> io::Result<Child> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg(ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL)
        .spawn()?;
    let asked = serde_json::json!([path.to_string_lossy(), password, from]).to_string();
    child.stdin.take().unwrap().write_all(asked.as_bytes())?;
    Ok(child)
}

fn take(from: &mut impl Read) -> io::Result<Vec<Letter>> {
    let mut count = [0; 4];
    from.read_exact(&mut count)?;
    let count = u32::from_le_bytes(count) as usize;
    if count > MAX_LETTERS {
        return Err(io::Error::other("too long"));
    }
    let mut data = vec![0; count * 12];
    from.read_exact(&mut data)?;
    let letter = |d: &[u8]| {
        let side = |at: usize| u16::from_le_bytes([d[at], d[at + 1]]);
        let c = char::from_u32(u32::from_le_bytes([d[0], d[1], d[2], d[3]])).unwrap_or(' ');
        Letter { c, left: side(4), top: side(6), right: side(8), bottom: side(10) }
    };
    Ok(data.chunks_exact(12).map(letter).collect())
}

pub fn open(path: &Path, password: &str) -> Option<Document> {
    let mut doc = if password.is_empty() { Document::load(path) } else { Document::load_with_password(path, password) }.ok()?;
    if doc.is_encrypted() {
        doc.decrypt(password).ok()?;
    }
    Some(doc)
}

/// The reader's side.
pub fn serve() {
    let mut asked = String::new();
    if io::stdin().read_to_string(&mut asked).is_err() {
        return;
    }
    let Ok((path, password, from)) = serde_json::from_str::<(String, String, u32)>(&asked) else { return };
    let Some(mut doc) = open(Path::new(&path), &password) else { return };
    let mut out = BufWriter::new(io::stdout().lock());
    for number in doc.get_pages().into_keys().skip(from as usize) {
        let letters = page(&mut doc, number);
        let mut data = (letters.len() as u32).to_le_bytes().to_vec();
        for l in &letters {
            data.extend((l.c as u32).to_le_bytes());
            [l.left, l.top, l.right, l.bottom].iter().for_each(|side| data.extend(side.to_le_bytes()));
        }
        if out.write_all(&data).and_then(|_| out.flush()).is_err() {
            return;
        }
    }
}

fn page(doc: &mut Document, number: u32) -> Vec<Letter> {
    flatten(doc, number);
    collect(doc, number, false).map(|out| out.letters).unwrap_or_default()
}

/// The reader takes the text in shared parts to be at the corner of the page, so those parts are put in place first.
fn flatten(doc: &mut Document, number: u32) {
    if let Some(id) = doc.get_pages().get(&number).copied() && let Some(sheet) = Sheet::read(doc, id).filter(|s| s.has_parts) {
        sheet.flatten(doc, id);
    }
}

fn collect(doc: &Document, number: u32, all: bool) -> Option<Collect> {
    let view = doc.get_pages().get(&number).and_then(|id| doc.get_dictionary(*id).ok()).and_then(|page| View::of(doc, page))?;
    let mut out = Collect { view, letters: Vec::new(), all, of: Vec::new(), glyphs: Vec::new(), strings: 0, place: 0 };
    let _ = output_doc_page(doc, &mut out, number);
    out.letters.truncate(MAX_LETTERS);
    Some(out)
}

/// One shape as the page draws it. It can stand for more than one letter.
#[derive(Clone, Debug)]
pub struct Shape {
    /// Counts the strings of the page, and the shapes in that string.
    pub piece: usize,
    pub place: usize,
    pub text: String,
    /// As a part of the letter size.
    pub width: f64,
    pub gap: f64,
    pub size: f64,
    at: [f64; 6],
}

impl Shape {
    pub fn wide(&self) -> f64 {
        self.at[0].hypot(self.at[1])
    }

    pub fn tall(&self) -> f64 {
        self.at[2].hypot(self.at[3])
    }

    /// How far another shape is along the line of this one.
    pub fn along(&self, other: &Shape) -> f64 {
        let long = self.wide().max(f64::MIN_POSITIVE);
        ((other.at[4] - self.at[4]) * self.at[0] + (other.at[5] - self.at[5]) * self.at[1]) / long
    }
}

pub struct Drawn {
    pub letters: Vec<Letter>,
    /// The shape of each letter. Added spaces and line ends have none.
    pub of: Vec<Option<u32>>,
    pub glyphs: Vec<Shape>,
    pub strings: usize,
}

/// Leaves the document as it was.
pub fn drawn(doc: &mut Document, number: u32) -> Option<Drawn> {
    let id = *doc.get_pages().get(&number)?;
    let (page, last) = (doc.get_dictionary(id).ok()?.clone(), doc.max_id);
    flatten(doc, number);
    let out = collect(doc, number, true);
    doc.set_object(id, page);
    doc.objects.retain(|(id, _), _| *id <= last);
    doc.max_id = last;
    let out = out?;
    Some(Drawn { letters: out.letters, of: out.of, glyphs: out.glyphs, strings: out.strings })
}

/// The part of a page that is shown, and how far it is turned.
#[derive(Clone, Copy)]
pub struct View {
    area: [f64; 4],
    turns: i64,
}

impl View {
    pub fn of(doc: &Document, page: &Dictionary) -> Option<View> {
        let area = |key: &[u8]| -> Option<[f64; 4]> {
            let sides = inherited(doc, page, key)?.as_array().ok()?;
            let side = |i: usize| follow(doc, sides.get(i)?)?.as_float().ok().map(|v| v as f64);
            let (a, b, c, d) = (side(0)?, side(1)?, side(2)?, side(3)?);
            Some([a.min(c), b.min(d), a.max(c), b.max(d)])
        };
        let whole = area(b"MediaBox")?;
        let shown = area(b"CropBox").map(|c| [c[0].max(whole[0]), c[1].max(whole[1]), c[2].min(whole[2]), c[3].min(whole[3])]);
        let has_room = |a: &[f64; 4]| a[2] > a[0] && a[3] > a[1];
        let area = shown.filter(has_room).or(Some(whole).filter(has_room))?;
        let turned = inherited(doc, page, b"Rotate").and_then(|r| r.as_i64().ok()).unwrap_or(0);
        Some(View { area, turns: (turned / 90).rem_euclid(4) })
    }

    /// Width and height as it is shown, in points.
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = (self.area[2] - self.area[0], self.area[3] - self.area[1]);
        if self.turns % 2 == 0 { (w, h) } else { (h, w) }
    }

    /// Lets things be drawn upright on the shown page. The start is at a part of the page, moved right and down by points.
    pub fn upright(&self, x: f64, y: f64, right: f64, down: f64) -> [f64; 6] {
        let (wide, high) = self.size();
        let (u, v) = (x + right / wide, y + down / high);
        let [left, low, far, high] = self.area;
        let (w, h) = (far - left, high - low);
        match self.turns {
            0 => [1.0, 0.0, 0.0, 1.0, left + u * w, high - v * h],
            1 => [0.0, 1.0, -1.0, 0.0, left + v * w, low + u * h],
            2 => [-1.0, 0.0, 0.0, -1.0, far - u * w, low + v * h],
            _ => [0.0, -1.0, 1.0, 0.0, far - v * w, high - u * h],
        }
    }

    pub fn place(&self, x: f64, y: f64) -> (f64, f64) {
        let [left, low, right, high] = self.area;
        let (u, v) = ((x - left) / (right - left), (high - y) / (high - low));
        match self.turns {
            0 => (u, v),
            1 => (1.0 - v, u),
            2 => (1.0 - u, 1.0 - v),
            _ => (v, 1.0 - u),
        }
    }
}

struct Collect {
    view: View,
    letters: Vec<Letter>,
    /// Also keeps the shapes, which takes much more memory.
    all: bool,
    of: Vec<Option<u32>>,
    glyphs: Vec<Shape>,
    strings: usize,
    place: usize,
}

impl Collect {
    /// PDFs often leave out spaces and never say where a line ends.
    fn gap_before(&mut self, next: &Letter) {
        let Some(last) = self.letters.iter().rev().find(|l| l.c != ' ').copied() else { return };
        let tall = (next.bottom - next.top) as f32;
        let gap = if !next.on_line_of(&last) || (next.right as f32) < last.left as f32 - tall {
            '\n'
        } else if next.left as f32 > last.right as f32 + tall * 0.12 && self.letters.last().is_some_and(|l| l.c != ' ') {
            ' '
        } else {
            return;
        };
        self.letters.push(Letter { c: gap, left: last.right, right: last.right, ..last });
        if self.all {
            self.of.push(None);
        }
    }
}

impl OutputDev for Collect {
    fn output_character(&mut self, at: &Transform, width: f64, gap: f64, size: f64, text: &str) -> Result<(), OutputError> {
        if self.all {
            let place = [at.m11, at.m12, at.m21, at.m22, at.m31, at.m32];
            let piece = self.strings.saturating_sub(1);
            self.glyphs.push(Shape { piece, place: self.place, text: text.to_owned(), width, gap, size, at: place });
            self.place += 1;
        }
        let (along_x, along_y) = (at.m11 * size * width, at.m12 * size * width);
        let (up_x, up_y) = (at.m21 * size, at.m22 * size);
        let view = self.view;
        let corner = |along: f64, up: f64| view.place(at.m31 + along_x * along + up_x * up, at.m32 + along_y * along + up_y * up);
        let count = text.chars().count().max(1) as f64;
        for (i, c) in text.chars().enumerate() {
            let (from, to) = (i as f64 / count, (i + 1) as f64 / count);
            let corners = [corner(from, -0.22), corner(from, 0.8), corner(to, -0.22), corner(to, 0.8)];
            let least = |of: fn(&(f64, f64)) -> f64| corners.iter().map(of).fold(f64::MAX, f64::min);
            let most = |of: fn(&(f64, f64)) -> f64| corners.iter().map(of).fold(f64::MIN, f64::max);
            let (left, top, right, bottom) = (least(|c| c.0), least(|c| c.1), most(|c| c.0), most(|c| c.1));
            if right < 0.0 || bottom < 0.0 || left > 1.0 || top > 1.0 || c.is_control() {
                continue;
            }
            let side = |v: f64| (v.clamp(0.0, 1.0) * FULL) as u16;
            let c = if c.is_whitespace() { ' ' } else { c };
            let letter = Letter { c, left: side(left), top: side(top), right: side(right), bottom: side(bottom) };
            self.gap_before(&letter);
            self.letters.push(letter);
            if self.all {
                self.of.push(Some(self.glyphs.len() as u32 - 1));
            }
        }
        Ok(())
    }

    fn begin_page(&mut self, _: u32, _: &MediaBox, _: Option<(f64, f64, f64, f64)>) -> Result<(), OutputError> {
        Ok(())
    }
    fn end_page(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
    fn begin_word(&mut self) -> Result<(), OutputError> {
        self.strings += 1;
        self.place = 0;
        Ok(())
    }
    fn end_word(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
    fn end_line(&mut self) -> Result<(), OutputError> {
        Ok(())
    }
}

/// Every place that has the words, as the first letter and the one after the last. Any space fits any other.
pub fn find(page: &[Letter], words: &str) -> Vec<(usize, usize)> {
    let plain = |c: char| if c.is_whitespace() { ' ' } else { c };
    let words: Vec<char> = words.trim().to_lowercase().chars().map(plain).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut text: Vec<(char, usize)> = Vec::with_capacity(page.len());
    for (i, letter) in page.iter().enumerate() {
        for c in letter.c.to_lowercase().map(plain) {
            if c != ' ' || text.last().is_some_and(|l| l.0 != ' ') {
                text.push((c, i));
            }
        }
    }
    let (mut out, mut at) = (Vec::new(), 0);
    while at + words.len() <= text.len() {
        if text[at..at + words.len()].iter().zip(&words).all(|(a, b)| a.0 == *b) {
            out.push((text[at].1, text[at + words.len() - 1].1 + 1));
            at += words.len();
        } else {
            at += 1;
        }
    }
    out
}

/// The gap between two letters that is closest to a point, counted like the letters.
pub fn nearest(page: &[Letter], x: f32, y: f32) -> usize {
    let outside = |v: f32, from: u16, to: u16| (from as f32 - v).max(v - to as f32).max(0.0);
    let far = |l: &Letter| outside(y, l.top, l.bottom) * 8.0 + outside(x, l.left, l.right);
    let closest = page.iter().enumerate().filter(|(_, l)| l.c != '\n').min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
    closest.map_or(0, |(i, l)| if x > l.middle() { i + 1 } else { i })
}

/// The word around a gap between letters.
pub fn word(page: &[Letter], at: usize) -> (usize, usize) {
    let part = |i: &usize| page.get(*i).is_some_and(|l| l.c.is_alphanumeric() || matches!(l.c, '_' | '\''));
    let start = (0..at.min(page.len())).rev().take_while(part).last().unwrap_or(at);
    let end = (at..page.len()).take_while(part).last().map_or(at, |i| i + 1);
    (start, end)
}

/// The line around a gap between letters. A wide gap ends it, so the parts of a table stay apart.
pub fn line(page: &[Letter], at: usize) -> (usize, usize) {
    let ends = |i: usize| {
        let (l, next) = (&page[i], page.get(i + 1));
        l.c == '\n' || l.c == ' ' && next.is_some_and(|n| n.left as i32 - l.left as i32 > (l.bottom - l.top) as i32 * 2)
    };
    let at = at.min(page.len());
    let start = (0..at).rev().take_while(|i| !ends(*i)).last().unwrap_or(at);
    let end = (at..page.len()).take_while(|i| !ends(*i)).last().map_or(at, |i| i + 1);
    (start, end)
}

pub fn text(page: &[Letter], from: usize, to: usize) -> String {
    page.get(from..to.min(page.len())).unwrap_or_default().iter().map(|l| l.c).collect::<String>().replace('\n', "\r\n")
}

/// One box for each line, as left, top, right and bottom.
pub fn lines(page: &[Letter], from: usize, to: usize) -> Vec<[u16; 4]> {
    let mut out: Vec<Letter> = Vec::new();
    let mut broken = true;
    for l in page.get(from..to.min(page.len())).unwrap_or_default() {
        if l.c == '\n' {
            broken = true;
            continue;
        }
        match out.last_mut() {
            Some(line) if !broken && l.on_line_of(line) => {
                (line.left, line.top) = (line.left.min(l.left), line.top.min(l.top));
                (line.right, line.bottom) = (line.right.max(l.right), line.bottom.max(l.bottom));
            }
            _ => out.push(*l),
        }
        broken = false;
    }
    out.iter().map(|l| [l.left, l.top, l.right, l.bottom]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letters(words: &str) -> Vec<Letter> {
        let mut doc = Document::load_mem(&crate::pages::sample(words)).unwrap();
        page(&mut doc, 1)
    }

    #[test]
    fn letters_are_where_the_page_shows_them() {
        let page = letters("Hello world");
        assert_eq!(text(&page, 0, 99), "Hello world");
        // The sample writes at 50, 100 on a page of 400 by 200, with letters 24 high.
        let share = |v: u16| v as f64 / FULL;
        assert!((share(page[0].left) - 0.125).abs() < 0.001, "{:?}", page[0]);
        assert!(share(page[0].top) < 0.5 && share(page[0].bottom) > 0.5 && share(page[0].bottom) < 0.54);
        assert!(page.windows(2).all(|p| p[1].left >= p[0].left));
    }

    #[test]
    fn finds_and_selects() {
        let page = letters("One two, one TWO");
        assert_eq!(find(&page, "two"), [(4, 7), (13, 16)]);
        assert_eq!(find(&page, " one  "), [(0, 3), (9, 12)]);
        assert!(find(&page, "three").is_empty() && find(&page, " ").is_empty() && find(&[], "a").is_empty());
        assert_eq!(word(&page, 5), (4, 7));
        assert_eq!(word(&page, 4), (4, 7));
        assert_eq!(lines(&page, 4, 7).len(), 1);
        let l = page[5];
        assert_eq!(nearest(&page, l.left as f32, l.top as f32), 5);
        assert_eq!(nearest(&page, FULL as f32, l.top as f32), page.len());
        assert_eq!((nearest(&[], 1.0, 1.0), text(&[], 0, 5), word(&[], 3)), (0, String::new(), (3, 3)));
    }

    #[test]
    fn a_match_can_go_over_two_lines() {
        let at = |c: char, left: u16, top: u16| Letter { c, left, top, right: left + 10, bottom: top + 10 };
        let page = [at('a', 0, 0), at('b', 10, 0), at('\n', 20, 0), at('c', 0, 20), at('d', 10, 20)];
        assert_eq!(find(&page, "ab cd"), [(0, 5)]);
        assert_eq!(lines(&page, 0, 5), [[0, 0, 20, 10], [0, 20, 20, 30]]);
        assert_eq!(text(&page, 1, 4), "b\r\nc");
        assert_eq!([0, 1, 2, 3, 5].map(|i| line(&page, i)), [(0, 2), (0, 2), (0, 2), (3, 5), (3, 5)]);
    }

    #[test]
    fn follows_turned_and_cut_pages() {
        let view = |turns| View { area: [100.0, 100.0, 300.0, 200.0], turns };
        assert_eq!(view(0).place(100.0, 200.0), (0.0, 0.0));
        assert_eq!(view(1).place(100.0, 200.0), (1.0, 0.0));
        assert_eq!(view(2).place(100.0, 200.0), (1.0, 1.0));
        assert_eq!(view(3).place(100.0, 200.0), (0.0, 1.0));
        for turns in 0..4 {
            let m = view(turns).upright(0.25, 0.5, 0.0, 0.0);
            let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
            assert!(near(view(turns).place(m[4], m[5]), (0.25, 0.5)));
            let (wide, high) = view(turns).size();
            assert!(near(view(turns).place(m[4] + m[0] * 10.0, m[5] + m[1] * 10.0), (0.25 + 10.0 / wide, 0.5)));
            assert!(near(view(turns).place(m[4] + m[2] * 10.0, m[5] + m[3] * 10.0), (0.25, 0.5 - 10.0 / high)));
        }
    }
}
