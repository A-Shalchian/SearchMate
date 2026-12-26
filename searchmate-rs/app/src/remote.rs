use crate::listing::Item;
use crate::{App, on_ui_thread};
use searchmate_core::fileops::{self, Mode, Progress, Report};
use searchmate_core::sftp::{Entry, Sftp, is_remote as is_server};
use searchmate_core::places::{BIN_NAME, is_bin};
use searchmate_core::{phone, shell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SECONDS_1601_TO_1970: u64 = 11_644_473_600;

type Slot = Arc<Mutex<Option<Sftp>>>;
static OPEN: Mutex<Option<HashMap<String, Slot>>> = Mutex::new(None);

/// On a phone or a server, so normal file functions must not touch it.
pub fn is_away(path: &Path) -> bool {
    is_server(path) || phone::is_phone(path)
}

/// `sftp://me@host/a/b` as `me@host` and `/a/b`.
fn split(path: &Path) -> (String, String) {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_start_matches("sftp:").trim_start_matches('/');
    let (server, rest) = text.split_once('/').unwrap_or((text, ""));
    (server.to_owned(), format!("/{}", rest.trim_matches('/')))
}

pub fn display(path: &Path) -> String {
    if is_bin(path) {
        BIN_NAME.to_owned()
    } else if is_server(path) {
        let (server, rest) = split(path);
        format!("sftp://{server}{rest}")
    } else if phone::is_phone(path) {
        path.to_string_lossy().replace('\\', "/")
    } else {
        path.to_string_lossy().into_owned()
    }
}

pub fn parent(path: &Path) -> Option<&Path> {
    let top = if is_server(path) { 2 } else { 1 };
    if is_bin(path) || is_away(path) && path.components().count() <= top { None } else { path.parent() }
}

fn connect(server: &str) -> io::Result<Sftp> {
    #[cfg(test)]
    if server == "test" {
        return Sftp::start(std::process::Command::new(TEST_SERVER));
    }
    Sftp::connect(server)
}

#[cfg(test)]
pub const TEST_SERVER: &str = "C:\\Program Files\\Git\\usr\\lib\\ssh\\sftp-server.exe";

/// Keeps one connection per server for browsing. A dropped one is opened again once.
fn with<T>(server: &str, mut ask: impl FnMut(&mut Sftp) -> io::Result<T>) -> io::Result<T> {
    let slot = OPEN.lock().unwrap().get_or_insert_default().entry(server.to_owned()).or_default().clone();
    let mut slot = slot.lock().unwrap();
    if let Some(sftp) = slot.as_mut() {
        match ask(sftp) {
            Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied | ErrorKind::AlreadyExists) => *slot = None,
            result => return result,
        }
    }
    let mut sftp = connect(server)?;
    let result = ask(&mut sftp);
    *slot = Some(sftp);
    result
}

pub fn disconnect() {
    *OPEN.lock().unwrap() = None;
}

pub fn list(path: &Path, show_hidden: bool) -> io::Result<Vec<Item>> {
    let entries = if is_server(path) {
        let (server, inner) = split(path);
        with(&server, |sftp| sftp.list(&inner))?
    } else {
        shell::init_thread();
        phone::list(path)?
    };
    // A name such as `c:x` would turn into a path on this computer when joined.
    let safe = |e: &Entry| Path::new("x:\\y").join(&e.name).parent() == Some(Path::new("x:\\y"));
    let item = |e: Entry| Item {
        name: e.name,
        is_dir: e.is_dir,
        size: if e.is_dir { 0 } else { e.size },
        modified: if e.modified == 0 { 0 } else { (e.modified + SECONDS_1601_TO_1970) * 10_000_000 },
        added: 0,
        folder: None,
        note: None,
        bin: None,
    };
    Ok(entries.into_iter().filter(|e| safe(e) && (show_hidden || !e.name.starts_with('.'))).map(item).collect())
}

/// A server without a folder opens the home folder there.
pub fn resolve(text: &str) -> PathBuf {
    let path = PathBuf::from(text);
    if is_server(&path) {
        let (server, inner) = split(&path);
        if inner == "/" && !text.trim_end().ends_with('/') {
            if let Ok(home) = with(&server, |sftp| sftp.real_path(".")) {
                return format!("sftp://{server}{home}").into();
            }
        }
    }
    display(&path).into()
}

pub fn new_folder(dir: &Path) -> io::Result<PathBuf> {
    if !is_server(dir) {
        return Err(io::Error::other("Folders can't be made on a phone from here"));
    }
    let (server, inner) = split(dir);
    let taken = names(with(&server, |sftp| sftp.list(&inner))?);
    let name = free_name("New folder", |n| taken.contains(n));
    let to = dir.join(&name);
    with(&server, |sftp| sftp.new_folder(&split(&to).1))?;
    Ok(to)
}

pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if !is_server(from) {
        return Err(io::Error::other("Files on a phone can't be renamed from here"));
    }
    let (server, old) = split(from);
    let new = split(to).1;
    let folder = to.parent().map(split).unwrap_or_default().1;
    let taken = names(with(&server, |sftp| sftp.list(&folder))?);
    if taken.contains(&*to.file_name().unwrap_or_default().to_string_lossy()) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    with(&server, |sftp| sftp.rename(&old, &new))
}

fn names(entries: Vec<Entry>) -> HashSet<String> {
    entries.into_iter().map(|e| e.name).collect()
}

fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let nth = |n: u32| if n == 1 { name.to_owned() } else { format!("{stem} ({n}){ext}") };
    (1..).map(nth).find(|n| !taken(n)).expect("the counter never runs out")
}

/// Only a move inside one server stays a move. Everything else copies, because we never delete from a phone or a server.
pub fn mode(sources: &[PathBuf], dest: &Path, mode: Mode) -> Mode {
    let same_server = is_server(dest) && sources.iter().all(|s| is_server(s) && split(s).0 == split(dest).0);
    let away = is_away(dest) || sources.iter().any(|s| is_away(s));
    if away && !same_server { Mode::Copy } else { mode }
}

pub fn paste(sources: &[PathBuf], dest: &Path, mode: Mode, owner: isize, progress: &Progress) -> Report {
    let mut report = Report::default();
    let fail = |why: &str| Report { failed: vec![(sources[0].clone(), why.into())], ..Default::default() };
    let (phones, servers) = (sources.iter().filter(|s| phone::is_phone(s)).count(), sources.iter().filter(|s| is_server(s)).count());
    if phones > 0 || phone::is_phone(dest) {
        if servers > 0 || is_server(dest) {
            return fail("Copy it to this computer first");
        }
        shell::init_thread();
        return match phone::copy(sources, dest, owner) {
            Ok(()) => Report { used_windows: true, ..Default::default() },
            Err(e) => fail(&e.to_string()),
        };
    }
    if servers > 0 && is_server(dest) {
        if mode == Mode::Copy {
            return fail("Copy it to this computer first. A server can only move its own files.");
        }
        for source in sources {
            let to = dest.join(source.file_name().unwrap_or_default());
            match rename(source, &to) {
                Ok(()) => report.finished.push((source.clone(), to)),
                Err(e) => report.failed.push((source.clone(), e.to_string())),
            }
        }
        return report;
    }
    // Browsing keeps its own connection, so folders still open while this one is busy.
    let mut open: HashMap<String, Sftp> = HashMap::new();
    let uploading = is_server(dest);
    for source in sources {
        let server = split(if uploading { dest } else { source }).0;
        let mut sent = Sent::default();
        let result = match open.entry(server.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => Ok(e.into_mut()),
            std::collections::hash_map::Entry::Vacant(e) => connect(&server).map(|sftp| e.insert(sftp)),
        }
        .and_then(|sftp| if uploading { upload(sftp, source, dest, progress, &mut sent) } else { download(sftp, source, dest, progress, &mut sent) });
        let complete = result.is_ok() && sent.failed.is_empty();
        if let Err(e) = result
            && e.kind() != ErrorKind::Interrupted
        {
            open.remove(&server);
            report.failed.push((source.clone(), e.to_string()));
        }
        report.failed.append(&mut sent.failed);
        if complete {
            report.finished.push((source.clone(), sent.top));
        } else if !sent.files.is_empty() {
            report.parts.tops.push(sent.top);
            report.parts.folders.append(&mut sent.folders);
            report.parts.files.append(&mut sent.files);
        } else if !uploading {
            // Folders that hold nothing. The ones that are not empty stay.
            sent.folders.iter().rev().for_each(|(_, made)| drop(std::fs::remove_dir(made)));
        }
        if progress.cancel.load(Relaxed) {
            report.cancelled = true;
            break;
        }
    }
    report
}

const NO_LINKS: &str = "Links to folders are not copied";

/// What arrived of one file or folder.
#[derive(Default)]
struct Sent {
    top: PathBuf,
    folders: Vec<(PathBuf, PathBuf)>,
    files: Vec<(PathBuf, PathBuf)>,
    failed: Vec<(PathBuf, String)>,
}

impl Sent {
    /// One bad file does not stop the others. A lost connection, a full disk or a cancel does.
    fn failed(&mut self, sftp: &mut Sftp, path: &Path, e: io::Error) -> io::Result<()> {
        if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::StorageFull) || sftp.real_path(".").is_err() {
            return Err(e);
        }
        self.failed.push((path.to_owned(), e.to_string()));
        Ok(())
    }
}

struct Part {
    from: String,
    /// The same place as a path that can be shown.
    source: PathBuf,
    to: PathBuf,
    is_dir: bool,
    modified: u64,
}

fn count(progress: &Progress, size: u64) {
    progress.total_bytes.fetch_add(size, Relaxed);
    progress.total_files.fetch_add(1, Relaxed);
}

fn step(progress: &Progress) -> impl FnMut(u64) -> bool {
    |n| {
        progress.done_bytes.fetch_add(n, Relaxed);
        !progress.cancel.load(Relaxed)
    }
}

fn download(sftp: &mut Sftp, source: &Path, dest: &Path, progress: &Progress, sent: &mut Sent) -> io::Result<()> {
    let from = split(source).1;
    let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
    sent.top = dest.join(free_name(&fits_windows(&name)?, |n| dest.join(n).symlink_metadata().is_ok()));
    let top = sftp.entry(&from)?;
    let mut parts = Vec::new();
    if !top.is_dir {
        count(progress, top.size);
    }
    let mut queue = vec![Part { from, source: source.into(), to: sent.top.clone(), is_dir: top.is_dir, modified: top.modified }];
    while let Some(part) = queue.pop() {
        if progress.cancel.load(Relaxed) {
            return Err(ErrorKind::Interrupted.into());
        }
        let entries = if part.is_dir { sftp.list(&part.from) } else { Ok(Vec::new()) };
        let entries = match entries {
            Ok(entries) => entries,
            Err(e) => {
                sent.failed(sftp, &part.source, e)?;
                continue;
            }
        };
        for e in entries {
            // Joining would take a name such as `c:x` for a drive.
            let source = PathBuf::from(format!("{}/{}", part.source.display(), e.name));
            // These can point back up, which would never end.
            if e.is_link && e.is_dir {
                sent.failed.push((source, NO_LINKS.into()));
                continue;
            }
            let to = match fits_windows(&e.name) {
                Ok(name) => part.to.join(name),
                Err(why) => {
                    sent.failed.push((source, why.to_string()));
                    continue;
                }
            };
            if !e.is_dir {
                count(progress, e.size);
            }
            let from = format!("{}/{}", part.from.trim_end_matches('/'), e.name);
            queue.push(Part { from, source, to, is_dir: e.is_dir, modified: e.modified });
        }
        parts.push(part);
    }
    let mut missing: Vec<PathBuf> = Vec::new();
    for part in parts {
        if missing.iter().any(|folder| part.to.starts_with(folder)) {
            continue;
        }
        if part.is_dir {
            match std::fs::create_dir(&part.to) {
                Ok(()) => sent.folders.push((part.source, part.to)),
                Err(e) => {
                    sent.failed(sftp, &part.source, e)?;
                    missing.push(part.to);
                }
            }
            continue;
        }
        match download_one(sftp, &part, progress) {
            Ok(()) => sent.files.push((part.source, part.to)),
            Err(e) => sent.failed(sftp, &part.source, e)?,
        }
        progress.done_files.fetch_add(1, Relaxed);
    }
    Ok(())
}

fn download_one(sftp: &mut Sftp, part: &Part, progress: &Progress) -> io::Result<()> {
    let mut file = std::fs::File::create_new(&part.to)?;
    let result = sftp.download(&part.from, &mut file, step(progress)).and_then(|()| file.flush());
    if let Err(e) = result {
        drop(file);
        let _ = std::fs::remove_file(&part.to);
        return Err(e);
    }
    if part.modified > 0 {
        let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(part.modified));
    }
    Ok(())
}

fn fits_windows(name: &str) -> io::Result<String> {
    fileops::check_name(name).map(|()| name.to_owned()).map_err(|why| io::Error::other(format!("Windows can't store \"{name}\". {why}")))
}

fn upload(sftp: &mut Sftp, source: &Path, dest: &Path, progress: &Progress, sent: &mut Sent) -> io::Result<()> {
    let folder = split(dest).1;
    let taken = names(sftp.list(&folder)?);
    let name = free_name(&source.file_name().unwrap_or_default().to_string_lossy(), |n| taken.contains(n));
    sent.top = dest.join(&name);
    let mut parts = Vec::new();
    let mut queue = vec![(source.to_path_buf(), format!("{}/{name}", folder.trim_end_matches('/')))];
    while let Some((from, to)) = queue.pop() {
        if progress.cancel.load(Relaxed) {
            return Err(ErrorKind::Interrupted.into());
        }
        match look_at(&from) {
            Ok(Look::File(size)) => {
                count(progress, size);
                parts.push((from, to, false));
            }
            Ok(Look::Folder(inside)) => {
                queue.extend(inside.into_iter().map(|name| (from.join(&name), format!("{to}/{}", name.to_string_lossy()))));
                parts.push((from, to, true));
            }
            Err(e) => sent.failed.push((from, e.to_string())),
        }
    }
    let mut missing: Vec<PathBuf> = Vec::new();
    for (from, to, is_dir) in parts {
        if missing.iter().any(|folder| from.starts_with(folder)) {
            continue;
        }
        if progress.cancel.load(Relaxed) {
            return Err(ErrorKind::Interrupted.into());
        }
        let place = dest.join(to[folder.trim_end_matches('/').len()..].trim_start_matches('/'));
        if is_dir {
            match sftp.new_folder(&to) {
                Ok(()) => sent.folders.push((from, place)),
                Err(e) => {
                    sent.failed(sftp, &from, e)?;
                    missing.push(from);
                }
            }
            continue;
        }
        let done = std::fs::File::open(fileops::real(&from)).and_then(|mut file| sftp.upload(&mut file, &to, step(progress)));
        match done {
            Ok(()) => sent.files.push((from, place)),
            Err(e) => sent.failed(sftp, &from, e)?,
        }
        progress.done_files.fetch_add(1, Relaxed);
    }
    Ok(())
}

enum Look {
    File(u64),
    Folder(Vec<OsString>),
}

fn look_at(path: &Path) -> io::Result<Look> {
    let path = fileops::real(path);
    let mut meta = path.symlink_metadata()?;
    if meta.is_symlink() {
        meta = path.metadata()?;
        if meta.is_dir() {
            return Err(io::Error::other(NO_LINKS));
        }
    }
    if !meta.is_dir() {
        return Ok(Look::File(meta.len()));
    }
    std::fs::read_dir(&path)?.map(|entry| Ok(entry?.file_name())).collect::<io::Result<_>>().map(Look::Folder)
}

/// Gets a copy to open. It is read-only, because changes to it would not go back.
pub fn fetch(source: &Path, owner: isize, progress: &Progress) -> Report {
    let folder = copies().join(since_1970().as_nanos().to_string());
    if let Err(e) = std::fs::create_dir_all(&folder) {
        return Report { failed: vec![(source.to_path_buf(), e.to_string())], ..Default::default() };
    }
    let mut report = paste(&[source.to_path_buf()], &folder, Mode::Copy, owner, progress);
    let copy = folder.join(source.file_name().unwrap_or_default());
    if report.failed.is_empty() && !report.cancelled && copy.is_file() {
        if is_server(source) {
            // Tells Windows to check it like any other download.
            let _ = std::fs::write(format!("{}:Zone.Identifier", copy.display()), "[ZoneTransfer]\r\nZoneId=3\r\n");
        }
        if let Ok(meta) = copy.metadata() {
            let mut rights = meta.permissions();
            rights.set_readonly(true);
            let _ = std::fs::set_permissions(&copy, rights);
        }
        report.used_windows = false;
        report.finished = vec![(source.to_path_buf(), copy)];
    }
    report
}

/// Holds one folder for each copy that was opened, named after the time.
fn copies() -> PathBuf {
    std::env::temp_dir().join("SearchMate")
}

fn since_1970() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Removes the copies `fetch` made more than a day ago. Files that are still open stay, and so do files
/// that are not read-only, because the user put those there.
pub fn remove_old_copies() {
    const KEPT: Duration = Duration::from_secs(24 * 60 * 60);
    remove_copies_before(&copies(), since_1970().saturating_sub(KEPT));
}

fn remove_copies_before(copies: &Path, time: Duration) {
    for folder in std::fs::read_dir(copies).into_iter().flatten().flatten() {
        let made = folder.file_name().to_string_lossy().parse::<u128>();
        if !made.is_ok_and(|made| made < time.as_nanos()) || !folder.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for file in std::fs::read_dir(folder.path()).into_iter().flatten().flatten() {
            let Ok(meta) = file.metadata() else { continue };
            if !meta.is_file() || !meta.permissions().readonly() {
                continue;
            }
            let set = |readonly: bool| {
                let mut rights = meta.permissions();
                rights.set_readonly(readonly);
                let _ = std::fs::set_permissions(file.path(), rights);
            };
            set(false);
            if std::fs::remove_file(file.path()).is_err() {
                set(true);
            }
        }
        // Refuses a folder that still has anything in it.
        let _ = std::fs::remove_dir(folder.path());
    }
}

impl App {
    pub fn look_for_phones(&self) {
        if cfg!(test) {
            return;
        }
        std::thread::spawn(|| {
            shell::init_thread();
            let found = phone::devices();
            on_ui_thread(move |app| {
                if *app.phones.borrow() != found {
                    *app.phones.borrow_mut() = found;
                    app.load_places();
                }
            });
        });
    }

    pub fn ask_for_server(&self) {
        self.ui.set_address("sftp://".into());
        self.ui.invoke_focus_address_end();
        self.note("Type user@host and press Enter. Sign-in uses your SSH key.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_file_does_not_stop_a_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        if !Path::new(TEST_SERVER).is_file() {
            return eprintln!("skipped, no sftp-server here");
        }
        let root = std::env::temp_dir().join(format!("sm-remote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["in\\deep", "in\\cases", "down", "up"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in ["in\\a.txt", "in\\locked.txt", "in\\deep\\z.txt"] {
            std::fs::write(root.join(file), file).unwrap();
        }
        let text = root.to_string_lossy().replace('\\', "/");
        let there = PathBuf::from(format!("sftp://test/{}{}", text[..1].to_lowercase(), &text[2..]));
        connect("test").unwrap().upload(&mut &b"x"[..], &(split(&there).1 + "/in/a:b.txt"), |_| true).unwrap();
        let link = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(root.join("in\\link")).arg(root.join("down")).output().unwrap();
        assert!(link.status.success());
        // Lets one folder hold two names that differ only in case, as servers do.
        let both = std::process::Command::new("fsutil").args(["file", "setCaseSensitiveInfo"]).arg(root.join("in\\cases")).arg("enable").output();
        let both = both.is_ok_and(|done| done.status.success());
        if both {
            for file in ["in\\cases\\Docs\\1.txt", "in\\cases\\docs\\2.txt", "in\\cases\\e.txt"] {
                let _ = std::fs::create_dir(root.join(file).parent().unwrap());
                std::fs::write(root.join(file), file).unwrap();
            }
        } else {
            std::fs::remove_dir(root.join("in\\cases")).unwrap();
            eprintln!("skipped, this drive can't tell Docs from docs");
        }
        let locked = std::fs::OpenOptions::new().read(true).share_mode(0).open(root.join("in\\locked.txt")).unwrap();
        let failed = |report: &Report| {
            let mut names: Vec<_> = report.failed.iter().map(|f| f.0.file_name().unwrap().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };

        let report = paste(&[there.join("in")], &root.join("down"), Mode::Copy, 0, &Progress::default());
        let names = failed(&report);
        assert_eq!(names.iter().filter(|n| n.to_lowercase() != "docs").collect::<Vec<_>>(), ["a:b.txt", "link", "locked.txt"], "{report:?}");
        assert_eq!((names.len(), report.parts.files.len()), if both { (4, 4) } else { (3, 2) }, "{report:?}");
        assert_eq!((report.finished.len(), &report.parts.tops[..]), (0, &[root.join("down\\in")][..]));
        assert!(!both || root.join("down\\in\\cases\\e.txt").exists());
        assert!(root.join("down\\in\\a.txt").exists() && root.join("down\\in\\deep\\z.txt").exists());
        assert!(!root.join("down\\in\\locked.txt").exists());

        let report = paste(&[root.join("in")], &there.join("up"), Mode::Copy, 0, &Progress::default());
        let names = failed(&report);
        assert!(names.contains(&"link".to_owned()) && names.contains(&"locked.txt".to_owned()), "{report:?}");
        assert!(report.parts.files.contains(&(root.join("in\\deep\\z.txt"), there.join("up/in/deep/z.txt"))), "{report:?}");
        assert!(root.join("up\\in\\a.txt").exists() && root.join("up\\in\\deep\\z.txt").exists());

        let report = paste(&[there.join("in\\locked.txt")], &root.join("up"), Mode::Copy, 0, &Progress::default());
        assert!(report.failed.len() == 1 && report.finished.is_empty() && report.parts.tops.is_empty(), "{report:?}");
        drop(locked);
        std::fs::remove_dir(root.join("in\\link")).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_old_untouched_copies_are_removed() {
        let root = std::env::temp_dir().join(format!("sm-copies-{}", std::process::id()));
        let make = |folder: &str, file: &str, readonly: bool| {
            let path = root.join(folder).join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            let mut rights = path.metadata().unwrap().permissions();
            rights.set_readonly(readonly);
            std::fs::set_permissions(&path, rights).unwrap();
            path
        };
        let (old, mine) = (make("100", "a.txt", true), make("200", "mine.txt", false));
        let (new, other) = (make("900", "new.txt", true), make("other", "b.txt", true));
        remove_copies_before(&root, Duration::from_nanos(500));
        assert!(!old.parent().unwrap().exists() && mine.exists() && new.exists() && other.exists());
        remove_copies_before(&root, Duration::from_nanos(1000));
        assert!(!new.parent().unwrap().exists());
        let mut rights = other.metadata().unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        std::fs::set_permissions(&other, rights).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paths_on_servers_and_phones() {
        let path = Path::new("sftp://me@host:22/home").join("a b");
        assert_eq!(split(&path), ("me@host:22".into(), "/home/a b".into()));
        assert_eq!(display(&path), "sftp://me@host:22/home/a b");
        assert_eq!(parent(&path), Some(Path::new("sftp://me@host:22/home")));
        assert_eq!(parent(Path::new("sftp://me@host/")), None);
        assert_eq!(parent(Path::new("phone:Pixel")), None);
        assert_eq!(parent(Path::new("phone:Pixel\\DCIM")), Some(Path::new("phone:Pixel")));
        assert!(!is_away(Path::new("C:\\sftp")) && parent(Path::new("C:\\")).is_none());
        let kind = |from: &str, to: &str| mode(&[from.into()], Path::new(to), Mode::Move);
        assert!(kind("sftp://a/x", "sftp://a/b") == Mode::Move && kind("sftp://a/x", "sftp://b/y") == Mode::Copy);
        assert!(kind("C:\\x", "phone:P") == Mode::Copy && kind("phone:P\\x", "C:\\") == Mode::Copy && kind("C:\\x", "D:\\") == Mode::Move);
        assert_eq!(free_name("a.txt", |n| n == "a.txt" || n == "a (2).txt"), "a (3).txt");
    }
}
