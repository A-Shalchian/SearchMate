//! Changing and saving PDFs in a program of its own, so a broken file can only take that one down.

use crate::pages::Pdf;
use crate::pen::{self, Item, Picture};
use crate::{letters, shell, shrink, word};
use pdf_extract::{Document, SaveOptions};
use serde_json::{Value, json};
use std::io::{self, BufWriter, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const ARG: &str = "--change-pdf";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_FILE: u64 = 1 << 30;
const PICTURE_DPI: f32 = 200.0;
/// So many pages are compared before and after a file is made smaller.
const COMPARED: u32 = 40;
const COMPARED_WIDTH: u32 = 900;
const BROKEN: &str = "SearchMate can't change this PDF. It may be damaged.";

pub enum Job {
    /// Puts the items on the pages.
    Place(Vec<Value>),
    /// Writes other words over the letters of a page.
    Retype { page: u32, from: usize, to: usize, text: String },
    Word,
    Text,
    /// One PNG for each page, in a folder.
    Pictures,
    Smaller,
}

pub fn text_item(page: u32, x: f32, y: f32, size: f32, color: [f32; 3], text: &str) -> Value {
    json!({ "page": page, "x": x, "y": y, "size": size, "color": color, "text": text })
}

pub fn picture_item(page: u32, x: f32, y: f32, w: f32, h: f32, file: &Path) -> Value {
    json!({ "page": page, "x": x, "y": y, "w": w, "h": h, "file": file.to_string_lossy() })
}

/// Reads `from` and writes `to`, which only changes when all went well. Gives the sizes of both, or a message for the user.
pub fn run(from: &Path, password: &str, to: &Path, job: Job) -> Result<(u64, u64), String> {
    let job = match job {
        Job::Place(items) => json!({ "do": "place", "items": items }),
        Job::Retype { page, from, to, text } => json!({ "do": "retype", "page": page, "first": from, "last": to, "text": text }),
        Job::Word => json!({ "do": "word" }),
        Job::Text => json!({ "do": "text" }),
        Job::Pictures => json!({ "do": "pictures" }),
        Job::Smaller => json!({ "do": "smaller" }),
    };
    let asked = json!({ "from": from.to_string_lossy(), "password": password, "to": to.to_string_lossy(), "job": job }).to_string();
    let answer = || -> io::Result<Vec<u8>> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg(ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        child.stdin.take().unwrap().write_all(asked.as_bytes())?;
        Ok(child.wait_with_output()?.stdout)
    };
    let answer = answer().map_err(|e| e.to_string())?;
    match serde_json::from_slice::<Value>(&answer) {
        Ok(answer) => match answer["wrong"].as_str() {
            Some(wrong) => Err(wrong.to_owned()),
            None => Ok((answer["before"].as_u64().unwrap_or(0), answer["after"].as_u64().unwrap_or(0))),
        },
        Err(_) => {
            let _ = std::fs::remove_file(beside(to));
            Err(BROKEN.into())
        }
    }
}

fn beside(to: &Path) -> PathBuf {
    let mut name = to.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

/// The other program's side.
pub fn serve() {
    let mut asked = String::new();
    if io::stdin().read_to_string(&mut asked).is_err() {
        return;
    }
    let Ok(asked) = serde_json::from_str::<Value>(&asked) else { return };
    let answer = match work(&asked) {
        Ok((before, after)) => json!({ "before": before, "after": after }),
        Err(wrong) => json!({ "wrong": wrong }),
    };
    let _ = io::stdout().write_all(answer.to_string().as_bytes());
}

fn text_of<'a>(from: &'a Value, key: &str) -> &'a str {
    from[key].as_str().unwrap_or_default()
}

fn number(from: &Value, key: &str) -> f64 {
    from[key].as_f64().unwrap_or(0.0)
}

pub fn open(path: &Path, password: &str) -> Result<Document, String> {
    if path.metadata().map_err(|e| e.to_string())?.len() > MAX_FILE {
        return Err("This PDF is too large to change.".into());
    }
    letters::open(path, password).ok_or_else(|| BROKEN.to_owned())
}

fn work(asked: &Value) -> Result<(u64, u64), String> {
    shell::init_thread();
    let (from, to) = (PathBuf::from(text_of(asked, "from")), PathBuf::from(text_of(asked, "to")));
    let (password, job) = (text_of(asked, "password"), &asked["job"]);
    let words = |e: io::Error| e.to_string();
    let shown = || Pdf::unlock(&from, password).map_err(|_| BROKEN.to_owned());
    if job["do"] == "pictures" {
        return pictures(&shown()?, &to);
    }
    let before = from.metadata().map_err(words)?.len();
    let mut doc = open(&from, password)?;
    let lock = doc.encryption_state.clone();
    let part = beside(&to);
    let mut file = BufWriter::new(std::fs::File::create(&part).map_err(words)?);
    let done = (|| {
        match text_of(job, "do") {
            "word" => return word::write(&mut doc, &shown()?, &mut file),
            "text" => return file.write_all(plain(&mut doc).as_bytes()).map_err(words),
            "place" => {
                for item in job["items"].as_array().into_iter().flatten() {
                    pen::place(&mut doc, &item_from(item)?)?;
                }
            }
            "retype" => pen::retype(&mut doc, number(job, "page") as u32, number(job, "first") as usize, number(job, "last") as usize, text_of(job, "text"))?,
            "smaller" => shrink::shrink(&mut doc),
            _ => return Err(BROKEN.into()),
        }
        if let Some(lock) = &lock {
            doc.encryption_state = None;
            doc.trailer.remove(b"Encrypt");
            doc.encrypt(lock).map_err(|e| e.to_string())?;
        }
        if job["do"] == "smaller" && lock.is_none() {
            let options = SaveOptions::builder().use_object_streams(true).use_xref_streams(true).compression_level(9).build();
            doc.save_with_options(&mut file, options).map_err(|e| e.to_string())
        } else {
            doc.save_to(&mut file).map_err(|e| e.to_string())
        }
    })();
    let done = done.and_then(|_| file.flush().map_err(words));
    drop(file);
    let done = done.and_then(|_| {
        let after = part.metadata().map_err(words)?.len();
        if job["do"] == "smaller" {
            if after >= before {
                return Err("This PDF is already as small as it gets without losing quality.".into());
            }
            same_pages(&shown()?, &Pdf::unlock(&part, password).map_err(|_| BROKEN)?)?;
        }
        std::fs::rename(&part, &to).map_err(|_| "The file can't be written. It may be open in another program.")?;
        Ok((before, after))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

fn item_from(item: &Value) -> Result<Item, String> {
    let page = number(item, "page") as u32;
    let (x, y) = (number(item, "x"), number(item, "y"));
    if item["file"].is_string() {
        let picture = read_picture(Path::new(text_of(item, "file"))).ok_or("The picture can't be used.")?;
        return Ok(Item::Picture { page, x, y, w: number(item, "w"), h: number(item, "h"), picture });
    }
    let color = [0, 1, 2].map(|i| item["color"][i].as_f64().unwrap_or(0.0));
    Ok(Item::Text { page, x, y, size: number(item, "size"), color, text: text_of(item, "text").to_owned() })
}

pub fn read_picture(path: &Path) -> Option<Picture> {
    let mut decoder = png::Decoder::new(io::BufReader::new(std::fs::File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;
    data.truncate(info.buffer_size());
    let pixels = match info.color_type {
        png::ColorType::Rgba => data,
        png::ColorType::GrayscaleAlpha => data.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        _ => return None,
    };
    Some(Picture { pixels, width: info.width, height: info.height })
}

fn plain(doc: &mut Document) -> String {
    let pages = doc.get_pages().into_keys().map(|number| {
        let letters = letters::drawn(doc, number).map(|d| d.letters).unwrap_or_default();
        letters::text(&letters, 0, letters.len())
    });
    pages.collect::<Vec<_>>().join("\r\n\r\n")
}

fn pictures(shown: &Pdf, to: &Path) -> Result<(u64, u64), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let digits = shown.pages().to_string().len();
    let mut after = 0;
    for page in 0..shown.pages() {
        let wide = shown.size(page).ok_or(BROKEN)?.0 / 96.0 * PICTURE_DPI;
        let sheet = shown.sheet(page, wide.clamp(1.0, 8000.0) as u32).ok_or(BROKEN)?;
        let png = crate::pages::png(&sheet.pixels, sheet.width, sheet.height).ok_or(BROKEN)?;
        std::fs::write(to.join(format!("Page {:0digits$}.png", page + 1)), &png).map_err(|e| e.to_string())?;
        after += png.len() as u64;
    }
    Ok((0, after))
}

/// A smaller file is only kept when its pages look the same to the last dot.
fn same_pages(old: &Pdf, new: &Pdf) -> Result<(), String> {
    let pages = old.pages();
    let step = pages.div_ceil(COMPARED).max(1) as usize;
    let same = |i: u32| match (old.sheet(i, COMPARED_WIDTH), new.sheet(i, COMPARED_WIDTH)) {
        (Some(a), Some(b)) => a.width == b.width && a.pixels == b.pixels,
        (None, None) => true,
        _ => false,
    };
    if new.pages() == pages && (0..pages).step_by(step).all(same) {
        Ok(())
    } else {
        Err("This PDF can't be made smaller without changing how it looks.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_extract::{Dictionary, Object, dictionary};

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("searchmate-work-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn file(&self, name: &str, data: &[u8]) -> PathBuf {
            std::fs::write(self.0.join(name), data).unwrap();
            self.0.join(name)
        }

        fn change(&self, from: &Path, job: Value) -> Result<PathBuf, String> {
            let to = self.0.join("changed.pdf");
            work(&json!({ "from": from, "password": "", "to": to, "job": job })).map(|_| to)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn text(path: &Path) -> String {
        plain(&mut open(path, "").unwrap())
    }

    fn retype(folder: &Folder, from: &Path, old: &str, new: &str) -> Result<PathBuf, String> {
        let letters = letters::drawn(&mut open(from, "").unwrap(), 1).unwrap().letters;
        let (first, last) = letters::find(&letters, old)[0];
        folder.change(from, json!({ "do": "retype", "page": 0, "first": first, "last": last, "text": new }))
    }

    fn with(change: impl FnOnce(&mut Document, pdf_extract::ObjectId)) -> Vec<u8> {
        let mut doc = Document::load_mem(&crate::pages::sample("Hello world")).unwrap();
        let page = doc.get_pages()[&1];
        change(&mut doc, page);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn writes_over_words() {
        let folder = Folder::new("retype");
        let from = folder.file("a.pdf", &crate::pages::sample("Hello world"));
        for (old, new) in [("Hello world", "Hello lord"), ("Hello world", "Held world"), ("world", "world peace"), ("Hello world", "Bye world"), ("Hello world", "H"), ("Hello world", "42 \u{e9}t\u{e9}s")] {
            let to = retype(&folder, &from, old, new).unwrap();
            assert_eq!(text(&to), "Hello world".replace(old, new), "{old} to {new}");
        }
        assert_eq!(text(&retype(&folder, &from, "Hello world", "").unwrap()), "");
        assert!(retype(&folder, &from, "world", "\u{645}\u{631}").is_err());
    }

    #[test]
    fn letters_behind_a_change_move_along() {
        let folder = Folder::new("move");
        let from = folder.file("a.pdf", &crate::pages::sample("One two three"));
        let place = |path: &Path, word: &str| {
            let letters = letters::drawn(&mut open(path, "").unwrap(), 1).unwrap().letters;
            let found = letters::find(&letters, word)[0];
            (letters[found.0], letters[found.1 - 1])
        };
        let (before, _) = place(&from, "three");
        let to = retype(&folder, &from, "One two three", "One too two three").unwrap();
        let (after, end) = place(&to, "three");
        let (_, middle) = place(&to, "two");
        assert!(after.left > before.left && after.left > middle.right && end.right < u16::MAX);
        assert_eq!((after.top, after.bottom), (before.top, before.bottom));
    }

    #[test]
    fn changes_text_in_a_shared_part() {
        let folder = Folder::new("part");
        let data = with(|doc, page| {
            let resources = crate::written::own_resources(doc, doc.get_dictionary(page).unwrap().get(b"Resources").ok());
            let words = b"BT /F1 12 Tf 10 10 Td (Inside a part) Tj ET".to_vec();
            let part = doc.add_object(pdf_extract::Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 200.into(), 50.into()], "Resources" => resources.clone() },
                words,
            ));
            let mut resources = resources;
            crate::written::put(&mut resources, b"XObject", b"X1".to_vec(), part.into());
            let steps = doc.add_object(pdf_extract::Stream::new(Dictionary::new(), b"q 1 0 0 1 100 100 cm /X1 Do Q".to_vec()));
            let page = doc.get_dictionary_mut(page).unwrap();
            page.set("Contents", steps);
            page.set("Resources", resources);
        });
        let from = folder.file("a.pdf", &data);
        let letters = letters::drawn(&mut open(&from, "").unwrap(), 1).unwrap().letters;
        let share = letters[0].left as f64 / u16::MAX as f64;
        assert!((share - 110.0 / 400.0).abs() < 0.001, "{share}");
        assert_eq!(text(&retype(&folder, &from, "a part", "the part").unwrap()), "Inside the part");
    }

    #[test]
    fn puts_text_and_pictures_on_turned_pages() {
        let folder = Folder::new("place");
        let ink = crate::ink::typed("Sam").unwrap();
        let picture = folder.0.join("ink.png");
        assert!(crate::ink::save(&ink, &picture));
        for turned in [0, 90, 180, 270] {
            let data = with(|doc, page| doc.get_dictionary_mut(page).unwrap().set("Rotate", turned));
            let from = folder.file("a.pdf", &data);
            let items = [text_item(0, 0.25, 0.5, 10.0, [1.0, 0.0, 0.0], "Paid\nin full"), picture_item(0, 0.6, 0.6, 0.2, 0.2, &picture)];
            let to = folder.change(&from, json!({ "do": "place", "items": items })).unwrap();
            let letters = letters::drawn(&mut open(&to, "").unwrap(), 1).unwrap().letters;
            let (at, _) = letters::find(&letters, "Paid in full")[0];
            let share = |v: u16| v as f64 / u16::MAX as f64;
            assert!((share(letters[at].left) - 0.25).abs() < 0.001 && (share(letters[at].top) - 0.5).abs() < 0.02, "{turned}: {:?}", letters[at]);
            let shown = Pdf::unlock(&to, "").map_err(|_| ()).unwrap().sheet(0, 400).unwrap();
            let blue = |x: f64, y: f64, w: f64, h: f64| {
                let (left, top) = ((x * shown.width as f64) as u32, (y * shown.height as f64) as u32);
                let (right, low) = (((x + w) * shown.width as f64) as u32, ((y + h) * shown.height as f64) as u32);
                let spots = (top..low).flat_map(|y| (left..right).map(move |x| ((y * shown.width + x) * 3) as usize));
                spots.filter(|i| shown.pixels[*i] < 120 && shown.pixels[i + 2] > shown.pixels[*i] + 40).count()
            };
            assert!(blue(0.6, 0.6, 0.2, 0.2) > 20, "{turned}");
            assert_eq!(blue(0.0, 0.0, 1.0, 1.0), blue(0.59, 0.59, 0.22, 0.22), "{turned}");
        }
    }

    #[test]
    fn makes_smaller_files_that_look_the_same() {
        let folder = Folder::new("smaller");
        let data = with(|doc, _| {
            for _ in 0..3 {
                doc.add_object(pdf_extract::Stream::new(dictionary! { "Unused" => true }, vec![7; 20_000]));
            }
        });
        let from = folder.file("a.pdf", &data);
        let to = folder.change(&from, json!({ "do": "smaller" })).unwrap();
        assert!(to.metadata().unwrap().len() < 3000);
        assert_eq!(text(&to), "Hello world");
        let again = folder.0.join("b.pdf");
        std::fs::copy(&to, &again).unwrap();
        assert!(folder.change(&again, json!({ "do": "smaller" })).is_err());
        assert!(!folder.0.join("changed.pdf.part").exists());
    }

    #[test]
    fn saves_as_word_and_text() {
        let folder = Folder::new("word");
        let from = folder.file("a.pdf", &crate::pages::sample("Fish & chips"));
        let file = |job: &str| std::fs::File::open(folder.change(&from, json!({ "do": job })).unwrap()).unwrap();
        let mut zip = zip::ZipArchive::new(file("word")).unwrap();
        let mut body = String::new();
        zip.by_name("word/document.xml").unwrap().read_to_string(&mut body).unwrap();
        assert!(body.contains("Fish &amp; chips") && body.contains(r#"w:ascii="Arial""#) && body.contains(r#"<w:sz w:val="48"/>"#), "{body}");
        assert!(["[Content_Types].xml", "_rels/.rels", "word/styles.xml", "word/_rels/document.xml.rels"].iter().all(|n| zip.by_name(n).is_ok()));
        let mut plain = String::new();
        file("text").read_to_string(&mut plain).unwrap();
        assert_eq!(plain, "Fish & chips");
    }

    #[test]
    fn a_locked_file_stays_locked() {
        use pdf_extract::encryption::Permissions;
        use pdf_extract::{EncryptionState, EncryptionVersion, StringFormat};
        let folder = Folder::new("locked");
        let mut doc = Document::load_mem(&crate::pages::sample("Hello world")).unwrap();
        let id = || Object::String(vec![7; 16], StringFormat::Hexadecimal);
        doc.trailer.set("ID", vec![id(), id()]);
        let version = EncryptionVersion::V2 { document: &doc, owner_password: "boss", user_password: "key", key_length: 128, permissions: Permissions::all() };
        let lock = EncryptionState::try_from(version).unwrap();
        doc.encrypt(&lock).unwrap();
        let from = folder.0.join("a.pdf");
        doc.save(&from).unwrap();
        let to = folder.0.join("b.pdf");
        let job = json!({ "do": "retype", "page": 0, "first": 0, "last": 11, "text": "Hello lord" });
        work(&json!({ "from": from, "password": "key", "to": to, "job": job })).unwrap();
        assert!(Pdf::unlock(&to, "").is_err() && Pdf::unlock(&to, "key").is_ok());
        assert_eq!(plain(&mut open(&to, "key").unwrap()), "Hello lord");
    }

    #[test]
    fn a_broken_file_changes_nothing() {
        let folder = Folder::new("broken");
        let from = folder.file("a.pdf", b"%PDF-1.4 nothing here");
        folder.file("changed.pdf", b"old");
        assert!(folder.change(&from, json!({ "do": "smaller" })).is_err());
        assert_eq!(std::fs::read(folder.0.join("changed.pdf")).unwrap(), b"old");
    }
}
