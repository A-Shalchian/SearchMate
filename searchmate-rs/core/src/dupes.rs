use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

const START: usize = 64 << 10;
const NOT_ON_DISK: u32 = 0x1000 | 0x40_0000;
const SKIP: &[&str] = &["$Recycle.Bin", "System Volume Information", ".git", "node_modules"];

#[derive(Debug)]
pub struct Group {
    pub size: u64,
    pub files: Vec<PathBuf>,
}

#[derive(Default)]
pub struct Work {
    pub cancel: AtomicBool,
    pub checked: AtomicU64,
}

/// Files with exactly the same contents, the biggest waste first.
pub fn find(dir: &Path, min: u64, work: &Work) -> Vec<Group> {
    let files = Mutex::new(HashMap::<u64, Vec<PathBuf>>::new());
    collect(dir, min.max(1), &files, work);
    let same_size: Vec<(u64, Vec<PathBuf>)> = files.into_inner().unwrap().into_iter().filter(|(_, f)| f.len() > 1).collect();
    let mut groups: Vec<Group> = same_size
        .into_par_iter()
        .flat_map_iter(|(size, files)| {
            let starts = split(real_copies(files), work, |f| hash(f, START as u64));
            let whole = if size <= START as u64 { starts } else { starts.into_iter().flat_map(|g| split(g, work, |f| hash(f, u64::MAX))).collect() };
            whole.into_iter().map(move |mut files| {
                files.sort();
                Group { size, files }
            })
        })
        .collect();
    groups.sort_by(|a, b| (b.size * (b.files.len() as u64 - 1)).cmp(&(a.size * (a.files.len() as u64 - 1))).then(a.files.cmp(&b.files)));
    groups
}

fn collect(dir: &Path, min: u64, files: &Mutex<HashMap<u64, Vec<PathBuf>>>, work: &Work) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    if work.cancel.load(Relaxed) {
        return;
    }
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if crate::fileops::misread(Path::new(&entry.file_name())) {
            continue;
        }
        if meta.is_dir() {
            if !SKIP.iter().any(|s| *s == entry.file_name()) {
                folders.push(entry.path());
            }
        } else if meta.is_file() && meta.len() >= min && meta.file_attributes() & NOT_ON_DISK == 0 {
            files.lock().unwrap().entry(meta.len()).or_default().push(entry.path());
        }
    }
    folders.par_iter().for_each(|f| collect(f, min, files, work));
}

/// Two names for one file on disk are not a copy: deleting one frees nothing.
fn real_copies(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    files.into_iter().filter(|f| file_id(f).is_ok_and(|id| seen.insert(id))).collect()
}

fn file_id(path: &Path) -> io::Result<(u32, u32, u32)> {
    let file = File::open(path)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}

fn split(files: Vec<PathBuf>, work: &Work, hash: impl Fn(&Path) -> io::Result<blake3::Hash>) -> Vec<Vec<PathBuf>> {
    let mut by_hash: HashMap<blake3::Hash, Vec<PathBuf>> = HashMap::new();
    if files.len() < 2 {
        return Vec::new();
    }
    for file in files {
        if work.cancel.load(Relaxed) {
            return Vec::new();
        }
        work.checked.fetch_add(1, Relaxed);
        if let Ok(hash) = hash(&file) {
            by_hash.entry(hash).or_default().push(file);
        }
    }
    by_hash.into_values().filter(|g| g.len() > 1).collect()
}

fn hash(path: &Path, limit: u64) -> io::Result<blake3::Hash> {
    let mut file = File::open(path)?.take(limit);
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; START];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hasher.finalize()),
            n => hasher.update(&buffer[..n]),
        };
    }
}

/// Reads both files to the end.
pub fn same(a: &Path, b: &Path) -> bool {
    let id = |f| file_id(f).ok();
    id(a) != id(b) && matches!((hash(a, u64::MAX), hash(b, u64::MAX)), (Ok(x), Ok(y)) if x == y)
}
