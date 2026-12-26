use crate::unpack;
use crate::fileops::{Progress, Report, check_name, exists, free_space, real};
use rayon::prelude::*;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Cursor, Read, Seek, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::FileSystem::{FileTimeToLocalFileTime, LocalFileTimeToFileTime, SetFileTime};
use windows_sys::Win32::System::WindowsProgramming::{DosDateTimeToFileTime, FileTimeToDosDateTime};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Files up to this size are compressed in memory, many at once. Bigger ones stream straight to disk.
const IN_MEMORY: u64 = 32 << 20;
const BATCH: u64 = 128 << 20;
const CHUNK: usize = 256 << 10;
const ALREADY_PACKED: &[&str] = &[
    "zip", "7z", "rar", "gz", "xz", "zst", "jpg", "jpeg", "png", "gif", "webp", "heic", "mp3", "m4a", "ogg", "flac",
    "mp4", "mov", "mkv", "avi", "webm", "docx", "xlsx", "pptx", "apk", "jar", "msix",
];

struct Source {
    path: PathBuf,
    name: String,
    size: u64,
    modified: u64,
}

pub(crate) fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Cancelled")
}

pub fn free_name(target: PathBuf) -> PathBuf {
    if !exists(&target) {
        return target;
    }
    let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = if target.extension().is_some_and(|e| e == "zip") { name.split_at(name.len() - 4) } else { (&name[..], "") };
    (2..).map(|n| target.with_file_name(format!("{stem} ({n}){ext}"))).find(|p| !exists(p)).expect("the counter never runs out")
}

/// Adds the items to a new zip beside the first one.
pub fn compress(sources: &[PathBuf], progress: &Progress) -> Report {
    let mut report = Report::default();
    let Some((first, folder)) = sources.first().and_then(|s| Some((s, s.parent()?))) else { return report };
    let base = if first.is_dir() { first.file_name() } else { first.file_stem() }.unwrap_or_default();
    let target = free_name(folder.join(format!("{}.zip", base.to_string_lossy())));
    match write_zip(sources, &target, progress, &mut report) {
        Ok(()) => report.finished.push((first.clone(), target)),
        Err((created, e)) => {
            // Only the half-written zip this call made is removed.
            if created {
                let _ = fs::remove_file(&target);
            }
            report.cancelled = progress.cancel.load(Relaxed);
            if !report.cancelled {
                report.failed.push((target, e.to_string()));
            }
        }
    }
    report
}

fn write_zip(sources: &[PathBuf], target: &Path, progress: &Progress, report: &mut Report) -> Result<(), (bool, io::Error)> {
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    let mut taken = HashSet::new();
    let mut queue: Vec<(PathBuf, String)> = Vec::new();
    for source in sources {
        let Some(name) = source.file_name() else { continue };
        let name = numbered(&name.to_string_lossy(), source.is_dir(), |n| taken.contains(&n.to_lowercase()));
        taken.insert(name.to_lowercase());
        queue.push((source.clone(), name));
    }
    while let Some((path, name)) = queue.pop() {
        let meta = match fs::symlink_metadata(real(&path)) {
            Ok(meta) if !meta.is_symlink() => meta,
            Ok(_) => {
                report.failed.push((path, "Links are left out of zip files".into()));
                continue;
            }
            Err(e) => {
                report.failed.push((path, e.to_string()));
                continue;
            }
        };
        if !meta.is_dir() {
            files.push(Source { path, name, size: meta.file_size(), modified: meta.last_write_time() });
            continue;
        }
        match fs::read_dir(real(&path)) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(e) => queue.push((path.join(e.file_name()), format!("{name}/{}", e.file_name().to_string_lossy()))),
                        Err(e) => report.failed.push((path.clone(), format!("Some files in it can't be listed. {e}"))),
                    }
                }
                dirs.push(name);
            }
            Err(e) => report.failed.push((path, e.to_string())),
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    progress.total_bytes.store(files.iter().map(|f| f.size).sum(), Relaxed);
    progress.total_files.store(files.len() as u64, Relaxed);

    let file = OpenOptions::new().read(true).write(true).create_new(true).open(target).map_err(|e| (false, e))?;
    let write = || -> io::Result<()> {
        let mut zip = ZipWriter::new(BufWriter::with_capacity(1 << 20, file)).set_auto_large_file();
        for dir in dirs {
            zip.add_directory(dir, SimpleFileOptions::default())?;
        }
        let failed = Mutex::new(Vec::new());
        let mut rest = &files[..];
        while !rest.is_empty() {
            let mut size = 0;
            let batch = rest.iter().take_while(|f| f.size <= IN_MEMORY && { size += f.size; size <= BATCH }).count();
            if batch == 0 {
                let f = &rest[0];
                rest = &rest[1..];
                let mut input = match Input::open(f) {
                    Ok(input) => input,
                    Err(e) => {
                        failed.lock().unwrap().push((f.path.clone(), e.to_string()));
                        continue;
                    }
                };
                match add(&mut zip, &mut input, f, progress) {
                    Ok(()) => {}
                    Err(e) if input.failed => {
                        zip.abort_file()?;
                        failed.lock().unwrap().push((f.path.clone(), e.to_string()));
                    }
                    Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", f.name))),
                }
                continue;
            }
            let packed: Vec<Option<Vec<u8>>> = rest[..batch]
                .par_iter()
                .map(|f| {
                    let mut one = ZipWriter::new(Cursor::new(Vec::new()));
                    match Input::open(f).and_then(|mut input| add(&mut one, &mut input, f, progress)).and_then(|_| Ok(one.finish()?.into_inner())) {
                        Ok(bytes) => Some(bytes),
                        Err(e) => {
                            failed.lock().unwrap().push((f.path.clone(), e.to_string()));
                            None
                        }
                    }
                })
                .collect();
            for bytes in packed.into_iter().flatten() {
                zip.merge_archive(ZipArchive::new(Cursor::new(bytes))?)?;
            }
            rest = &rest[batch..];
            if progress.cancel.load(Relaxed) {
                return Err(cancelled());
            }
        }
        report.failed.extend(failed.into_inner().unwrap());
        zip.finish()?.flush()
    };
    write().map_err(|e| (true, e))
}

/// Remembers that reading failed, because then only this file is left out. A failed write ends the whole zip.
struct Input {
    file: File,
    failed: bool,
}

impl Input {
    fn open(f: &Source) -> io::Result<Input> {
        Ok(Input { file: File::open(real(&f.path))?, failed: false })
    }
}

impl Read for Input {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.read(buffer).inspect_err(|_| self.failed = true)
    }
}

fn add<W: Write + Seek>(zip: &mut ZipWriter<W>, input: &mut Input, f: &Source, progress: &Progress) -> io::Result<()> {
    let ext = f.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let method = if ALREADY_PACKED.contains(&ext.as_str()) { CompressionMethod::Stored } else { CompressionMethod::Deflated };
    let options = SimpleFileOptions::default()
        .compression_method(method)
        .large_file(f.size >= u32::MAX as u64)
        .last_modified_time(to_zip_time(f.modified));
    zip.start_file(f.name.as_str(), options)?;
    pump(input, zip, u64::MAX, progress)?;
    progress.done_files.fetch_add(1, Relaxed);
    Ok(())
}

fn pump(from: &mut impl Read, to: &mut impl Write, limit: u64, progress: &Progress) -> io::Result<()> {
    let mut buffer = vec![0; CHUNK];
    let mut written = 0u64;
    loop {
        if progress.cancel.load(Relaxed) {
            return Err(cancelled());
        }
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        written += n as u64;
        if written > limit {
            return Err(io::Error::other("This file is bigger than the zip says it is"));
        }
        to.write_all(&buffer[..n])?;
        progress.done_bytes.fetch_add(n as u64, Relaxed);
    }
}

/// Puts the files straight into the folder the archive is in. Nothing there is replaced.
pub fn extract_here(archive: &Path, progress: &Progress) -> Report {
    let mut report = extract(archive, progress);
    let Some((_, made)) = report.finished.pop() else { return report };
    let Some(folder) = archive.parent() else { return report };
    let mut inside: Vec<_> = match fs::read_dir(&made).and_then(|list| list.map(|e| Ok(e?.path())).collect()) {
        Ok(inside) => inside,
        Err(e) => {
            report.failed.push((made.clone(), format!("The files stay in this folder. {e}")));
            report.finished.push((archive.to_path_buf(), made));
            return report;
        }
    };
    inside.sort();
    // An item with the same name as the new folder can't leave it, so the folder steps aside first.
    let aside = free_name(folder.join(format!("{} (extracting)", made.file_name().unwrap_or_default().to_string_lossy())));
    if let Err(e) = crate::fileops::rename(&made, &aside) {
        report.failed.push((made.clone(), e.to_string()));
        report.finished.push((archive.to_path_buf(), made));
        return report;
    }
    for name in inside.iter().filter_map(|p| p.file_name()) {
        let (from, to) = (aside.join(name), free_beside(folder.join(name), aside.join(name).is_dir()));
        match crate::fileops::rename(&from, &to) {
            Ok(()) => report.finished.push((archive.to_path_buf(), to)),
            Err(e) => report.failed.push((from, e.to_string())),
        }
    }
    // Only goes away when it is empty, so an item that could not move is still there.
    let _ = fs::remove_dir(aside);
    report
}

fn free_beside(target: PathBuf, is_dir: bool) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(numbered(&name, is_dir, |n| exists(&target.with_file_name(n))))
}

fn numbered(name: &str, is_dir: bool, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ending) = crate::bulk::split_name(name, is_dir);
    let nth = |n: u32| if n == 1 { name.to_owned() } else { format!("{stem} ({n}){ending}") };
    (1..).map(nth).find(|n| !taken(n)).expect("the counter never runs out")
}

/// Extracts into a new folder named after the archive. Nothing outside that folder is written.
pub fn extract(archive: &Path, progress: &Progress) -> Report {
    let mut report = Report::default();
    let is_zip = archive.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let target = free_name(unpack::folder_for(archive));
    let result = if is_zip { read_zip(archive, &target, progress, &mut report) } else { unpack::unpack(archive, &target, progress, &mut report) };
    match result {
        Ok(()) => report.cancelled = progress.cancel.load(Relaxed),
        Err(e) => report.failed.push((archive.to_path_buf(), e.to_string())),
    }
    if !report.failed.is_empty() || report.cancelled {
        // Only goes away when it is empty.
        let _ = fs::remove_dir(&target);
    }
    if exists(&target) {
        report.finished.push((archive.to_path_buf(), target));
    }
    report
}

fn read_zip(archive: &Path, target: &Path, progress: &Progress, report: &mut Report) -> io::Result<()> {
    let open = || -> io::Result<_> { Ok(ZipArchive::new(BufReader::with_capacity(CHUNK, File::open(archive)?))?) };
    let mut zip = open()?;
    let (mut files, mut total) = (Vec::new(), 0u64);
    fs::create_dir(target)?;
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i)?;
        let shown = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        let path = match entry.enclosed_name().filter(|p| safe(p)) {
            _ if entry.is_symlink() => Err("Links in zip files are not extracted"),
            _ if entry.encrypted() => Err("This file needs a password, which isn't supported yet"),
            Some(path) => Ok(target.join(path)),
            None => Err("Unsafe file name, so it was not extracted"),
        };
        match path {
            Err(why) => report.failed.push((PathBuf::from(shown), why.into())),
            Ok(path) if entry.is_dir() => fs::create_dir_all(path)?,
            Ok(path) => {
                total = total.saturating_add(entry.size());
                files.push((i, path, entry.size()));
            }
        }
    }
    if free_space(target).is_some_and(|free| free < total) {
        let _ = fs::remove_dir(target);
        return Err(io::Error::other(format!("Not enough space. This needs {}", crate::shell::format_size(total))));
    }
    progress.total_bytes.store(total, Relaxed);
    progress.total_files.store(files.len() as u64, Relaxed);
    let origin = fs::read(stream(archive)).ok();

    let failed = Mutex::new(Vec::new());
    files.par_iter().for_each_init(
        || open().ok(),
        |zip, (i, path, size)| {
            if progress.cancel.load(Relaxed) {
                return;
            }
            let result = match zip {
                Some(zip) => extract_one(zip, *i, path, *size, origin.as_deref(), progress),
                None => Err(io::Error::other("Can't read the zip file")),
            };
            if let Err(e) = result {
                if e.kind() != io::ErrorKind::Interrupted {
                    failed.lock().unwrap().push((path.clone(), e.to_string()));
                }
            }
            progress.done_files.fetch_add(1, Relaxed);
        },
    );
    let failed = failed.into_inner().unwrap();
    for (path, _) in &failed {
        // Folders that were made for this file only. The ones that are not empty stay.
        let _ = path.ancestors().skip(1).take_while(|p| p.starts_with(target)).try_for_each(fs::remove_dir);
    }
    report.failed.extend(failed);
    Ok(())
}

fn extract_one<R: Read + Seek>(
    zip: &mut ZipArchive<R>, index: usize, path: &Path, size: u64, origin: Option<&[u8]>, progress: &Progress,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut entry = zip.by_index(index)?;
    let mut out = OpenOptions::new().write(true).create_new(true).open(path)?;
    if let Err(e) = pump(&mut entry, &mut out, size, progress) {
        drop(out);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    drop(out);
    // Carries over the "came from the internet" mark, so Windows still warns before running these files.
    if let Some(origin) = origin {
        fs::write(stream(path), origin)?;
    }
    if let Some(time) = entry.last_modified() {
        set_modified(path, time);
    }
    Ok(())
}

pub(crate) fn stream(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    PathBuf::from(name)
}

/// Rejects names Windows would treat as something else: a drive, a device, or a hidden stream (a.txt:b).
pub(crate) fn safe(path: &Path) -> bool {
    path.components().next().is_some()
        && path.components().all(|c| match c {
            Component::Normal(name) => name.to_str().is_some_and(|n| check_name(n).is_ok()),
            _ => false,
        })
}

fn to_zip_time(ticks: u64) -> DateTime {
    let utc = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut local = utc;
    let (mut date, mut time) = (0, 0);
    let ok = unsafe { FileTimeToLocalFileTime(&utc, &mut local) != 0 && FileTimeToDosDateTime(&local, &mut date, &mut time) != 0 };
    if ok { DateTime::try_from((date, time)).unwrap_or_default() } else { DateTime::default() }
}

fn set_modified(path: &Path, time: DateTime) {
    use std::os::windows::io::AsRawHandle;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    let (date, time): (u16, u16) = time.into();
    let Ok(file) = OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).open(path) else {
        return;
    };
    unsafe {
        let mut local: FILETIME = std::mem::zeroed();
        let mut utc = local;
        if DosDateTimeToFileTime(date, time, &mut local) != 0 && LocalFileTimeToFileTime(&local, &mut utc) != 0 {
            SetFileTime(file.as_raw_handle() as _, std::ptr::null(), std::ptr::null(), &utc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("sm-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn files_with_the_same_name_all_get_into_the_zip() {
        let root = folder("twins");
        let paths = ["one\\notes.txt", "two\\Notes.txt", "three\\notes (2).txt"].map(|n| root.join(n));
        for path in &paths {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(path, path.to_string_lossy().as_bytes()).unwrap();
        }
        let report = compress(&paths, &Progress::default());
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let mut zip = ZipArchive::new(File::open(&report.finished[0].1).unwrap()).unwrap();
        for (name, path) in ["notes.txt", "Notes (2).txt", "notes (2) (2).txt"].iter().zip(&paths) {
            assert_eq!(io::read_to_string(zip.by_name(name).unwrap()).unwrap(), path.to_string_lossy());
        }
        drop(zip);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn every_common_kind_of_packing_is_extracted() {
        let root = folder("kinds");
        let text = "some text that is packed, some text that is packed";
        for (name, method, number) in [
            ("bzip2", CompressionMethod::Bzip2, None),
            // Without long repeats, Deflate64 is the same as Deflate.
            ("deflate64", CompressionMethod::Deflated, Some(9)),
            ("unknown", CompressionMethod::Deflated, Some(77)),
        ] {
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file("in/a.txt", SimpleFileOptions::default().compression_method(method)).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
            let mut data = zip.finish().unwrap().into_inner();
            if let Some(number) = number {
                data[8] = number;
                let list = data.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
                data[list + 10] = number;
            }
            let archive = root.join(format!("{name}.zip"));
            fs::write(&archive, data).unwrap();
            let report = extract(&archive, &Progress::default());
            if name == "unknown" {
                assert!(report.failed.len() == 1 && report.finished.is_empty() && !root.join(name).exists(), "{report:?}");
            } else {
                assert!(report.failed.is_empty(), "{name}: {:?}", report.failed);
                assert_eq!(fs::read_to_string(root.join(name).join("in\\a.txt")).unwrap(), text);
            }
        }
        // Made with Python, because this library can only read LZMA.
        let lzma = "504b03043f0002000e00000021009bcc9d892f0000003200000008000000696e2f612e747874090405005d0000800000399bc9f2e750b8c5e25da5d4fb90d72af6178d215faa83aab1931de98a9fc76bfffee4a000504b01023f003f0002000e00000021009bcc9d892f00000032000000080000000000000000000000800100000000696e2f612e747874504b0506000000000100010036000000550000000000";
        let data: Vec<u8> = (0..lzma.len()).step_by(2).map(|i| u8::from_str_radix(&lzma[i..i + 2], 16).unwrap()).collect();
        fs::write(root.join("lzma.zip"), data).unwrap();
        let report = extract(&root.join("lzma.zip"), &Progress::default());
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(fs::read_to_string(root.join("lzma\\in\\a.txt")).unwrap(), text);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_locked_file_does_not_stop_the_zip() {
        let root = folder("locked");
        let big = vec![7; IN_MEMORY as usize + 1];
        let paths = ["a closed.bin", "b.txt", "c big.bin", "d locked.bin"].map(|n| root.join(n));
        [&paths[0], &paths[2], &paths[3]].iter().for_each(|p| fs::write(p, &big).unwrap());
        fs::write(&paths[1], "text").unwrap();
        let closed = OpenOptions::new().read(true).share_mode(0).open(&paths[0]).unwrap();
        let locked = OpenOptions::new().write(true).open(&paths[3]).unwrap();
        locked.lock().unwrap();

        let report = compress(&paths, &Progress::default());
        assert_eq!(report.failed.iter().map(|f| &f.0).collect::<Vec<_>>(), [&paths[0], &paths[3]]);
        let mut zip = ZipArchive::new(File::open(&report.finished[0].1).unwrap()).unwrap();
        assert_eq!(zip.len(), 2);
        assert_eq!(io::copy(&mut zip.by_name("c big.bin").unwrap(), &mut io::sink()).unwrap(), big.len() as u64);
        assert_eq!(io::read_to_string(zip.by_name("b.txt").unwrap()).unwrap(), "text");
        drop((zip, closed, locked));
        fs::remove_dir_all(root).unwrap();
    }
}
