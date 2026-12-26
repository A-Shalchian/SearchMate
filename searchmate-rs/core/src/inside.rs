use std::io::{self, Read, Write};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// Starts this program as a separate reader, so a broken PDF can only take the reader down.
pub const ARG: &str = "--read-documents";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL: u32 = 0x4000;
const MAX_FILE: u64 = 64 << 20;
const MAX_TEXT: usize = 32 << 20;
const PATIENCE: Duration = Duration::from_secs(10);
const SNIPPET: usize = 160;
/// Offline, or stored online only: reading the file would start a download.
const NOT_ON_DISK: u32 = 0x1000 | 0x40_0000;

#[derive(Debug, PartialEq, Clone)]
pub struct Found {
    pub line: usize,
    pub text: String,
}

pub struct Finder {
    lower: String,
    reader: Option<Reader>,
}

impl Finder {
    pub fn new(text: &str) -> Finder {
        Finder { lower: text.to_lowercase(), reader: None }
    }

    /// The first line of the file that has the text.
    pub fn first(&mut self, path: &Path) -> Option<Found> {
        let meta = path.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FILE || meta.file_attributes() & NOT_ON_DISK != 0 {
            return None;
        }
        let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        if is_document(&ext) {
            let text = self.read_document(path)?;
            return find(&text, &self.lower);
        }
        let mut data = Vec::new();
        let mut file = std::fs::File::open(crate::fileops::real(path)).ok()?;
        Read::by_ref(&mut file).take(4096).read_to_end(&mut data).ok()?;
        if data.contains(&0) && !data.starts_with(&[0xFF, 0xFE]) && !data.starts_with(&[0xFE, 0xFF]) {
            return None;
        }
        file.read_to_end(&mut data).ok()?;
        find(&decode(&data), &self.lower)
    }

    fn read_document(&mut self, path: &Path) -> Option<String> {
        if self.reader.is_none() {
            self.reader = Reader::start().ok();
        }
        let answer = self.reader.as_mut()?.read(path);
        if answer.is_none() {
            self.reader = None;
        }
        answer
    }
}

fn is_document(ext: &str) -> bool {
    matches!(ext, "pdf" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp")
}

fn decode(data: &[u8]) -> String {
    let wide = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.chunks_exact(2).map(|c| unit([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match data {
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        data => String::from_utf8_lossy(data).into_owned(),
    }
}

fn find(text: &str, lower: &str) -> Option<Found> {
    let ascii = lower.is_ascii();
    let has = |line: &str| {
        if ascii { find_ascii(line.as_bytes(), lower.as_bytes()) } else { line.to_lowercase().contains(lower) }
    };
    if !has(text) {
        return None;
    }
    let (i, line) = text.lines().enumerate().find(|(_, line)| has(line))?;
    let line = line.trim();
    let at = line.to_lowercase().find(lower).unwrap_or(0);
    let start = (0..=at.saturating_sub(40).min(line.len())).rev().find(|&i| line.is_char_boundary(i)).unwrap_or(0);
    Some(Found { line: i + 1, text: line[start..].chars().take(SNIPPET).collect() })
}

fn find_ascii(text: &[u8], lower: &[u8]) -> bool {
    let Some(&first) = lower.first() else { return false };
    let upper = first.to_ascii_uppercase();
    memchr::memchr2_iter(first, upper, text).any(|i| text.get(i..i + lower.len()).is_some_and(|t| t.eq_ignore_ascii_case(lower)))
}

struct Reader {
    child: Child,
    input: ChildStdin,
    answers: Receiver<String>,
}

impl Reader {
    fn start() -> io::Result<Reader> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg(ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL)
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let (send, answers) = channel();
        std::thread::spawn(move || {
            while let Ok(text) = take(&mut output) {
                if send.send(text).is_err() {
                    return;
                }
            }
        });
        Ok(Reader { child, input, answers })
    }

    fn read(&mut self, path: &Path) -> Option<String> {
        give(&mut self.input, &path.to_string_lossy()).ok()?;
        self.answers.recv_timeout(PATIENCE).ok()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn give(to: &mut impl Write, text: &str) -> io::Result<()> {
    to.write_all(&(text.len() as u32).to_le_bytes())?;
    to.write_all(text.as_bytes())?;
    to.flush()
}

fn take(from: &mut impl Read) -> io::Result<String> {
    let mut len = [0u8; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_TEXT {
        return Err(io::Error::other("too long"));
    }
    let mut text = vec![0u8; len];
    from.read_exact(&mut text)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// The reader's side: a path comes in, the text of that document goes out.
pub fn serve() {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    while let Ok(path) = take(&mut input) {
        let mut text = document_text(Path::new(&path)).unwrap_or_default();
        if text.len() > MAX_TEXT {
            let end = (0..=MAX_TEXT).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
            text.truncate(end);
        }
        if give(&mut output, &text).is_err() {
            return;
        }
    }
}

fn document_text(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    if ext == "pdf" {
        return pdf_extract::extract_text(path).ok();
    }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let names: Vec<String> = zip.file_names().flatten().filter(|n| has_text(n)).map(|n| n.into_owned()).collect();
    let mut out = String::new();
    for name in names {
        let mut xml = String::new();
        if zip.by_name(&name).ok()?.take(MAX_TEXT as u64).read_to_string(&mut xml).is_ok() {
            strip_tags(&xml, &mut out);
        }
        if out.len() > MAX_TEXT {
            break;
        }
    }
    Some(out)
}

fn has_text(name: &str) -> bool {
    name.ends_with(".xml")
        && (name == "content.xml"
            || name == "word/document.xml"
            || name == "xl/sharedStrings.xml"
            || name.starts_with("word/header")
            || name.starts_with("word/footer")
            || name.starts_with("word/footnotes")
            || (name.starts_with("ppt/slides/slide") && !name.contains("_rels")))
}

fn strip_tags(xml: &str, out: &mut String) {
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        push_plain(&rest[..open], out);
        let Some(close) = rest[open..].find('>') else { return };
        let tag = &rest[open + 1..open + close];
        if matches!(tag, "/w:p" | "/a:p" | "/si" | "/text:p" | "/text:h" | "w:br/") {
            out.push('\n');
        }
        rest = &rest[open + close + 1..];
    }
}

fn push_plain(text: &str, out: &mut String) {
    if text.contains('&') {
        out.push_str(&text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&"));
    } else {
        out.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_lines() {
        let found = find("one\n  The Net Income was 5\nthree", "net income").unwrap();
        assert_eq!(found, Found { line: 2, text: "The Net Income was 5".into() });
        assert!(find("nothing", "net").is_none());
        assert_eq!(find("a\nÜBER uns", "über").unwrap().line, 2);
        assert!(find_ascii(b"xxNeedle", b"needle") && !find_ascii(b"need", b"needle"));
        let long = format!("{}needle", "é".repeat(300));
        assert!(find(&long, "needle").unwrap().text.contains("needle"));
    }

    #[test]
    fn looks_in_files_without_an_ending_and_in_both_kinds_of_utf_16() {
        let root = std::env::temp_dir().join(format!("sm-plain-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let units = |unit: fn(u16) -> [u8; 2]| "\u{feff}one\nThe needle".encode_utf16().flat_map(unit).collect::<Vec<u8>>();
        let files = [("README", b"one\nThe needle".to_vec()), ("a.txt", units(u16::to_le_bytes)), ("b.txt", units(u16::to_be_bytes)), ("program", b"\0needle".to_vec())];
        let mut finder = Finder::new("Needle");
        let found = files.map(|(name, data)| {
            std::fs::write(root.join(name), data).unwrap();
            finder.first(&root.join(name)).map(|f| f.line)
        });
        assert_eq!(found, [Some(2), Some(2), Some(2), None]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_pdf_text() {
        let file = std::env::temp_dir().join(format!("sm-inside-{}.pdf", std::process::id()));
        std::fs::write(&file, crate::pages::sample("Net income")).unwrap();
        let text = document_text(&file).unwrap();
        assert!(find(&text, "net income").is_some(), "{text:?}");
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn reads_word_text() {
        let mut out = String::new();
        strip_tags("<w:p><w:t>Tom &amp; Jerry</w:t></w:p><w:p><w:t>two</w:t></w:p>", &mut out);
        assert_eq!(out, "Tom & Jerry\ntwo\n");
    }
}
