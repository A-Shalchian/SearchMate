use rayon::prelude::*;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString, c_void};
use std::fs;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use windows::Win32::Foundation::{E_INVALIDARG, HWND};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::{
    FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
    FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink,
    IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, implement};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    COPY_FILE_FAIL_IF_EXISTS, CopyFileExW, CreateDirectoryExW, CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FindClose, FindFirstFileW, WIN32_FIND_DATAW, GetDiskFreeSpaceExW, MoveFileExW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
    StorageDeviceSeekPenaltyProperty,
};

const NOT_SAME_DEVICE: i32 = 17;
const COPY_THREADS: usize = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Copy,
    Move,
}

#[derive(Default)]
pub struct Progress {
    pub total_bytes: AtomicU64,
    pub done_bytes: AtomicU64,
    pub total_files: AtomicU64,
    pub done_files: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

#[derive(Default, Debug)]
pub struct Report {
    /// Top-level items that arrived, as (from, to).
    pub finished: Vec<(PathBuf, PathBuf)>,
    pub parts: Parts,
    pub failed: Vec<(PathBuf, String)>,
    pub cancelled: bool,
    /// Windows showed its own dialogs for part of the work, so `finished` is not the full story.
    pub used_windows: bool,
}

/// What arrived of items that were stopped or failed part way.
#[derive(Default, Debug, Clone)]
pub struct Parts {
    /// New places that hold nothing but what arrived.
    pub tops: Vec<PathBuf>,
    /// Every folder that was made, as (from, to), outer ones first.
    pub folders: Vec<Pair>,
    pub files: Vec<Pair>,
}

type Pair = (PathBuf, PathBuf);

pub(crate) fn wide_path(path: &Path) -> Vec<u16> {
    real(path).as_os_str().encode_wide().chain([0]).collect()
}

/// Windows drops a dot or a space at the end of a name, so `a.` would open `a`. With the prefix it takes the path as it is.
fn is_odd(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::Normal(name) if check_name(&name.to_string_lossy()).is_err()))
}

pub const ODD_NAME: &str = "Windows can't do this with such a name. Rename it first";

/// Windows' own functions would take another file for such a path, the one without the dot or the space.
pub fn misread(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::Normal(name) if name.to_string_lossy().ends_with(['.', ' '])))
}

/// The path in the form that always means exactly this file.
pub fn real(path: &Path) -> PathBuf {
    let mut parts = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) = (parts.next(), parts.next()) else { return path.into() };
    let mut out = OsString::from("\\\\?\\");
    match prefix.kind() {
        Prefix::Disk(letter) => out.push(format!("{}:", letter as char)),
        Prefix::UNC(server, share) => {
            for part in [OsStr::new("UNC\\"), server, OsStr::new("\\"), share] {
                out.push(part);
            }
        }
        _ => return path.into(),
    }
    if path.components().any(|c| c == Component::ParentDir) || path.as_os_str().encode_wide().count() < 240 && !is_odd(path) {
        return path.into();
    }
    out.push("\\");
    let mut out = PathBuf::from(out);
    out.extend(parts);
    out
}

/// Undoes `real`.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match (text.strip_prefix("\\\\?\\UNC\\"), text.strip_prefix("\\\\?\\")) {
        (Some(rest), _) => format!("\\\\{rest}").into(),
        (_, Some(rest)) if rest.as_bytes().get(1) == Some(&b':') => rest.into(),
        _ => path.into(),
    }
}

pub fn exists(path: &Path) -> bool {
    fs::symlink_metadata(real(path)).is_ok()
}

fn free_copy_name(target: &Path, is_dir: bool) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 && !is_dir => name.split_at(dot),
        _ => (name.as_str(), ""),
    };
    (1..)
        .map(|n| match n {
            1 => format!("{stem} - Copy{ext}"),
            _ => format!("{stem} - Copy ({n}){ext}"),
        })
        .map(|name| target.with_file_name(name))
        .find(|p| !exists(p))
        .expect("the counter never runs out")
}

fn same_place(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    key(a) == key(b)
}

/// The path as Windows lists it, with backslashes and the letter case of the real names.
pub fn exact(path: &Path) -> PathBuf {
    let path = if path.is_absolute() { path.to_path_buf() } else { std::path::absolute(path).unwrap_or(path.to_path_buf()) };
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) => out.push(format!("{}:", letter.to_ascii_uppercase() as char)),
                Prefix::UNC(server, share) => {
                    let mut start = OsString::from("\\\\");
                    start.push(server);
                    start.push("\\");
                    start.push(share);
                    out.push(start);
                }
                _ => return path,
            },
            Component::RootDir => out.push("\\"),
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            Component::Normal(name) => {
                let listed = listed_name(&out.join(name));
                out.push(listed.as_deref().unwrap_or(name));
            }
        }
    }
    out
}

fn listed_name(path: &Path) -> Option<OsString> {
    // These would look for any file that fits.
    if path.as_os_str().to_string_lossy().contains(['*', '?']) {
        return None;
    }
    unsafe {
        let mut found: WIN32_FIND_DATAW = std::mem::zeroed();
        let search = FindFirstFileW(wide_path(path).as_ptr(), &mut found);
        if search == INVALID_HANDLE_VALUE {
            return None;
        }
        FindClose(search);
        let len = found.cFileName.iter().position(|&c| c == 0)?;
        Some(OsString::from_wide(&found.cFileName[..len]))
    }
}

pub fn plan(sources: &[PathBuf], dest: &Path, mode: Mode) -> Vec<Pair> {
    sources
        .iter()
        .filter_map(|source| {
            let target = dest.join(source.file_name()?);
            if !source.parent().is_some_and(|folder| same_place(folder, dest)) {
                return Some((source.clone(), target));
            }
            (mode == Mode::Copy).then(|| (source.clone(), free_copy_name(&target, real(source).is_dir())))
        })
        .collect()
}

pub fn paste(sources: &[PathBuf], dest: &Path, mode: Mode, owner: isize, progress: &Progress) -> Report {
    transfer(plan(sources, dest, mode), mode, owner, progress)
}

/// Copies or moves each pair with our own parallel copier. Name clashes, links, locked files and
/// folders that need admin rights go to Windows, which asks the user. Nothing here overwrites.
pub fn transfer(pairs: Vec<Pair>, mode: Mode, owner: isize, progress: &Progress) -> Report {
    let mut report = Report::default();
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    let mut taken = HashSet::new();
    for (from, to) in pairs {
        if inside_itself(&from, &to) {
            report.failed.push((from, "A folder can't go inside itself".into()));
        } else if exists(&to) && !same_file_new_case(&from, &to) || !taken.insert(to.to_string_lossy().to_lowercase()) {
            theirs.push((from, to));
        } else {
            ours.push((from, to));
        }
    }

    if mode == Mode::Move {
        ours.retain(|(from, to)| match rename(from, to) {
            Ok(()) => {
                report.finished.push((from.clone(), to.clone()));
                false
            }
            Err(e) if e.raw_os_error() == Some(NOT_SAME_DEVICE) => true,
            Err(_) => {
                theirs.push((from.clone(), to.clone()));
                false
            }
        });
    }
    if !ours.is_empty() {
        copy_trees(ours, mode, progress, &mut report, &mut theirs);
    }
    if !theirs.is_empty() && !progress.cancelled() {
        report.used_windows = true;
        ask_windows(&theirs, mode, owner, &mut report);
    }
    report.cancelled |= progress.cancelled();
    report
}

/// Undoes a move, also one that stopped part way. `pairs` are (place now, old place).
pub fn move_back(pairs: &[Pair], parts: &Parts, owner: isize, progress: &Progress) -> Report {
    for (home, _) in &parts.folders {
        let _ = fs::create_dir_all(real(home));
    }
    let files = parts.files.iter().map(|(home, now)| (now.clone(), home.clone()));
    let report = transfer(pairs.iter().cloned().chain(files).collect(), Mode::Move, owner, progress);
    remove_empty(&parts.folders);
    report
}

/// remove_dir refuses a folder that still has anything in it.
fn remove_empty(made: &[Pair]) {
    for (_, to) in made.iter().rev() {
        let _ = fs::remove_dir(real(to));
    }
}

pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    match unsafe { MoveFileExW(wide_path(from).as_ptr(), wide_path(to).as_ptr(), 0) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

fn same_file_new_case(from: &Path, to: &Path) -> bool {
    from != to && from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase()
}

fn inside_itself(from: &Path, to: &Path) -> bool {
    let is_dir = fs::symlink_metadata(real(from)).is_ok_and(|m| m.is_dir());
    is_dir
        && match (real(from).canonicalize(), to.parent().map(|p| real(p).canonicalize())) {
            (Ok(from), Some(Ok(parent))) => parent.starts_with(from),
            _ => false,
        }
}

struct File {
    from: PathBuf,
    to: PathBuf,
    size: u64,
    modified: u64,
    root: usize,
}

struct Tree {
    dirs: Vec<Pair>,
    files: Vec<File>,
    unreadable: Vec<(PathBuf, String)>,
}

/// None when the tree has a link in it: following one could copy the wrong files or never end.
fn scan(from: &Path, to: &Path, root: usize) -> Option<Tree> {
    let mut tree = Tree { dirs: Vec::new(), files: Vec::new(), unreadable: Vec::new() };
    let mut queue = vec![(from.to_path_buf(), to.to_path_buf(), fs::symlink_metadata(real(from)))];
    while let Some((from, to, meta)) = queue.pop() {
        let meta = match meta {
            Ok(meta) => meta,
            Err(e) => {
                tree.unreadable.push((from, e.to_string()));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            return None;
        }
        if !meta.is_dir() {
            tree.files.push(File { from, to, size: meta.file_size(), modified: meta.last_write_time(), root });
            continue;
        }
        match fs::read_dir(real(&from)) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => queue.push((from.join(entry.file_name()), to.join(entry.file_name()), entry.metadata())),
                        Err(e) => tree.unreadable.push((from.clone(), format!("Some files in it can't be listed. {e}"))),
                    }
                }
                tree.dirs.push((from, to));
            }
            Err(e) => tree.unreadable.push((from, e.to_string())),
        }
    }
    Some(tree)
}

fn copy_trees(pairs: Vec<Pair>, mode: Mode, progress: &Progress, report: &mut Report, theirs: &mut Vec<Pair>) {
    let threads = if pairs.iter().any(|(from, to)| has_seek_penalty(from) || has_seek_penalty(to)) { 1 } else { COPY_THREADS };
    let (mut dirs, mut files, mut roots) = (Vec::new(), Vec::new(), Vec::new());
    let mut failed_roots = HashSet::new();
    for (from, to) in pairs {
        let Some(tree) = scan(&from, &to, roots.len()) else {
            theirs.push((from, to));
            continue;
        };
        if !tree.unreadable.is_empty() {
            failed_roots.insert(roots.len());
        }
        report.failed.extend(tree.unreadable);
        dirs.push(tree.dirs);
        files.extend(tree.files);
        roots.push((from, to));
    }

    let needed: u64 = files.iter().map(|f| f.size).sum();
    progress.total_bytes.store(needed, Relaxed);
    progress.total_files.store(files.len() as u64, Relaxed);
    if let Some((from, to)) = roots.first() {
        if free_space(to.parent().unwrap_or(to)).is_some_and(|free| free < needed) {
            let short = format!("Not enough space. This needs {}", crate::shell::format_size(needed));
            report.failed.push((from.clone(), short));
            return;
        }
    }

    let mut handed_over = HashSet::new();
    let mut made: Vec<Vec<Pair>> = vec![Vec::new(); roots.len()];
    for (root, dirs) in dirs.iter().enumerate() {
        for (i, (from, to)) in dirs.iter().enumerate() {
            let ok = unsafe { CreateDirectoryExW(wide_path(from).as_ptr(), wide_path(to).as_ptr(), null()) };
            if ok == 0 {
                let e = io::Error::last_os_error();
                if i == 0 && e.kind() == io::ErrorKind::PermissionDenied {
                    handed_over.insert(root);
                    theirs.push(roots[root].clone());
                    break;
                }
                failed_roots.insert(root);
                report.failed.push((from.clone(), e.to_string()));
            } else {
                made[root].push((from.clone(), to.clone()));
            }
        }
    }

    let failures = Mutex::new(Vec::new());
    let arrived: Vec<AtomicBool> = files.iter().map(|_| AtomicBool::new(false)).collect();
    let copy_one = |i: usize| {
        let f = &files[i];
        if handed_over.contains(&f.root) || progress.cancelled() {
            return;
        }
        match copy_file(f, mode, progress) {
            Ok(()) => arrived[i].store(true, Relaxed),
            Err(e) => failures.lock().unwrap().push((i, e)),
        }
        progress.done_files.fetch_add(1, Relaxed);
    };
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(|| (0..files.len()).into_par_iter().with_max_len(1).for_each(copy_one)),
        Err(_) => (0..files.len()).for_each(copy_one),
    }

    let cancelled = progress.cancelled();
    for (i, e) in failures.into_inner().unwrap() {
        let f = &files[i];
        let is_root = f.from == roots[f.root].0;
        failed_roots.insert(f.root);
        if cancelled {
            continue;
        }
        if is_root && e.kind() == io::ErrorKind::PermissionDenied && !exists(&f.to) {
            theirs.push(roots[f.root].clone());
        } else {
            report.failed.push((f.from.clone(), e.to_string()));
        }
    }
    let mut incomplete = HashSet::new();
    let mut came: Vec<Vec<Pair>> = vec![Vec::new(); roots.len()];
    for (f, arrived) in files.into_iter().zip(arrived) {
        if arrived.into_inner() {
            came[f.root].push((f.from, f.to));
        } else {
            incomplete.insert(f.root);
        }
    }
    if mode == Mode::Move {
        // remove_dir refuses a folder that still has anything in it, so files that were not copied stay put.
        let stopped = |root: &usize| cancelled && incomplete.contains(root);
        for (root, dirs) in dirs.iter().enumerate().filter(|(root, _)| !handed_over.contains(root) && !stopped(root)) {
            for (from, _) in dirs.iter().rev() {
                if let Err(e) = fs::remove_dir(real(from))
                    && failed_roots.insert(root)
                    && !incomplete.contains(&root)
                {
                    report.failed.push((from.clone(), format!("Everything was moved, but the empty folder is still there. {e}")));
                }
            }
        }
    }
    for (i, ((pair, made), came)) in roots.into_iter().zip(made).zip(came).enumerate() {
        if handed_over.contains(&i) {
            continue;
        }
        if !failed_roots.contains(&i) && !incomplete.contains(&i) {
            report.finished.push(pair);
        } else if cancelled && came.is_empty() {
            remove_empty(&made);
        } else {
            let whole = made.first().is_some_and(|(_, to)| *to == pair.1);
            if whole {
                report.parts.tops.push(pair.1);
            } else {
                report.parts.tops.extend(came.iter().map(|(_, to)| to.clone()));
            }
            report.parts.folders.extend(made);
            report.parts.files.extend(came);
        }
    }
}

struct CopyState<'a> {
    progress: &'a Progress,
    counted: u64,
}

unsafe extern "system" fn on_progress(
    _total: i64, copied: i64, _: i64, _: i64, _: u32, _: u32, _: HANDLE, _: HANDLE, state: *const c_void,
) -> u32 {
    const CONTINUE: u32 = 0;
    const CANCEL: u32 = 1;
    let state = unsafe { &mut *(state as *mut CopyState) };
    let copied = copied as u64;
    state.progress.done_bytes.fetch_add(copied.saturating_sub(state.counted), Relaxed);
    state.counted = state.counted.max(copied);
    if state.progress.cancelled() { CANCEL } else { CONTINUE }
}

fn copy_file(f: &File, mode: Mode, progress: &Progress) -> io::Result<()> {
    let mut state = CopyState { progress, counted: 0 };
    let ok = unsafe {
        CopyFileExW(
            wide_path(&f.from).as_ptr(),
            wide_path(&f.to).as_ptr(),
            Some(on_progress),
            &mut state as *mut _ as _,
            null_mut(),
            COPY_FILE_FAIL_IF_EXISTS,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if mode == Mode::Move {
        let from = real(&f.from);
        let now = fs::symlink_metadata(&from)?;
        if now.file_size() != f.size || now.last_write_time() != f.modified || fs::metadata(real(&f.to))?.file_size() != f.size {
            return Err(io::Error::other("The file changed while it was being moved, so the original was kept"));
        }
        fs::remove_file(from)?;
    }
    Ok(())
}

pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    let mut free = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(wide_path(dir).as_ptr(), &mut free, null_mut(), null_mut()) };
    (ok != 0).then_some(free)
}

/// Spinning disks get slower when several files are copied at once, SSDs get faster.
fn has_seek_penalty(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
    let Prefix::Disk(letter) = prefix.kind() else { return false };
    let volume = crate::shell::wide(&format!("\\\\.\\{}:", letter as char));
    unsafe {
        let disk = CreateFileW(volume.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if disk == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut query: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
        query.PropertyId = StorageDeviceSeekPenaltyProperty;
        query.QueryType = PropertyStandardQuery;
        let mut answer: DEVICE_SEEK_PENALTY_DESCRIPTOR = std::mem::zeroed();
        let mut len = 0;
        let ok = DeviceIoControl(
            disk,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query as *const _ as _,
            size_of_val(&query) as u32,
            &mut answer as *mut _ as _,
            size_of_val(&answer) as u32,
            &mut len,
            null_mut(),
        );
        CloseHandle(disk);
        ok != 0 && answer.IncursSeekPenalty != 0
    }
}

fn operation(owner: isize, flags: FILEOPERATION_FLAGS) -> windows::core::Result<IFileOperation> {
    crate::shell::init_thread();
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(flags)?;
        if owner != 0 {
            op.SetOwnerWindow(HWND(owner as _))?;
        }
        Ok(op)
    }
}

fn shell_item(path: &Path) -> windows::core::Result<IShellItem> {
    if misread(path) {
        return Err(windows::core::Error::new(E_INVALIDARG, ODD_NAME));
    }
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
}

fn ask_windows(pairs: &[Pair], mode: Mode, owner: isize, report: &mut Report) {
    let result = operation(owner, FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | FOF_NO_CONNECTED_ELEMENTS).and_then(|op| {
        let add = |(from, to): &Pair| {
            let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else { return Ok(()) };
            let (item, folder, name) = (shell_item(from)?, shell_item(folder)?, HSTRING::from(name));
            match mode {
                Mode::Copy => unsafe { op.CopyItem(&item, &folder, &name, None) },
                Mode::Move => unsafe { op.MoveItem(&item, &folder, &name, None) },
            }
        };
        run_each(&op, pairs, |pair| &pair.0, add, report)
    });
    if let Err(e) = result {
        report.failed.push((pairs[0].0.clone(), e.message()));
    }
}

/// Items that can't be added, such as ones that are gone, are reported and don't hold up the others.
fn run_each<T>(
    op: &IFileOperation, items: &[T], path: fn(&T) -> &PathBuf, add: impl Fn(&T) -> windows::core::Result<()>, report: &mut Report,
) -> windows::core::Result<()> {
    let before = report.failed.len();
    report.failed.extend(items.iter().filter_map(|item| Some((path(item).clone(), add(item).err()?.message()))));
    if report.failed.len() - before < items.len() {
        report.cancelled |= unsafe { run(op) }?;
    }
    Ok(())
}

unsafe fn run(op: &IFileOperation) -> windows::core::Result<bool> {
    const CANCELLED: [u32; 2] = [0x8007_04C7, 0x8027_0000];
    unsafe {
        match op.PerformOperations() {
            Err(e) if CANCELLED.contains(&(e.code().0 as u32)) => Ok(true),
            Err(e) => Err(e),
            Ok(()) => Ok(op.GetAnyOperationsAborted()?.as_bool()),
        }
    }
}

/// Notes where Windows puts each deleted item, because the Recycle Bin gives it a new name.
#[implement(IFileOperationProgressSink)]
struct Bin(Arc<Mutex<Vec<Pair>>>);

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Bin_Impl {
    fn PostDeleteItem(&self, _: u32, item: Ref<IShellItem>, result: HRESULT, bin: Ref<IShellItem>) -> windows::core::Result<()> {
        if result.is_ok()
            && let (Some(item), Some(bin)) = (item.as_ref(), bin.as_ref())
            && let (Some(from), Some(to)) = (disk_path(item), disk_path(bin))
        {
            self.0.lock().unwrap().push((from, to));
        }
        Ok(())
    }
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

fn disk_path(item: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let text = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = text.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(text.0 as _));
        path
    }
}

/// The small file in which the Recycle Bin keeps the old name and place of an item.
fn bin_note(item: &Path) -> Option<PathBuf> {
    let name = item.file_name()?.to_string_lossy().into_owned();
    let in_bin = item.parent()?.parent()?.file_name()?.eq_ignore_ascii_case("$Recycle.Bin");
    in_bin.then(|| item.with_file_name(format!("$I{}", name.strip_prefix("$R").unwrap_or_default())))
}

/// Puts items back from the Recycle Bin, as (place in the bin, old place). An old place that is taken stays as it is.
pub fn restore(pairs: &[Pair]) -> Report {
    let mut report = Report::default();
    for (bin, home) in pairs {
        let Some(note) = bin_note(bin).filter(|_| exists(bin)) else {
            report.failed.push((home.clone(), "It is no longer in the Recycle Bin".into()));
            continue;
        };
        let _ = home.parent().map(|p| fs::create_dir_all(real(p)));
        match rename(bin, home) {
            Ok(()) => {
                let _ = fs::remove_file(note);
                report.finished.push((bin.clone(), home.clone()));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                report.failed.push((home.clone(), "A new item has the same name, so the old one stays in the Recycle Bin".into()));
            }
            Err(e) => report.failed.push((home.clone(), e.to_string())),
        }
    }
    report
}

/// Sends items to the Recycle Bin and reports where each one is now. On drives without one, Windows asks before deleting for good.
pub fn recycle(paths: &[PathBuf], owner: isize) -> Report {
    delete(paths, FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING | FOF_NOCONFIRMATION | FOF_NO_CONNECTED_ELEMENTS, owner)
}

fn delete(paths: &[PathBuf], flags: FILEOPERATION_FLAGS, owner: isize) -> Report {
    let mut report = Report::default();
    let places: Arc<Mutex<Vec<Pair>>> = Arc::default();
    let result = operation(owner, flags).and_then(|op| {
        unsafe { op.Advise(&IFileOperationProgressSink::from(Bin(places.clone()))) }?;
        run_each(&op, paths, |path| path, |path| unsafe { op.DeleteItem(&shell_item(path)?, None) }, &mut report)
    });
    if let Err(e) = result {
        report.failed.push((paths[0].clone(), e.message()));
    }
    let places = places.lock().unwrap();
    let bin_place = |p: &PathBuf| places.iter().find(|(from, _)| from == p).map(|(_, to)| to.clone()).unwrap_or_default();
    let failed: HashSet<&PathBuf> = report.failed.iter().map(|(path, _)| path).collect();
    report.finished = paths.iter().filter(|p| !failed.contains(p) && !exists(p)).map(|p| (p.clone(), bin_place(p))).collect();
    report
}

pub fn check_name(name: &str) -> Result<(), &'static str> {
    const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = name.split('.').next().unwrap_or_default().trim().to_lowercase();
    let numbered = ["com", "lpt"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
    });
    if name.trim().is_empty() {
        Err("Type a name first")
    } else if name.chars().any(|c| c < ' ' || "\\/:*?\"<>|".contains(c)) {
        Err("Names can't contain \\ / : * ? \" < > |")
    } else if name.ends_with(['.', ' ']) {
        Err("Names can't end with a dot or a space")
    } else if RESERVED.contains(&stem.as_str()) || numbered {
        Err("Windows reserves that name")
    } else {
        Ok(())
    }
}

pub fn new_folder(dir: &Path) -> io::Result<PathBuf> {
    first_free(dir, "New folder", "", |path| fs::create_dir(path))
}

pub fn new_file(dir: &Path) -> io::Result<PathBuf> {
    first_free(dir, "New file", ".txt", |path| fs::File::create_new(path).map(drop))
}

fn first_free(dir: &Path, stem: &str, ext: &str, create: impl Fn(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    for n in 1.. {
        let path = dir.join(if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") });
        match create(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => return result.map(|_| path),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_path_becomes_the_real_one() {
        let root = std::env::temp_dir().join(format!("sm-Exact-{}", std::process::id()));
        let folder = root.join("Some Folder");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Note.txt"), "x").unwrap();
        let root = exact(&root);
        let typed = root.to_string_lossy().to_lowercase().replace('\\', "/") + "/some folder/../SOME folder/";
        assert_eq!(exact(Path::new(&typed)), root.join("Some Folder"));
        assert_eq!(exact(&root.join("New* one")), root.join("New* one"));
        assert_eq!(exact(Path::new("//pc/share/x")), Path::new("\\\\pc\\share\\x"));
        assert_eq!(exact(Path::new("c:/")), Path::new("C:\\"));

        let same = PathBuf::from(folder.to_string_lossy().to_lowercase());
        let report = paste(&[folder.join("Note.txt")], &same, Mode::Copy, 0, &Progress::default());
        assert!(report.failed.is_empty() && folder.join("Note - Copy.txt").exists(), "{report:?}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_name_that_ends_in_a_dot_or_a_space_is_its_own_file() {
        let root = std::env::temp_dir().join(format!("sm-dots-{}", std::process::id()));
        let _ = fs::remove_dir_all(real(&root));
        fs::create_dir_all(root.join("to")).unwrap();
        let read = |path: PathBuf| fs::read_to_string(real(&path)).ok();
        for odd in ["report.", "report ", "aux.h"] {
            fs::write(root.join("report"), "plain").unwrap();
            fs::write(real(&root.join(odd)), odd).unwrap();
            let to = root.join("to");
            let copied = paste(&[root.join(odd)], &to, Mode::Copy, 0, &Progress::default());
            assert!(copied.failed.is_empty() && !copied.used_windows, "{copied:?}");
            assert_eq!(read(to.join(odd)).as_deref(), Some(odd));
            rename(&root.join(odd), &root.join("new")).unwrap();
            assert_eq!((read(root.join("new")).as_deref(), read(root.join("report")).as_deref()), (Some(odd), Some("plain")));
            rename(&root.join("new"), &root.join(odd)).unwrap();
            let deleted = delete(&[root.join(odd)], FOF_NOCONFIRMATION, 0);
            if odd == "aux.h" {
                assert!(!exists(&root.join(odd)), "{deleted:?}");
            } else {
                assert!(deleted.failed[0].1 == ODD_NAME && exists(&root.join(odd)), "{deleted:?}");
                assert!(crate::dragdrop::data_object(&[root.join(odd)]).is_err() && !crate::actions::open(&root.join(odd).to_string_lossy()));
            }
            assert!(root.join("report").exists());
        }
        assert_eq!(real(Path::new("C:/a/b./c")), Path::new("\\\\?\\C:\\a\\b.\\c"));
        assert_eq!(real(Path::new("\\\\pc\\share\\b.")), Path::new("\\\\?\\UNC\\pc\\share\\b."));
        for path in ["C:\\a\\b.", "\\\\pc\\share\\b.", "C:\\a"] {
            assert_eq!(plain(&real(Path::new(path))), Path::new(path));
        }
        assert_eq!(real(Path::new("C:\\a\\..\\b.")), Path::new("C:\\a\\..\\b."));
        fs::remove_dir_all(real(&root)).unwrap();
    }

    #[test]
    fn a_missing_item_does_not_hold_up_the_others() {
        let root = std::env::temp_dir().join(format!("sm-missing-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let (gone, good, copy) = (root.join("gone.txt"), root.join("good.txt"), root.join("copy.txt"));
        fs::write(&good, "good").unwrap();

        let mut report = Report::default();
        ask_windows(&[(gone.clone(), root.join("x")), (good.clone(), copy.clone())], Mode::Copy, 0, &mut report);
        assert!(copy.exists() && !report.cancelled);
        assert_eq!(report.failed.iter().map(|f| &f.0).collect::<Vec<_>>(), [&gone]);

        // Without the Recycle Bin, so the test leaves nothing in the real one.
        let report = delete(&[gone.clone(), good.clone()], FOF_NOCONFIRMATION, 0);
        assert!(!good.exists());
        assert_eq!(report.finished, [(good, PathBuf::new())]);
        assert_eq!(report.failed.iter().map(|f| &f.0).collect::<Vec<_>>(), [&gone]);

        let report = recycle(&[gone.clone()], 0);
        assert!(report.finished.is_empty() && report.failed.len() == 1 && !report.cancelled);
        fs::remove_dir_all(root).unwrap();
    }
}
