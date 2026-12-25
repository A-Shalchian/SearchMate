use crate::archive::{cancelled, safe, stream};
use crate::fileops::{Progress, Report, free_space};
use std::ffi::{CStr, c_char, c_void};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, SystemTime};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

const CHUNK: usize = 256 << 10;
const LOCKED: &str = "It needs a password, which isn't supported yet";
const ENDINGS: &[&str] = &[".zip", ".7z", ".rar", ".tar", ".tgz", ".tbz2", ".txz", ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".cab", ".iso"];

fn ending(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    ENDINGS.iter().copied().filter(|e| name.len() > e.len() && name.ends_with(e)).max_by_key(|e| e.len())
}

pub fn is_archive(name: &str) -> bool {
    ending(name).is_some()
}

/// The folder beside the archive that has its name without the ending.
pub fn folder_for(archive: &Path) -> PathBuf {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    match ending(&name) {
        Some(end) => archive.with_file_name(name[..name.len() - end.len()].trim_end_matches(['.', ' '])),
        None => archive.with_extension(""),
    }
}

type Handle = *mut c_void;

/// Declares the functions of libarchive that are used here, and finds them in the copy that comes with Windows.
macro_rules! library {
    ($($name:ident: fn($($arg:ty),*) -> $out:ty;)*) => {
        struct Library { $($name: unsafe extern "C" fn($($arg),*) -> $out,)* }

        fn library() -> io::Result<&'static Library> {
            static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
            let load = || unsafe {
                let name: Vec<u16> = "archiveint.dll\0".encode_utf16().collect();
                let dll = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                if dll.is_null() {
                    return None;
                }
                Some(Library { $($name: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn($($arg),*) -> $out>(
                    GetProcAddress(dll, concat!("archive_", stringify!($name), "\0").as_ptr())?,
                ),)* })
            };
            LIBRARY.get_or_init(load).as_ref().ok_or_else(|| io::Error::other("This version of Windows can only open ZIP files"))
        }
    };
}

library! {
    read_new: fn() -> Handle;
    read_support_filter_all: fn(Handle) -> i32;
    read_support_format_all: fn(Handle) -> i32;
    read_open_filename_w: fn(Handle, *const u16, usize) -> i32;
    read_next_header: fn(Handle, *mut Handle) -> i32;
    read_data: fn(Handle, *mut u8, usize) -> isize;
    read_free: fn(Handle) -> i32;
    filter_bytes: fn(Handle, i32) -> i64;
    error_string: fn(Handle) -> *const c_char;
    entry_pathname_w: fn(Handle) -> *const u16;
    entry_hardlink_w: fn(Handle) -> *const u16;
    entry_filetype: fn(Handle) -> u16;
    entry_size: fn(Handle) -> i64;
    entry_mtime: fn(Handle) -> i64;
    entry_is_encrypted: fn(Handle) -> i32;
}

const END: i32 = 1;
const WARN: i32 = -20;

struct Reader {
    library: &'static Library,
    handle: Handle,
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { (self.library.read_free)(self.handle) };
    }
}

struct Entry {
    name: String,
    /// `None` for links and other special things.
    is_dir: Option<bool>,
    locked: bool,
    size: u64,
    modified: i64,
}

impl Reader {
    fn open(path: &Path) -> io::Result<Reader> {
        let library = library()?;
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            let reader = Reader { library, handle: (library.read_new)() };
            (library.read_support_filter_all)(reader.handle);
            (library.read_support_format_all)(reader.handle);
            match (library.read_open_filename_w)(reader.handle, name.as_ptr(), CHUNK) {
                0.. | WARN => Ok(reader),
                _ => Err(reader.error()),
            }
        }
    }

    fn error(&self) -> io::Error {
        let text = unsafe { (self.library.error_string)(self.handle) };
        let text = if text.is_null() { "It can't be read".into() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy() };
        let locked = ["encrypt", "passphrase", "password"].iter().any(|word| text.to_lowercase().contains(word));
        io::Error::other(if locked { LOCKED.to_owned() } else { text.into_owned() })
    }

    fn next(&self) -> io::Result<Option<Entry>> {
        let of = self.library;
        unsafe {
            let mut entry = std::ptr::null_mut();
            match (of.read_next_header)(self.handle, &mut entry) {
                END => return Ok(None),
                0 | WARN => {}
                _ => return Err(self.error()),
            }
            let name = (of.entry_pathname_w)(entry);
            let kind = (of.entry_filetype)(entry) & 0o170000;
            Ok(Some(Entry {
                name: if name.is_null() { String::new() } else { U16CStr(name).text() },
                is_dir: match kind {
                    _ if !(of.entry_hardlink_w)(entry).is_null() => None,
                    0o040000 => Some(true),
                    0o100000 => Some(false),
                    _ => None,
                },
                locked: (of.entry_is_encrypted)(entry) == 1,
                size: (of.entry_size)(entry).max(0) as u64,
                modified: (of.entry_mtime)(entry),
            }))
        }
    }

    /// Reads the next piece of the file that `next` stopped at. 0 is the end.
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        match unsafe { (self.library.read_data)(self.handle, buffer.as_mut_ptr(), buffer.len()) } {
            n @ 0.. => Ok(n as usize),
            _ => Err(self.error()),
        }
    }

    /// How much of the archive itself was read.
    fn done(&self) -> u64 {
        unsafe { (self.library.filter_bytes)(self.handle, -1) }.max(0) as u64
    }
}

struct U16CStr(*const u16);

impl U16CStr {
    unsafe fn text(&self) -> String {
        unsafe {
            let len = (0..).take_while(|&i| *self.0.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(self.0, len))
        }
    }
}

/// Extracts into `target`, which must not exist yet. Nothing outside that folder is written.
pub fn unpack(archive: &Path, target: &Path, progress: &Progress, report: &mut Report) -> io::Result<()> {
    let reader = Reader::open(archive)?;
    progress.total_bytes.store(fs::metadata(archive)?.len(), Relaxed);
    let origin = fs::read(stream(archive)).ok();
    let mut next = reader.next()?;
    fs::create_dir(target)?;
    while let Some(entry) = next {
        if progress.cancel.load(Relaxed) {
            break;
        }
        let name = entry.name.replace('/', "\\");
        let name = Path::new(name.trim_start_matches(".\\").trim_end_matches('\\'));
        let result = match entry.is_dir {
            _ if matches!(entry.name.as_str(), "." | "./") => Ok(()),
            _ if !safe(name) => Err(io::Error::other("Unsafe file name, so it was not extracted")),
            None => Err(io::Error::other("Links are not extracted")),
            Some(true) => fs::create_dir_all(target.join(name)),
            Some(false) if entry.locked => Err(io::Error::other(LOCKED)),
            Some(false) => extract_one(&reader, &entry, &target.join(name), origin.as_deref(), progress),
        };
        if let Err(e) = result {
            if e.kind() == io::ErrorKind::StorageFull {
                return Err(e);
            }
            if e.kind() != io::ErrorKind::Interrupted {
                report.failed.push((PathBuf::from(&entry.name), e.to_string()));
            }
        }
        next = reader.next()?;
    }
    Ok(())
}

fn extract_one(reader: &Reader, entry: &Entry, path: &Path, origin: Option<&[u8]>, progress: &Progress) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        if free_space(parent).is_some_and(|free| free < entry.size) {
            let text = format!("Not enough space. This needs {}", crate::shell::format_size(entry.size));
            return Err(io::Error::new(io::ErrorKind::StorageFull, text));
        }
    }
    let mut out = File::create_new(path)?;
    let mut buffer = vec![0; CHUNK];
    let mut copy = || loop {
        if progress.cancel.load(Relaxed) {
            return Err(cancelled());
        }
        match reader.read(&mut buffer)? {
            0 => return Ok(()),
            n => out.write_all(&buffer[..n])?,
        }
        progress.done_bytes.store(reader.done(), Relaxed);
    };
    if let Err(e) = copy() {
        drop(out);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    drop(out);
    progress.done_files.fetch_add(1, Relaxed);
    // Carries over the "came from the internet" mark, so Windows still warns before running these files.
    if let Some(origin) = origin {
        fs::write(stream(path), origin)?;
    }
    if entry.modified > 0 {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(entry.modified as u64);
        let _ = File::options().write(true).open(path).and_then(|file| file.set_modified(time));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_named_after_the_archive() {
        let name = |n: &str| folder_for(Path::new(n)).to_string_lossy().into_owned();
        assert_eq!([name("a.7z"), name("b.v2.RAR"), name("c.tar.gz"), name("d.zip")], ["a", "b.v2", "c", "d"]);
        assert!(is_archive("x.Tar.XZ") && !is_archive("x.gz") && !is_archive(".zip") && !is_archive("x.txt"));
    }

    #[test]
    fn a_7z_file_is_extracted_beside_it() {
        let root = std::env::temp_dir().join(format!("searchmate-unpack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("in\\deep")).unwrap();
        fs::write(root.join("in\\a.txt"), "one").unwrap();
        fs::write(root.join("in\\deep\\b.txt"), "two").unwrap();
        let archive = root.join("pack.7z");
        let tar = "C:\\Windows\\System32\\tar.exe";
        assert!(std::process::Command::new(tar).args(["-a", "-cf"]).arg(&archive).arg("-C").arg(&root).arg("in").status().unwrap().success());
        fs::write(stream(&archive), "[ZoneTransfer]\r\nZoneId=3").unwrap();
        fs::create_dir(root.join("pack")).unwrap();

        fs::write(root.join("in\\mine.txt"), "mine").unwrap();
        let report = crate::archive::extract_here(&archive, &Progress::default());
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.finished, [(archive.clone(), root.join("in (2)"))]);
        assert_eq!(fs::read_to_string(root.join("in (2)\\deep\\b.txt")).unwrap(), "two");
        assert!(root.join("in\\mine.txt").exists() && !root.join("pack (2)").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 4, "no extra folder is left");

        let progress = Progress::default();
        let report = crate::archive::extract(&archive, &progress);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let made = &report.finished[0].1;
        assert!(made.ends_with("pack (2)"), "the folder that was there stays alone");
        assert_eq!(fs::read_to_string(made.join("in\\deep\\b.txt")).unwrap(), "two");
        assert!(fs::read_to_string(stream(&made.join("in\\a.txt"))).unwrap().contains("ZoneId=3"));
        assert_eq!(progress.done_files.load(Relaxed), 2);

        let mut sneaky = vec![0u8; 512];
        sneaky[..6].copy_from_slice(b"../out");
        sneaky[100..107].copy_from_slice(b"0000644");
        sneaky[124..135].copy_from_slice(b"00000000000");
        sneaky[156] = b'0';
        sneaky[148..156].fill(b' ');
        let sum: u32 = sneaky.iter().map(|&b| b as u32).sum();
        sneaky[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        sneaky.extend([0; 1024]);
        fs::write(root.join("sneaky.tar"), sneaky).unwrap();
        let report = crate::archive::extract(&root.join("sneaky.tar"), &Progress::default());
        assert!(report.failed[0].1.contains("Unsafe") && !root.join("out").exists(), "{:?}", report.failed);

        fs::write(root.join("bad.rar"), "nothing").unwrap();
        let report = crate::archive::extract(&root.join("bad.rar"), &Progress::default());
        assert!(report.failed.len() == 1 && report.finished.is_empty() && !root.join("bad").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
