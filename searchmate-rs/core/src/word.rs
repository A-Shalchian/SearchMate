//! Turns a PDF into a Word document that can be edited.

use crate::letters::{self, Drawn, View};
use crate::ruled::{self, Area, Found};
use crate::pages::{self, Pdf, Sheet as Paper};
use crate::written::{self, Sheet};
use pdf_extract::{Document, ObjectId};
use std::collections::HashMap;
use std::io::{Seek, Write};
use zip::write::{SimpleFileOptions, ZipWriter};

const DPI: f64 = 200.0;
/// A picture this large behind text is the scan that the text was read from.
const WHOLE_PAGE: f64 = 0.85;
/// Text with more letters than this is not a label in a drawing.
const LONG_LINE: usize = 40;
const LEAST_PICTURE: f64 = 8.0;

#[derive(Clone, PartialEq, Debug)]
struct Look {
    family: String,
    bold: bool,
    slanted: bool,
    /// Half points, as Word counts.
    size: u32,
    color: String,
}

#[derive(Clone, Debug)]
struct Line {
    runs: Vec<(Look, String)>,
    /// Points from the left, for every tab in the text.
    tabs: Vec<f64>,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    /// The table, row and column that it is in.
    cell: Option<(usize, usize, usize)>,
    /// Where the second word starts.
    second: Option<f64>,
    /// How deep in a list, when it starts with a dot.
    dot: Option<usize>,
}

impl Line {
    fn size(&self) -> u32 {
        self.runs.iter().map(|r| r.0.size).max().unwrap_or(22)
    }

    fn text(&self) -> String {
        self.runs.iter().map(|r| r.1.as_str()).collect()
    }
}

enum Block {
    Words(Vec<Line>),
    Table(Table),
    Picture { left: f64, top: f64, wide: f64, high: f64, data: Vec<u8>, side: bool, kind: &'static str },
}

struct Cell {
    across: usize,
    down: Down,
    fill: Option<String>,
    left: f64,
    right: f64,
    words: Vec<Vec<Line>>,
}

#[derive(PartialEq)]
enum Down {
    Single,
    First,
    Rest,
}

struct Table {
    area: Area,
    widths: Vec<f64>,
    rows: Vec<(f64, Vec<Cell>)>,
}

struct Leaf {
    wide: f64,
    high: f64,
    blocks: Vec<Block>,
}

pub fn write(doc: &mut Document, shown: &Pdf, to: impl Write + Seek) -> Result<(), String> {
    let mut leaves = Vec::new();
    for (i, id) in doc.get_pages().into_values().enumerate() {
        leaves.push(leaf(doc, shown, i as u32, id).ok_or_else(|| format!("Page {} can't be read.", i + 1))?);
    }
    save(leaves, to).map_err(|e| e.to_string())
}

fn leaf(doc: &mut Document, shown: &Pdf, index: u32, id: ObjectId) -> Option<Leaf> {
    let view = View::of(doc, doc.get_dictionary(id).ok()?)?;
    let (wide, high) = view.size();
    let sheet = Sheet::read(doc, id);
    let drawn = letters::drawn(doc, index + 1);
    let doc = &*doc;
    let mut pictures = sheet.iter().flat_map(|s| pictures(doc, s, &view)).collect::<Vec<_>>();
    pictures.retain(|(area, _)| {
        let (w, h) = (area[2] - area[0], area[3] - area[1]);
        w >= LEAST_PICTURE && h >= LEAST_PICTURE && w * h < wide * high * WHOLE_PAGE
    });
    let read = |found: &Found| match (&sheet, &drawn) {
        (Some(sheet), Some(drawn)) => lines(doc, sheet, drawn, found, wide, high),
        _ => Vec::new(),
    };
    let mut found = Found { tables: Vec::new(), drawings: Vec::new(), fills: Vec::new() };
    if let Some(sheet) = &sheet {
        let long = read(&found).into_iter().filter(|l| l.text().chars().count() > LONG_LINE).map(|l| [l.left, l.top, l.right, l.bottom]);
        let apart: Vec<Area> = long.chain(pictures.iter().map(|p| p.0)).collect();
        found = ruled::find(doc, sheet, &view, &apart);
    }
    found.drawings.retain(|a| (a[2] - a[0]) * (a[3] - a[1]) < wide * high * WHOLE_PAGE);
    let mut lines = read(&found);
    // Text that goes on past the side of a drawing was not a part of it.
    found.drawings.retain(|a| {
        let through = |l: &&Line| l.tabs.is_empty() && l.top < a[3] && l.bottom > a[1] && (l.left < a[0] && l.right > a[0] + 3.0 || l.left < a[2] - 3.0 && l.right > a[2]);
        !lines.iter().any(|l| through(&l))
    });
    let had_text = !lines.is_empty();
    // The words in a drawing come along in its picture.
    let within = |l: &Line, a: &Area| ((a[0]..a[2]).contains(&((l.left + l.right) / 2.0))) && (a[1]..a[3]).contains(&((l.top + l.bottom) / 2.0));
    lines.retain(|l| !found.drawings.iter().any(|a| within(l, a)));
    let mut paper = None;
    let mut cut = |[left, top, right, bottom]: [f64; 4]| {
        let paper = paper.get_or_insert_with(|| shown.sheet(index, (wide / 72.0 * DPI).clamp(1.0, 6000.0) as u32)).as_ref()?;
        crop(paper, [left / wide, top / high, right / wide, bottom / high])
    };
    let mut blocks = Vec::new();
    if !had_text {
        let data = cut([0.0, 0.0, wide, high])?;
        blocks.push(Block::Picture { left: 0.0, top: 0.0, wide, high, data, kind: "png", side: false });
        return Some(Leaf { wide, high, blocks });
    }
    let (inside, lines): (Vec<Line>, Vec<Line>) = lines.into_iter().partition(|l| l.cell.is_some());
    let mut tables: Vec<Option<Table>> = (0..found.tables.len()).map(|i| make_table(&found, i, &inside)).collect();
    let mut words = paragraphs(lines);
    // Without columns, what is higher on the page comes first.
    let area = |p: &Vec<Line>| p.iter().fold([f64::MAX, f64::MAX, 0.0, 0.0], |a, l| [a[0].min(l.left), a[1].min(l.top), f64::max(a[2], l.right), f64::max(a[3], l.bottom)]);
    let tall: Vec<Area> = words.iter().filter(|p| p.len() > 2).map(area).collect();
    let beside = |a: &Area, b: &Area| (a[2] < b[0] || b[2] < a[0]) && a[3].min(b[3]) - a[1].max(b[1]) > 20.0;
    if !tall.iter().any(|a| tall.iter().any(|b| beside(a, b))) {
        words.sort_by(|a, b| a[0].top.total_cmp(&b[0].top));
    }
    pictures.extend(found.drawings.iter().map(|a| (*a, None)));
    let texts: Vec<Area> = words.iter().map(area).collect();
    for (area, photo) in pictures {
        let (data, kind) = match photo {
            Some(photo) => (photo, "jpeg"),
            None => (cut(area)?, "png"),
        };
        let side = texts.iter().any(|t| (t[2] < area[0] || t[0] > area[2]) && t[3].min(area[3]) - t[1].max(area[1]) > 8.0);
        blocks.push(Block::Picture { left: area[0], top: area[1], wide: area[2] - area[0], high: area[3] - area[1], data, kind, side });
    }
    // Text keeps the order it was written in, which follows columns. Pictures go in front of the first text below them.
    let mut pictures = std::mem::take(&mut blocks);
    // The text flows around these, so they come first and keep their place on the page.
    let (beside, others): (Vec<Block>, Vec<Block>) = pictures.into_iter().partition(|p| matches!(p, Block::Picture { side: true, .. }));
    blocks = beside;
    pictures = others;
    for paragraph in words {
        let start = paragraph[0].top;
        let ready = tables.iter_mut().filter(|t| t.as_ref().is_some_and(|t| t.area[1] < start));
        blocks.extend(ready.filter_map(|t| t.take().map(Block::Table)));
        let (above, below) = pictures.into_iter().partition(|p| matches!(p, Block::Picture { top, high, .. } if top + high / 2.0 < start));
        blocks.extend::<Vec<_>>(above);
        pictures = below;
        blocks.push(Block::Words(paragraph));
    }
    blocks.extend(tables.into_iter().flatten().map(Block::Table));
    blocks.extend(pictures);
    Some(Leaf { wide, high, blocks })
}

fn make_table(found: &Found, index: usize, inside: &[Line]) -> Option<Table> {
    let grid = &found.tables[index];
    let mine = |row, column| inside.iter().filter(move |l| l.cell == Some((index, row, column))).cloned().collect::<Vec<_>>();
    let mut rows = Vec::new();
    let mut open = vec![false; grid.columns()];
    for row in 0..grid.rows() {
        let (mut cells, mut column) = (Vec::new(), 0);
        while column < grid.columns() {
            let across = grid.wide(row, column);
            let (left, right) = (grid.xs[column], grid.xs[column + across]);
            let (x, y) = ((left + right) / 2.0, (grid.ys[row] + grid.ys[row + 1]) / 2.0);
            let fill = found.fills.iter().rev().find(|(a, _)| (a[0]..a[2]).contains(&x) && (a[1]..a[3]).contains(&y)).map(|f| hex(f.1));
            let more = grid.goes_on_under(row, column);
            let down = if open[column] { Down::Rest } else if more { Down::First } else { Down::Single };
            open[column] = more;
            cells.push(Cell { across, down, fill: fill.filter(|f| f != "FFFFFF"), left, right, words: paragraphs(mine(row, column)) });
            column += across;
        }
        rows.push((grid.ys[row + 1] - grid.ys[row], cells));
    }
    let widths = grid.xs.windows(2).map(|x| x[1] - x[0]).collect();
    (!inside.is_empty()).then_some(Table { area: grid.area(), widths, rows })
}

fn hex(color: [f64; 3]) -> String {
    color.iter().map(|c| format!("{:02X}", (c.clamp(0.0, 1.0) * 255.0).round() as u8)).collect()
}

fn lines(doc: &Document, sheet: &Sheet, drawn: &Drawn, found: &Found, wide: f64, high: f64) -> Vec<Line> {
    let pieces = sheet.pieces();
    if pieces.len() != drawn.strings {
        return plain_lines(drawn, found, wide, high);
    }
    let mut styles = HashMap::new();
    let mut looks: HashMap<usize, Look> = HashMap::new();
    let mut look = |glyph: usize| {
        let glyph = &drawn.glyphs[glyph];
        let look = looks.entry(glyph.piece).or_insert_with(|| {
            let piece = &pieces[glyph.piece];
            let style = styles.entry(piece.font.clone()).or_insert_with(|| {
                sheet.font(doc, &piece.font).map_or(("Arial".to_owned(), false, false), |f| written::style(doc, &f))
            });
            let color = hex(piece.color);
            Look { family: style.0.clone(), bold: style.1, slanted: style.2, size: 0, color }
        });
        Look { size: (glyph.size.abs() * glyph.tall() * 2.0).round().clamp(2.0, 3000.0) as u32, ..look.clone() }
    };
    gather(drawn, found, wide, high, |i| drawn.of[i].map(|g| look(g as usize)))
}

fn plain_lines(drawn: &Drawn, found: &Found, wide: f64, high: f64) -> Vec<Line> {
    gather(drawn, found, wide, high, |i| {
        let l = &drawn.letters[i];
        let size = (l.bottom - l.top) as f64 / u16::MAX as f64 * high * 2.0;
        drawn.of[i].map(|_| Look { family: "Arial".into(), bold: false, slanted: false, size: size.round() as u32, color: "000000".into() })
    })
}

fn gather(drawn: &Drawn, found: &Found, wide: f64, high: f64, mut look: impl FnMut(usize) -> Option<Look>) -> Vec<Line> {
    let (mut out, mut line): (Vec<Line>, Option<Line>) = (Vec::new(), None);
    let across = |v: u16| v as f64 / u16::MAX as f64 * wide;
    let down = |v: u16| v as f64 / u16::MAX as f64 * high;
    for (i, letter) in drawn.letters.iter().enumerate() {
        if letter.c == '\n' {
            out.extend(line.take());
            continue;
        }
        let (left, right, top, bottom) = (across(letter.left), across(letter.right), down(letter.top), down(letter.bottom));
        let next = drawn.letters.get(i + 1).filter(|n| n.c != '\n');
        let gap = next.map_or(0.0, |n| across(n.left) - left);
        let look = look(i);
        let is_tab = letter.c == ' ' && gap > (bottom - top) * 2.0;
        let (x, y) = ((left + right) / 2.0, (top + bottom) / 2.0);
        let cell = found.tables.iter().enumerate().find_map(|(i, t)| t.cell(x, y).map(|(row, column)| (i, row, column)));
        if letter.c != ' ' && line.as_ref().is_some_and(|l| l.cell != cell) {
            out.extend(line.take());
        }
        if letter.c == ' ' && line.is_none() {
            continue;
        }
        let line = line.get_or_insert_with(|| Line { runs: Vec::new(), tabs: Vec::new(), left, top, right, bottom, cell, second: None, dot: None });
        if letter.c != ' ' && line.second.is_none() && line.runs.last().is_some_and(|r| r.1.ends_with([' ', '\t'])) {
            line.second = Some(left);
        }
        if letter.c != ' ' {
            (line.top, line.bottom, line.right) = (line.top.min(top), line.bottom.max(bottom), line.right.max(right));
        }
        let c = if is_tab { '\t' } else { letter.c };
        if is_tab {
            line.tabs.push(next.map_or(0.0, |n| across(n.left)));
        }
        match (line.runs.last_mut(), look) {
            (Some(run), None) => run.1.push(c),
            (Some(run), Some(look)) if run.0 == look || c == ' ' => run.1.push(c),
            (_, Some(look)) => line.runs.push((look, c.to_string())),
            (None, None) => {}
        }
    }
    out.extend(line);
    out.retain(|l| !l.text().trim().is_empty());
    out.iter_mut().for_each(find_dot);
    out
}

/// Takes the dot of a list off, because Word draws its own.
fn find_dot(line: &mut Line) {
    let text = line.text();
    let mut start = text.chars();
    let (dot, next) = (start.next().unwrap_or(' '), start.next().unwrap_or(' '));
    let depth = match dot {
        '\u{2022}' | '\u{25cf}' | '\u{b7}' | '\u{f0b7}' | '\u{2023}' => 0,
        '\u{25cb}' | '\u{25e6}' => 1,
        'o' if next == '\t' => 1,
        '\u{25aa}' | '\u{25a0}' | '\u{f0a7}' => 2,
        _ => return,
    };
    if !next.is_whitespace() || line.runs.is_empty() {
        return;
    }
    line.dot = Some(depth);
    let mut gone = text.chars().skip(1).take_while(|c| c.is_whitespace()).count() + 1;
    while gone > 0 && !line.runs.is_empty() {
        let here = line.runs[0].1.chars().count();
        if here <= gone {
            line.runs.remove(0);
        } else {
            line.runs[0].1 = line.runs[0].1.chars().skip(gone).collect();
        }
        gone -= here.min(gone);
    }
    if next == '\t' && !line.tabs.is_empty() {
        line.tabs.remove(0);
    }
    line.left = line.second.unwrap_or(line.left);
}

/// Joins the lines that were only broken because the page ended there.
fn paragraphs(lines: Vec<Line>) -> Vec<Vec<Line>> {
    let edge = |line: &Line| {
        let beside = lines.iter().filter(|l| l.left < line.right && l.right > line.left);
        beside.map(|l| l.right).fold(line.right, f64::max)
    };
    let edges: Vec<f64> = lines.iter().map(edge).collect();
    let mut out: Vec<Vec<Line>> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let joined = i > 0 && {
            let last = &lines[i - 1];
            let tall = last.bottom - last.top;
            let first_word = line.text().split_whitespace().next().unwrap_or_default().chars().count() as f64;
            let room = edges[i - 1] - last.right;
            let near = line.top - last.bottom < tall * 0.45 && line.top > last.top;
            let same_edge = (line.left - last.left).abs() < tall * 3.0;
            // The next word would not have fitted.
            let full = room < (first_word + 1.0) * tall * 0.55;
            near && same_edge && full && line.dot.is_none() && last.tabs.is_empty() && line.tabs.is_empty() && last.size().abs_diff(line.size()) <= 1
        };
        match out.last_mut() {
            Some(paragraph) if joined => paragraph.push(line.clone()),
            _ => out.push(vec![line.clone()]),
        }
    }
    out
}

/// Where the pictures are, and the photo itself when it can be used as it is.
fn pictures(doc: &Document, sheet: &Sheet, view: &View) -> Vec<([f64; 4], Option<Vec<u8>>)> {
    let (wide, high) = view.size();
    let (mut now, mut kept, mut out) = ([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], Vec::new(), Vec::new());
    for step in &sheet.steps {
        match step.operator.as_str() {
            "q" => kept.push(now),
            "Q" => now = kept.pop().unwrap_or(now),
            "cm" => now = ruled::follow_matrix(now, &step.operands, doc),
            "Do" => {
                let Some(part) = step.operands.first().and_then(|n| n.as_name().ok()).and_then(|n| written::part(doc, &sheet.resources, n)) else { continue };
                if part.dict.get(b"Subtype").and_then(|s| s.as_name()).is_ok_and(|s| s != b"Image") {
                    continue;
                }
                let corner = |x: f64, y: f64| view.place(now[0] * x + now[2] * y + now[4], now[1] * x + now[3] * y + now[5]);
                let corners = [corner(0.0, 0.0), corner(1.0, 0.0), corner(0.0, 1.0), corner(1.0, 1.0)];
                let side = |pick: fn(&(f64, f64)) -> f64, best: fn(f64, f64) -> f64| corners.iter().map(pick).reduce(best).unwrap_or(0.0);
                let area = [
                    side(|c| c.0, f64::min).max(0.0) * wide,
                    side(|c| c.1, f64::min).max(0.0) * high,
                    side(|c| c.0, f64::max).min(1.0) * wide,
                    side(|c| c.1, f64::max).min(1.0) * high,
                ];
                let whole = corners.iter().all(|c| (-0.001..=1.001).contains(&c.0) && (-0.001..=1.001).contains(&c.1));
                let upright = corners[1].0 > corners[0].0 && (corners[1].1 - corners[0].1).abs() < 0.001 && corners[2].1 < corners[0].1;
                let is = |key: &[u8]| part.dict.has(key);
                let filter = part.filters().unwrap_or_default();
                let colors = part.dict.get(b"ColorSpace").ok().and_then(|c| written::follow(doc, c));
                let simple = colors.and_then(|c| c.as_name().ok()).is_some_and(|c| c == b"DeviceRGB" || c == b"DeviceGray");
                let usable = whole && upright && simple && filter.len() == 1 && filter[0] == b"DCTDecode" && !is(b"SMask") && !is(b"Mask") && !is(b"Decode");
                out.push((area, usable.then(|| part.content.clone())));
            }
            _ => {}
        }
    }
    out
}

fn crop(paper: &Paper, [left, top, right, bottom]: [f64; 4]) -> Option<Vec<u8>> {
    let at = |v: f64, whole: u32| (v * whole as f64).round().clamp(0.0, whole as f64) as usize;
    let (left, right, top, bottom) = (at(left, paper.width), at(right, paper.width), at(top, paper.height), at(bottom, paper.height));
    if right <= left || bottom <= top {
        return None;
    }
    let rows = (top..bottom).flat_map(|y| {
        let row = y * paper.width as usize;
        paper.pixels[(row + left) * 3..(row + right) * 3].iter().copied()
    });
    pages::png(&rows.collect::<Vec<u8>>(), (right - left) as u32, (bottom - top) as u32)
}

fn clean(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\t' => out += "</w:t><w:tab/><w:t xml:space=\"preserve\">",
            c if c < ' ' || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

fn twips(points: f64) -> i64 {
    (points * 20.0).round() as i64
}

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// From one line to the next.
fn pitch(lines: &[Line]) -> f64 {
    let (first, last) = (&lines[0], &lines[lines.len() - 1]);
    let usual = first.size() as f64 / 2.0 * 1.17;
    if lines.len() > 1 { ((last.top - first.top) / (lines.len() - 1) as f64).clamp(usual * 0.8, usual * 3.0) } else { usual }
}

/// Where Word gets to after these lines.
fn end(lines: &[Line], above: f64) -> f64 {
    let pitch = pitch(lines);
    (lines[0].top - (pitch - (lines[0].bottom - lines[0].top)) / 2.0).max(above) + pitch * lines.len() as f64
}

fn paragraph(lines: &[Line], [left, right]: [f64; 2], above: f64, larger: &[u32], closing: &str) -> String {
    let first = &lines[0];
    let size = first.size();
    let rest = lines.get(1).map_or(first.left, |l| l.left);
    let even = |l: &Line| (l.left - left - (right - l.right)).abs() < 6.0 && l.left - left > 12.0;
    let centered = first.dot.is_none() && lines.iter().all(even);
    let full = lines.len() > 2 && lines[..lines.len() - 1].iter().all(|l| (l.right - first.right).abs() < 1.5);
    let heading = larger.iter().position(|s| *s == size).filter(|_| lines.len() < 4).map(|i| i.min(2) + 1);
    let mut body = String::from("<w:p><w:pPr>");
    if let Some(level) = heading {
        body += &format!(r#"<w:pStyle w:val="Heading{level}"/>"#);
    }
    if let Some(depth) = first.dot {
        body += &format!(r#"<w:numPr><w:ilvl w:val="{depth}"/><w:numId w:val="1"/></w:numPr>"#);
    }
    if !first.tabs.is_empty() {
        let stops: String = first.tabs.iter().map(|t| format!(r#"<w:tab w:val="left" w:pos="{}"/>"#, twips((t - left).max(1.0)))).collect();
        body += &format!("<w:tabs>{stops}</w:tabs>");
    }
    let pitch = pitch(lines);
    let before = first.top - (pitch - (first.bottom - first.top)) / 2.0 - above;
    body += &format!(r#"<w:spacing w:before="{}" w:after="0" w:line="{}" w:lineRule="atLeast"/>"#, twips(before.clamp(0.0, 400.0)), twips(pitch));
    if centered {
        body += r#"<w:jc w:val="center"/>"#;
    } else {
        let (indent, more) = if first.dot.is_some() { ((first.left - left).max(18.0), -18.0) } else { ((rest - left).max(0.0), first.left - rest) };
        let more = if more < 0.0 { format!(r#" w:hanging="{}""#, twips(-more)) } else { format!(r#" w:firstLine="{}""#, twips(more)) };
        body += &format!(r#"<w:ind w:left="{}"{more}/>"#, twips(indent));
        if full {
            body += r#"<w:jc w:val="both"/>"#;
        }
    }
    body += &format!("{closing}</w:pPr>");
    for (i, line) in lines.iter().enumerate() {
        for (n, (look, text)) in line.runs.iter().enumerate() {
            let mut text = text.clone();
            if n + 1 == line.runs.len() {
                text.truncate(text.trim_end().len());
                if i + 1 < lines.len() && !text.ends_with('-') {
                    text.push(' ');
                }
            }
            let family = clean(&look.family);
            body += &format!(
                r#"<w:r><w:rPr><w:rFonts w:ascii="{family}" w:hAnsi="{family}" w:cs="{family}"/>{}{}<w:color w:val="{}"/><w:sz w:val="{size}"/><w:szCs w:val="{size}"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r>"#,
                if look.bold { "<w:b/>" } else { "<w:b w:val=\"0\"/>" },
                if look.slanted { "<w:i/>" } else { "" },
                look.color,
                clean(&text),
                size = look.size,
            );
        }
    }
    body + "</w:p>"
}

fn rows(table: Table, left: f64, larger: &[u32]) -> String {
    let sides: String = ["top", "left", "bottom", "right", "insideH", "insideV"].iter().map(|s| format!(r#"<w:{s} w:val="single" w:sz="4" w:space="0" w:color="auto"/>"#)).collect();
    let grid: String = table.widths.iter().map(|w| format!(r#"<w:gridCol w:w="{}"/>"#, twips(*w))).collect();
    let mut out = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/><w:tblInd w:w="{}" w:type="dxa"/><w:tblBorders>{sides}</w:tblBorders><w:tblLayout w:type="fixed"/><w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="0" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid>{grid}</w:tblGrid>"#,
        twips(table.widths.iter().sum()),
        twips(table.area[0] - left)
    );
    let mut top = table.area[1];
    for (high, cells) in table.rows {
        out += &format!(r#"<w:tr><w:trPr><w:trHeight w:val="{}" w:hRule="atLeast"/></w:trPr>"#, twips(high));
        for cell in cells {
            out += &format!(r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/>"#, twips(cell.right - cell.left));
            if cell.across > 1 {
                out += &format!(r#"<w:gridSpan w:val="{}"/>"#, cell.across);
            }
            match cell.down {
                Down::Single => {}
                Down::First => out += r#"<w:vMerge w:val="restart"/>"#,
                Down::Rest => out += "<w:vMerge/>",
            }
            if let Some(fill) = cell.fill {
                out += &format!(r#"<w:shd w:val="clear" w:color="auto" w:fill="{fill}"/>"#);
            }
            out += "</w:tcPr>";
            let mut above = top;
            for lines in &cell.words {
                out += &paragraph(lines, [cell.left, cell.right], above, larger, "");
                above = end(lines, above);
            }
            if cell.words.is_empty() {
                out += "<w:p/>";
            }
            out += "</w:tc>";
        }
        out += "</w:tr>";
        top += high;
    }
    out + "</w:tbl>"
}

fn save(leaves: Vec<Leaf>, to: impl Write + Seek) -> std::io::Result<()> {
    let mut amounts: HashMap<u32, usize> = HashMap::new();
    for block in leaves.iter().flat_map(|l| &l.blocks) {
        let words: Vec<&Vec<Line>> = match block {
            Block::Words(lines) => vec![lines],
            Block::Table(table) => table.rows.iter().flat_map(|r| &r.1).flat_map(|c| &c.words).collect(),
            Block::Picture { .. } => Vec::new(),
        };
        for lines in words {
            lines.iter().for_each(|l| *amounts.entry(l.size()).or_default() += l.text().len());
        }
    }
    let usual = amounts.iter().max_by_key(|a| a.1).map_or(22, |a| *a.0);
    let mut larger: Vec<u32> = amounts.into_keys().filter(|s| *s as f64 >= usual as f64 * 1.15).collect();
    larger.sort_unstable_by(|a, b| b.cmp(a));

    let mut zip = ZipWriter::new(to);
    let packed = SimpleFileOptions::default();
    let mut body = String::new();
    let mut links = format!(r#"<Relationship Id="styles" Type="{OFFICE}/styles" Target="styles.xml"/><Relationship Id="lists" Type="{OFFICE}/numbering" Target="numbering.xml"/>"#);
    let mut count = 0;
    let last_leaf = leaves.len().saturating_sub(1);
    for (number, leaf) in leaves.into_iter().enumerate() {
        let sides = |block: &Block| match block {
            Block::Words(lines) => lines.iter().map(|l| (l.left, l.top, l.right, l.bottom)).collect::<Vec<_>>(),
            Block::Picture { left, top, wide, high, .. } => vec![(*left, *top, left + wide, top + high)],
            Block::Table(table) => vec![(table.area[0], table.area[1], table.area[2], table.area[3])],
        };
        let all: Vec<_> = leaf.blocks.iter().flat_map(sides).collect();
        let left = all.iter().map(|s| s.0).fold(leaf.wide, f64::min).max(0.0);
        let right = all.iter().map(|s| s.2).fold(0.0, f64::max).min(leaf.wide);
        let top = all.iter().map(|s| s.1).fold(leaf.high, f64::min).max(0.0);
        let low = all.iter().map(|s| s.3).fold(0.0, f64::max).min(leaf.high);
        // Word's lines are a little higher, so the page gets some of its bottom margin.
        let under = ((leaf.high - low) * 0.4).clamp(0.0, 72.0);
        let section = format!(
            r#"<w:sectPr><w:type w:val="nextPage"/><w:pgSz w:w="{}" w:h="{}"{}/><w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr>"#,
            twips(leaf.wide),
            twips(leaf.high),
            if leaf.wide > leaf.high { r#" w:orient="landscape""# } else { "" },
            twips(top),
            twips((leaf.wide - right).max(0.0) * 0.9),
            twips(under),
            twips(left)
        );
        let mut above = top;
        let last_block = leaf.blocks.len().saturating_sub(1);
        for (at, block) in leaf.blocks.into_iter().enumerate() {
            let closing = if at == last_block && number != last_leaf { section.as_str() } else { "" };
            match block {
                Block::Table(table) => {
                    above = table.area[3];
                    body += &rows(table, left, &larger);
                    // Word wants something between two tables, and behind the last one.
                    body += &format!(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/>{closing}</w:pPr></w:p>"#);
                }
                Block::Picture { left: from, top: start, wide, high, data, kind, side } => {
                    count += 1;
                    zip.start_file(format!("word/media/{count}.{kind}"), packed)?;
                    zip.write_all(&data)?;
                    links += &format!(r#"<Relationship Id="p{count}" Type="{OFFICE}/image" Target="media/{count}.{kind}"/>"#);
                    let (w, h) = ((wide * 12700.0) as i64, (high * 12700.0) as i64);
                    let extent = format!(r#"<wp:extent cx="{w}" cy="{h}"/>"#);
                    let (open, close, line) = if side {
                        let (x, y) = ((from * 12700.0) as i64, (start * 12700.0) as i64);
                        let place = format!(r#"<wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>{x}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>{y}</wp:posOffset></wp:positionV>{extent}<wp:wrapSquare wrapText="bothSides"/>"#);
                        (format!(r#"<wp:anchor distT="0" distB="0" distL="114300" distR="114300" simplePos="0" relativeHeight="{count}" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1">{place}"#), "</wp:anchor>", r#" w:line="20" w:lineRule="exact""#)
                    } else {
                        (format!(r#"<wp:inline distT="0" distB="0" distL="0" distR="0">{extent}"#), "</wp:inline>", "")
                    };
                    body += &format!(
                        r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0"{line}/><w:ind w:left="{}"/>{closing}</w:pPr><w:r><w:drawing>{open}<wp:docPr id="{count}" name="Picture {count}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{count}" name="Picture {count}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="p{count}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic>{close}</w:drawing></w:r></w:p>"#,
                        twips((from - left).max(0.0))
                    );
                    if !side {
                        above = start + high;
                    }
                }
                Block::Words(lines) => {
                    body += &paragraph(&lines, [left, right], above, &larger, closing);
                    above = end(&lines, above);
                }
            }
        }
        if number == last_leaf {
            body += &section;
        }
    }
    let mut add = |name: &str, text: String| -> std::io::Result<()> {
        zip.start_file(name, packed)?;
        zip.write_all(text.as_bytes())
    };
    add("[Content_Types].xml", format!(r#"{HEAD}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="jpeg" ContentType="image/jpeg"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#))?;
    let relations = "http://schemas.openxmlformats.org/package/2006/relationships";
    add("_rels/.rels", format!(r#"{HEAD}<Relationships xmlns="{relations}"><Relationship Id="doc" Type="{OFFICE}/officeDocument" Target="word/document.xml"/></Relationships>"#))?;
    add("word/_rels/document.xml.rels", format!(r#"{HEAD}<Relationships xmlns="{relations}">{links}</Relationships>"#))?;
    let headings: String = (1..4).map(|i| format!(r#"<w:style w:type="paragraph" w:styleId="Heading{i}"><w:name w:val="heading {i}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:outlineLvl w:val="{}"/></w:pPr></w:style>"#, i - 1)).collect();
    add("word/styles.xml", format!(r#"{HEAD}<w:styles xmlns:w="{WORD}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>{headings}</w:styles>"#))?;
    let dots: String = ["\u{2022}", "\u{25e6}", "\u{25aa}"].iter().enumerate().map(|(i, dot)| format!(r#"<w:lvl w:ilvl="{i}"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="{dot}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#, 720 * (i + 1))).collect();
    add("word/numbering.xml", format!(r#"{HEAD}<w:numbering xmlns:w="{WORD}"><w:abstractNum w:abstractNumId="0"><w:multiLevelType w:val="hybridMultilevel"/>{dots}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#))?;
    add("word/document.xml", format!(r#"{HEAD}<w:document xmlns:w="{WORD}" xmlns:r="{OFFICE}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body}</w:body></w:document>"#))?;
    zip.finish()?.flush()
}
