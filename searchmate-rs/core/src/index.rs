use crate::config::{self, Config};
use crate::watch::TreeWatch;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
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
    /// For a part of a bigger index, how many entries that one has.
    searched: Option<usize>,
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
    usual_folders().into_iter().filter(|p| p.exists()).collect()
}

/// Also those on a drive that is not there now.
pub fn usual_folders() -> Vec<PathBuf> {
    if std::env::var_os("SEARCHMATE_ROOTS").is_some() {
        return default_roots();
    }
    crate::places::folders().into_iter().map(|(_, path)| path).collect()
}

/// The folders to search, and the ones to watch. Those that are not there now are only watched.
fn roots_from(config: &Config) -> (Vec<PathBuf>, Vec<PathBuf>) {
    if std::env::var_os("SEARCHMATE_ROOTS").is_some() {
        return (default_roots(), default_roots());
    }
    let own = &config.paths[..];
    let here: Vec<PathBuf> = own.iter().filter(|p| p.exists()).cloned().collect();
    if here.is_empty() {
        return (default_roots(), [&usual_folders()[..], own].concat());
    }
    (here, own.to_vec())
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
                .any(|(j, other)| i != j && (root != other || j < i) && reaches(other, root, &excludes));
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

    pub fn from_paths<'a>(paths: impl Iterator<Item = (&'a str, bool)>, searched: usize) -> Index {
        let mut index = Index { searched: Some(searched), ..Index::default() };
        let mut dirs: HashMap<&str, u32> = HashMap::new();
        for (path, is_dir) in paths {
            let Some((dir, name)) = path.rsplit_once('\\') else { continue };
            let id = *dirs.entry(dir).or_insert_with(|| {
                index.dirs.push(if dir.ends_with(':') { format!("{dir}\\").into() } else { dir.into() });
                index.dirs.len() as u32 - 1
            });
            index.push(id, name, is_dir);
        }
        index
    }

    /// Built once and not watched, for when no search bar is running.
    pub fn of_settings(cancel: &AtomicBool) -> Index {
        let config = config::load();
        Self::build_without(&roots_from(&config).0, Filter::UserFiles, &config.excludes, cancel)
    }

    pub fn files(&self) -> usize {
        self.searched.unwrap_or(self.entries.len())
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
            .process_read_dir(move |depth, _, _, children| {
                // The first call is about the root itself, which the user picked whatever its name is.
                if depth.is_none() {
                    return;
                }
                children.retain(|c| match c {
                    Ok(e) => {
                        let name = e.file_name.to_string_lossy();
                        keep(&name, e.file_type.is_dir(), filter) && !is_left_out(&name, &excludes)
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

/// Windows sees no difference between small and capital letters in names.
fn is_left_out(name: &str, excludes: &[String]) -> bool {
    excludes.iter().any(|x| x.chars().flat_map(char::to_lowercase).eq(name.chars().flat_map(char::to_lowercase)))
}

/// Whether a search of `root` also finds what is in `folder`.
fn reaches(root: &Path, folder: &Path, excludes: &[String]) -> bool {
    let Ok(inside) = folder.strip_prefix(root) else { return false };
    let names: Vec<_> = inside.iter().map(|n| n.to_string_lossy()).collect();
    names.len() < MAX_DEPTH && names.iter().all(|n| keep(n, true, Filter::UserFiles) && !is_left_out(n, excludes))
}

type Told = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Shared {
    index: RwLock<Arc<Index>>,
    outdated: AtomicBool,
    building: AtomicBool,
    /// Tells the newest build to stop, when another one starts with other settings.
    stop: Mutex<Arc<AtomicBool>>,
    built: Mutex<Option<Instant>>,
    /// For which folders and left out names, and the watchers.
    watches: Mutex<((Vec<PathBuf>, Vec<String>), Vec<TreeWatch>)>,
    on_outdated: Mutex<Option<Told>>,
}

#[derive(Clone, Default)]
pub struct IndexHandle(Arc<Shared>);

impl IndexHandle {
    pub fn get(&self) -> Arc<Index> {
        self.0.index.read().unwrap().clone()
    }

    /// Runs `told` once when files change on the disk, and again only after the next build.
    pub fn on_outdated(&self, told: impl Fn() + Send + Sync + 'static) {
        *self.0.on_outdated.lock().unwrap() = Some(Box::new(told));
    }

    /// How long to wait before building again, or nothing when the index is up to date.
    /// A big index takes longer to build, so it is built less often.
    pub fn rebuild_in(&self) -> Option<Duration> {
        const SHARE: u32 = 10;
        if !self.0.outdated.load(Ordering::Relaxed) || self.0.building.load(Ordering::Relaxed) {
            return None;
        }
        let since = self.0.built.lock().unwrap().map_or(Duration::MAX, |at| at.elapsed());
        Some((self.get().build_time * SHARE).saturating_sub(since))
    }

    /// `on_done` is left out when a newer build takes over.
    pub fn build_in_background(&self, on_done: impl FnOnce(&Index) + Send + 'static) {
        let shared = self.0.clone();
        shared.building.store(true, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        std::mem::replace(&mut *shared.stop.lock().unwrap(), stop.clone()).store(true, Ordering::Relaxed);
        std::thread::spawn(move || {
            let config = config::load();
            let (roots, watched) = roots_from(&config);
            watch(&shared, &watched, &config.excludes);
            shared.outdated.store(false, Ordering::Relaxed);
            let idx = Arc::new(Index::build_without(&roots, Filter::UserFiles, &config.excludes, &stop));
            {
                let _newest = shared.stop.lock().unwrap();
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                *shared.index.write().unwrap() = idx.clone();
                *shared.built.lock().unwrap() = Some(Instant::now());
                shared.building.store(false, Ordering::Relaxed);
            }
            on_done(&idx);
        });
    }
}

fn watch(shared: &Arc<Shared>, roots: &[PathBuf], excludes: &[String]) {
    let mut watches = shared.watches.lock().unwrap();
    if watches.0 == (roots.to_vec(), excludes.to_vec()) {
        return;
    }
    watches.1 = roots
        .iter()
        .map(|root| {
            let (weak, root, excludes) = (Arc::downgrade(shared), root.clone(), excludes.to_vec());
            TreeWatch::new(root.clone(), move |paths| {
                let Some(shared) = weak.upgrade() else { return };
                let matters = paths.is_empty() || paths.iter().any(|p| is_indexed(&root, p, &excludes));
                if matters && !shared.outdated.swap(true, Ordering::Relaxed) {
                    if let Some(told) = &*shared.on_outdated.lock().unwrap() {
                        told();
                    }
                }
            })
        })
        .collect();
    watches.0 = (roots.to_vec(), excludes.to_vec());
}

fn is_indexed(root: &Path, path: &Path, excludes: &[String]) -> bool {
    let Ok(inside) = path.strip_prefix(root) else { return true };
    let names: Vec<_> = inside.iter().map(|n| n.to_string_lossy()).collect();
    let Some((last, folders)) = names.split_last() else { return true };
    folders.iter().all(|n| keep(n, true, Filter::UserFiles))
        && keep(last, false, Filter::UserFiles)
        && !SKIP_DIRS.contains(&last.as_ref())
        && !names.iter().any(|n| is_left_out(n, excludes))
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

        let skipped = Index::build(&[root.clone(), sub.join("node_modules")]);
        assert!(skipped.entries.iter().any(|e| skipped.name(e) == "hidden.js"), "a folder that the user added is searched");

        let all = Index::build_filtered(&[root.clone()], Filter::AllFiles, &AtomicBool::new(false));
        assert!(all.entries.iter().any(|e| all.name(e) == "tool.exe"));
        assert!(!all.entries.iter().any(|e| all.name(e) == "hidden.js"));
        assert!(is_indexed(&root, &sub.join("ReadMe.MD"), &[]));
        assert!(!is_indexed(&root, &sub.join("ReadMe.MD"), &["sub folder".into()]));
        assert!(!is_indexed(&root, &sub.join("tool.exe"), &[]));
        assert!(!is_indexed(&root, &sub.join("node_modules").join("a.js"), &[]));
        std::fs::remove_dir_all(root).unwrap();
    }
}
