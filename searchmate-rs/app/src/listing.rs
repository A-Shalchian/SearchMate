use searchmate_core::{fileops, recycle_bin};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const HIDDEN: u32 = 0x2;
const DIRECTORY: u32 = 0x10;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: u64,
    /// When it arrived in this folder's drive. A download can keep an old modified date.
    pub added: u64,
    pub folder: Option<String>,
    /// Shown in place of the folder, for example the line where a text was found.
    pub note: Option<String>,
    /// Where it is inside the Recycle Bin. The folder is then the one it was deleted from.
    pub bin: Option<PathBuf>,
}

pub fn read_bin() -> io::Result<Vec<Item>> {
    let item = |d: recycle_bin::Deleted| Item {
        name: d.home.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        is_dir: d.is_dir,
        size: d.size,
        modified: d.modified,
        added: d.deleted,
        folder: d.home.parent().map(|p| p.to_string_lossy().into_owned()),
        note: None,
        bin: Some(d.now),
    };
    Ok(recycle_bin::list()?.into_iter().map(item).collect())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SortBy {
    Name,
    Modified,
    Size,
    Added,
}

impl SortBy {
    pub const ALL: [SortBy; 4] = [SortBy::Name, SortBy::Modified, SortBy::Size, SortBy::Added];
}

pub fn read(dir: &Path, show_hidden: bool) -> io::Result<Vec<Item>> {
    if fileops::misread(dir) {
        return Err(io::Error::other(fileops::ODD_NAME));
    }
    let mut items = Vec::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let attributes = meta.file_attributes();
        if attributes & HIDDEN != 0 && !show_hidden {
            continue;
        }
        items.push(Item {
            name: entry.file_name().to_string_lossy().into_owned(),
            // Junctions report is_dir() == false, but the attribute is set and they open as folders.
            is_dir: attributes & DIRECTORY != 0,
            size: if attributes & DIRECTORY != 0 { 0 } else { meta.file_size() },
            modified: meta.last_write_time(),
            added: meta.creation_time(),
            folder: None,
            note: None,
            bin: None,
        });
    }
    Ok(items)
}

pub fn fill_sizes(items: &mut [Item], sizes: &HashMap<String, u64>) {
    for item in items.iter_mut().filter(|i| i.is_dir) {
        if let Some(size) = sizes.get(&item.name) {
            item.size = *size;
        }
    }
}

pub fn sort(items: &mut [Item], by: SortBy, ascending: bool) {
    items.sort_by(|a, b| {
        let order = match by {
            SortBy::Name => natural_cmp(&a.name, &b.name),
            SortBy::Modified => a.modified.cmp(&b.modified),
            SortBy::Size => a.size.cmp(&b.size),
            SortBy::Added => a.added.cmp(&b.added),
        };
        let order = if ascending { order } else { order.reverse() };
        let folders_first = if by == SortBy::Added { Ordering::Equal } else { b.is_dir.cmp(&a.is_dir) };
        folders_first.then(order).then_with(|| natural_cmp(&a.name, &b.name))
    });
}

fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut x = a.chars().flat_map(char::to_lowercase).peekable();
    let mut y = b.chars().flat_map(char::to_lowercase).peekable();
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let (m, n) = (digits(&mut x), digits(&mut y));
                match m.len().cmp(&n.len()).then_with(|| m.cmp(&n)) {
                    Ordering::Equal => {}
                    other => return other,
                }
            }
            (Some(p), Some(q)) if p == q => {
                x.next();
                y.next();
            }
            (Some(p), Some(q)) => return p.cmp(&q),
        }
    }
}

fn digits(it: &mut std::iter::Peekable<impl Iterator<Item = char>>) -> String {
    let mut run = String::new();
    while let Some(c) = it.next_if(char::is_ascii_digit) {
        if !(c == '0' && run.is_empty()) {
            run.push(c);
        }
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, is_dir: bool, size: u64) -> Item {
        Item { name: name.into(), is_dir, size, modified: 0, added: 0, folder: None, note: None, bin: None }
    }

    fn names(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    #[test]
    fn folders_first_and_numbers_in_order() {
        let mut v = vec![item("file10", false, 1), item("File2", false, 9), item("zed", true, 0), item("file010", false, 5)];
        sort(&mut v, SortBy::Name, true);
        assert_eq!(names(&v), ["zed", "File2", "file010", "file10"]);
        sort(&mut v, SortBy::Size, false);
        assert_eq!(names(&v), ["zed", "File2", "file010", "file10"]);
    }

    #[test]
    fn latest_added_mixes_folders_and_files() {
        let added = |name, is_dir, added| Item { added, ..item(name, is_dir, 0) };
        let mut v = vec![added("old folder", true, 1), added("newest.zip", false, 9), added("new folder", true, 5)];
        sort(&mut v, SortBy::Added, false);
        assert_eq!(names(&v), ["newest.zip", "new folder", "old folder"]);
    }

    #[test]
    fn reads_a_folder_and_reports_missing_ones() {
        let dir = std::env::temp_dir().join(format!("sm-list-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let mut v = read(&dir, false).unwrap();
        sort(&mut v, SortBy::Name, true);
        assert_eq!(names(&v), ["inner", "a.txt"]);
        assert_eq!(v[1].size, 5);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(read(&dir, false).is_err());
    }
}
