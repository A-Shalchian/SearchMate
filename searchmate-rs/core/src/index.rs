use crate::config::{self, Old};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const SKIP_DIRS: &[&str] = &[
    "node_modules", "$Recycle.Bin", "System Volume Information", "Windows", "ProgramData", "AppData",
    "Recovery", ".git", ".svn", ".hg", "cache", "Cache", ".cache", "tmp", "temp", "Temp", ".tmp",
    "__pycache__", "Application Data", "Local Settings", "Cookies", "NetHood", "PrintHood", "Recent",
    "SendTo", "Start Menu", "Templates", "My Documents", "My Pictures", "My Music", "My Videos", "dist",
    "build", "target",
];

const SKIP_EXTS: &[&str] = &["dll", "exe", "sys", "msi", "cab", "log", "tmp", "temp", "bak", "swp"];

const BULK_DIRS: &[&str] = &["node_modules", ".git", "$Recycle.Bin", "System Volume Information"];

const MAX_DEPTH: usize = 9;

pub struct Entry {
    dir: u32,
    name_start: u32,
    lower_start: u32,
    name_len: u16,
    lower_len: u16,
    pub is_dir: bool,
}

/// Names share one string and each folder path is stored once, so a large index
/// does not cost two heap allocations and a full path per file.
#[derive(Default)]
pub struct Index {
    pub entries: Vec<Entry>,
    dirs: Vec<Box<str>>,
    text: String,
    pub build_time: Duration,
}

#[derive(Clone, Copy)]
pub enum Filter {
    UserFiles,
    AllFiles,
}

pub fn default_roots() -> Vec<PathBuf> {
    if let Ok(v) = std::env::var("SEARCHMATE_ROOTS") {
        return v.split(';').filter(|s| !s.is_empty()).map(PathBuf::from).collect();
    }
    [dirs::desktop_dir(), dirs::document_dir(), dirs::download_dir(), dirs::picture_dir(), dirs::video_dir(), dirs::audio_dir()]
        .into_iter()
        .flatten()
        .filter(|p| p.exists())
        .collect()
}

fn roots_from(old: &Old) -> Vec<PathBuf> {
    let own: Vec<PathBuf> = old.paths.iter().filter(|p| p.exists()).cloned().collect();
    if own.is_empty() || std::env::var_os("SEARCHMATE_ROOTS").is_some() { default_roots() } else { own }
}

fn slice(text: &str, start: u32, len: u16) -> &str {
    &text[start as usize..start as usize + len as usize]
}

impl Index {
    pub fn build(roots: &[PathBuf]) -> Index {
        Self::build_filtered(roots, Filter::UserFiles, &AtomicBool::new(false))
    }

    pub fn build_filtered(roots: &[PathBuf], filter: Filter, cancel: &AtomicBool) -> Index {
        Self::build_without(roots, filter, &[], cancel)
    }

    /// Leaves out every folder and file whose name is in `excludes`.
    pub fn build_without(roots: &[PathBuf], filter: Filter, excludes: &[String], cancel: &AtomicBool) -> Index {
        let excludes: Arc<[String]> = excludes.into();
        let start = Instant::now();
        let mut index = Index::default();
        for (i, root) in roots.iter().enumerate() {
            let covered = roots
                .iter()
                .enumerate()
                .any(|(j, other)| i != j && root.starts_with(other) && (root != other || j < i));
            if !covered {
                index.walk(root, filter, excludes.clone(), cancel);
            }
        }
        index.entries.shrink_to_fit();
        index.dirs.shrink_to_fit();
        index.text.shrink_to_fit();
        index.build_time = start.elapsed();
        index
    }

    pub fn name(&self, e: &Entry) -> &str {
        slice(&self.text, e.name_start, e.name_len)
    }

    pub fn lower(&self, e: &Entry) -> &str {
        slice(&self.text, e.lower_start, e.lower_len)
    }

    pub fn dir(&self, e: &Entry) -> &str {
        &self.dirs[e.dir as usize]
    }

    pub fn path(&self, e: &Entry) -> String {
        let dir = self.dir(e);
        let sep = if dir.ends_with('\\') { "" } else { "\\" };
        format!("{dir}{sep}{}", self.name(e))
    }

    fn walk(&mut self, root: &Path, filter: Filter, excludes: Arc<[String]>, cancel: &AtomicBool) {
        let mut dir_ids: HashMap<Arc<Path>, u32> = HashMap::new();
        let walker = jwalk::WalkDir::new(root)
            .max_depth(MAX_DEPTH)
            .skip_hidden(false)
            .follow_links(false)
            .sort(true)
            .process_read_dir(move |_, _, _, children| {
                children.retain(|c| match c {
                    Ok(e) => {
                        let name = e.file_name.to_string_lossy();
                        keep(&name, e.file_type.is_dir(), filter) && !excludes.iter().any(|x| *x == name)
                    }
                    Err(_) => false,
                });
            });
        for e in walker.into_iter().filter_map(Result::ok).filter(|e| e.depth > 0) {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let dir = *dir_ids.entry(e.parent_path.clone()).or_insert_with(|| {
                self.dirs.push(e.parent_path.to_string_lossy().into());
                self.dirs.len() as u32 - 1
            });
            self.push(dir, &e.file_name.to_string_lossy(), e.file_type.is_dir());
        }
    }

    fn push(&mut self, dir: u32, name: &str, is_dir: bool) {
        let lower = name.to_lowercase();
        let name_start = self.text.len() as u32;
        self.text.push_str(name);
        let lower_start = if lower == name {
            name_start
        } else {
            let at = self.text.len() as u32;
            self.text.push_str(&lower);
            at
        };
        self.entries.push(Entry {
            dir,
            name_start,
            lower_start,
            name_len: name.len() as u16,
            lower_len: lower.len() as u16,
            is_dir,
        });
    }

    /// Builds the index from the drive's own file table, where each record knows only its parent's number.
    pub fn from_records(root: &str, root_id: u64, records: &[Record]) -> Index {
        const SKIPPED: u32 = u32::MAX;
        let start = Instant::now();
        let mut index = Index::default();
        let folders: HashMap<u64, &Record> = records.iter().filter(|r| r.is_dir).map(|r| (r.id, r)).collect();
        let mut dirs: HashMap<u64, u32> = HashMap::with_capacity(folders.len());
        index.dirs.push(root.into());
        dirs.insert(root_id, 0);

        for r in records {
            let mut chain = Vec::new();
            let mut at = r.parent;
            let known = loop {
                if let Some(&known) = dirs.get(&at) {
                    break known;
                }
                match folders.get(&at) {
                    Some(folder) if chain.len() < 512 => {
                        chain.push(*folder);
                        at = folder.parent;
                    }
                    _ => break SKIPPED,
                }
            };
            let mut dir = known;
            for folder in chain.into_iter().rev() {
                let hidden_system = folder.parent == root_id && folder.name.starts_with('$');
                if dir != SKIPPED && !hidden_system && keep(&folder.name, true, Filter::AllFiles) {
                    let parent = &index.dirs[dir as usize];
                    let sep = if parent.ends_with('\\') { "" } else { "\\" };
                    let path = format!("{parent}{sep}{}", folder.name);
                    index.dirs.push(path.into());
                    dir = index.dirs.len() as u32 - 1;
                } else {
                    dir = SKIPPED;
                }
                dirs.insert(folder.id, dir);
            }
            let hidden_system = r.parent == root_id && (r.name.starts_with('$') || r.id == root_id);
            if dir != SKIPPED && !hidden_system && keep(&r.name, r.is_dir, Filter::AllFiles) {
                index.push(dir, &r.name, r.is_dir);
            }
        }
        index.entries.shrink_to_fit();
        index.dirs.shrink_to_fit();
        index.text.shrink_to_fit();
        index.build_time = start.elapsed();
        index
    }
}

pub struct Record {
    pub id: u64,
    pub parent: u64,
    pub is_dir: bool,
    pub name: Box<str>,
}

fn keep(name: &str, is_dir: bool, filter: Filter) -> bool {
    match (filter, is_dir) {
        (Filter::UserFiles, true) => !SKIP_DIRS.contains(&name),
        (Filter::UserFiles, false) => {
            let ext = name.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase());
            !matches!(ext, Some(x) if SKIP_EXTS.contains(&x.as_str()))
        }
        (Filter::AllFiles, true) => !BULK_DIRS.contains(&name),
        (Filter::AllFiles, false) => true,
    }
}

#[derive(Clone, Default)]
pub struct IndexHandle(Arc<RwLock<Arc<Index>>>);

impl IndexHandle {
    pub fn get(&self) -> Arc<Index> {
        self.0.read().unwrap().clone()
    }

    pub fn build_in_background(&self, on_done: impl FnOnce(&Index) + Send + 'static) {
        let slot = self.0.clone();
        std::thread::spawn(move || {
            let old = config::old();
            let idx = Arc::new(Index::build_without(&roots_from(&old), Filter::UserFiles, &old.excludes, &AtomicBool::new(false)));
            *slot.write().unwrap() = idx.clone();
            on_done(&idx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_filters_and_nested_roots() {
        let root = std::env::temp_dir().join(format!("sm-index-{}", std::process::id()));
        let sub = root.join("Sub Folder");
        std::fs::create_dir_all(sub.join("node_modules")).unwrap();
        std::fs::write(sub.join("ReadMe.MD"), "x").unwrap();
        std::fs::write(sub.join("tool.exe"), "x").unwrap();
        std::fs::write(sub.join("node_modules").join("hidden.js"), "x").unwrap();

        let user = Index::build(&[root.clone(), sub.clone()]);
        let paths: Vec<String> = user.entries.iter().map(|e| user.path(e)).collect();
        assert_eq!(paths, [sub.to_string_lossy(), sub.join("ReadMe.MD").to_string_lossy()]);
        assert_eq!(user.lower(&user.entries[1]), "readme.md");

        let all = Index::build_filtered(&[root.clone()], Filter::AllFiles, &AtomicBool::new(false));
        assert!(all.entries.iter().any(|e| all.name(e) == "tool.exe"));
        assert!(!all.entries.iter().any(|e| all.name(e) == "hidden.js"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
