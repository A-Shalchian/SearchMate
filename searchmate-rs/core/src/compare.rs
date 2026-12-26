use rayon::prelude::*;
use std::collections::BTreeMap;
use crate::fileops::real;
use std::fs::{File, Metadata};
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// FAT drives and zip files round times to two seconds.
const SAME_TIME: u64 = 20_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    OnlyLeft,
    OnlyRight,
    NewerLeft,
    NewerRight,
    Different,
    /// At least one side can't be read, so it is not known what is missing.
    Unread,
}

#[derive(Debug, PartialEq, Clone)]
pub struct Difference {
    pub path: PathBuf,
    pub kind: Kind,
    pub is_dir: bool,
}

/// A folder that exists on one side only is one difference, not one for each file in it.
pub fn folders(left: &Path, right: &Path, cancel: &AtomicBool) -> std::io::Result<Vec<Difference>> {
    std::fs::read_dir(left)?;
    std::fs::read_dir(right)?;
    let mut found = Vec::new();
    walk(left, right, Path::new(""), cancel, &mut found);
    Ok(found)
}

fn list(dir: &Path) -> std::io::Result<BTreeMap<String, (PathBuf, Metadata)>> {
    std::fs::read_dir(real(dir))?
        .map(|entry| entry.and_then(|e| Ok((e.file_name().to_string_lossy().to_lowercase(), (e.file_name().into(), e.metadata()?)))))
        .collect()
}

fn walk(left: &Path, right: &Path, at: &Path, cancel: &AtomicBool, out: &mut Vec<Difference>) {
    if cancel.load(Relaxed) {
        return;
    }
    let (Ok(a), Ok(mut b)) = (list(&left.join(at)), list(&right.join(at))) else {
        return out.push(Difference { path: at.into(), kind: Kind::Unread, is_dir: true });
    };
    let mut both = Vec::new();
    for (key, (name, meta)) in a {
        match b.remove(&key) {
            Some((_, other)) => both.push((at.join(name), meta, other)),
            None => out.push(Difference { path: at.join(name), kind: Kind::OnlyLeft, is_dir: meta.is_dir() }),
        }
    }
    out.extend(b.into_values().map(|(name, meta)| Difference { path: at.join(name), kind: Kind::OnlyRight, is_dir: meta.is_dir() }));
    let inner: Vec<Vec<Difference>> = both
        .into_par_iter()
        .map(|(path, a, b)| {
            let mut found = Vec::new();
            if a.is_dir() && b.is_dir() {
                walk(left, right, &path, cancel, &mut found);
            } else if let Some(kind) = differ(&left.join(&path), &a, &right.join(&path), &b) {
                found.push(Difference { path, kind, is_dir: false });
            }
            found
        })
        .collect();
    out.extend(inner.into_iter().flatten());
}

fn differ(left: &Path, a: &Metadata, right: &Path, b: &Metadata) -> Option<Kind> {
    if a.is_dir() != b.is_dir() {
        return Some(Kind::Different);
    }
    let (time_a, time_b) = (a.last_write_time(), b.last_write_time());
    let same_time = time_a.abs_diff(time_b) <= SAME_TIME;
    if a.len() == b.len() && (same_time || same_contents(left, right)) {
        return None;
    }
    Some(if same_time { Kind::Different } else if time_a > time_b { Kind::NewerLeft } else { Kind::NewerRight })
}

fn same_contents(a: &Path, b: &Path) -> bool {
    let (Ok(mut a), Ok(mut b)) = (File::open(real(a)), File::open(real(b))) else { return false };
    let (mut x, mut y) = (vec![0u8; 64 << 10], vec![0u8; 64 << 10]);
    loop {
        match (fill(&mut a, &mut x), fill(&mut b, &mut y)) {
            (Some(0), Some(0)) => return true,
            (Some(n), Some(m)) if x[..n] == y[..m] => {}
            _ => return false,
        }
    }
}

fn fill(file: &mut File, buffer: &mut [u8]) -> Option<usize> {
    let mut at = 0;
    while at < buffer.len() {
        match file.read(&mut buffer[at..]).ok()? {
            0 => break,
            n => at += n,
        }
    }
    Some(at)
}
