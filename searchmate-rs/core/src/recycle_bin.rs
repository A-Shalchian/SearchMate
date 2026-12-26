//! Reads the Recycle Bin. Each deleted item is a pair of files there: `$R…` is the item, `$I…` says where it was.

use crate::shell::{drives, wide};
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::SHEmptyRecycleBinW;

/// Points to another folder for testing, so tests never see or empty the real one.
const FOR_TESTING: &str = "SEARCHMATE_BIN";
const DIRECTORY: u32 = 0x10;

pub struct Deleted {
    /// Where it was.
    pub home: PathBuf,
    /// Where it is now.
    pub now: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: u64,
    pub deleted: u64,
}

fn user_id() -> Option<String> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut data = [0u64; 32];
        let mut len = 0;
        let ok = GetTokenInformation(token, TokenUser, data.as_mut_ptr().cast(), size_of_val(&data) as u32, &mut len);
        CloseHandle(token);
        let mut text = null_mut();
        if ok == 0 || ConvertSidToStringSidW((*data.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0 {
            return None;
        }
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let id = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Some(id)
    }
}

/// Every drive keeps its own part of the bin.
pub fn folders() -> Vec<PathBuf> {
    if let Some(folder) = std::env::var_os(FOR_TESTING) {
        return vec![folder.into()];
    }
    let Some(id) = user_id() else { return Vec::new() };
    drives().into_iter().map(|d| Path::new(&d.root).join("$Recycle.Bin").join(&id)).filter(|p| p.is_dir()).collect()
}

pub fn list() -> io::Result<Vec<Deleted>> {
    list_in(&folders())
}

/// A drive that can't be read does not hide what is on the others.
fn list_in(folders: &[PathBuf]) -> io::Result<Vec<Deleted>> {
    let mut found = Vec::new();
    let mut unreadable = None;
    for folder in folders {
        let entries = match folder.read_dir() {
            Ok(entries) => entries,
            Err(e) => {
                unreadable = Some(e);
                continue;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("$I") else { continue };
            let now = entry.path().with_file_name(format!("$R{rest}"));
            let Ok(meta) = now.symlink_metadata() else { continue };
            let Some((home, size, deleted)) = std::fs::read(entry.path()).ok().and_then(|note| parse(&note)) else { continue };
            found.push(Deleted { home, now, is_dir: meta.file_attributes() & DIRECTORY != 0, size, modified: meta.last_write_time(), deleted });
        }
    }
    match unreadable {
        Some(e) if found.is_empty() => Err(e),
        _ => Ok(found),
    }
}

/// The old place, the size and the time of deletion.
fn parse(note: &[u8]) -> Option<(PathBuf, u64, u64)> {
    let number = |at: usize| Some(u64::from_le_bytes(note.get(at..at + 8)?.try_into().ok()?));
    // Windows 10 added the length of the path in front of it.
    let start = if number(0)? >= 2 { 28 } else { 24 };
    let text: Vec<u16> = note.get(start..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    let home = PathBuf::from(String::from_utf16_lossy(&text));
    (home.is_absolute() && home.file_name().is_some()).then_some((home, number(8)?, number(16)?))
}

/// Windows asks before it deletes everything for good.
pub fn empty(owner: isize) {
    if std::env::var_os(FOR_TESTING).is_none() {
        unsafe { SHEmptyRecycleBinW(owner as HWND, wide("").as_ptr(), 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_from_old_and_new_windows() {
        let path = |p: &str| p.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let head = |version: u64| [version, 5, 77].iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let old = [head(1), path("C:\\a\\b.txt")].concat();
        let new = [head(2), 11u32.to_le_bytes().to_vec(), path("C:\\a\\b.txt")].concat();
        for note in [old, new] {
            assert_eq!(parse(&note), Some(("C:\\a\\b.txt".into(), 5, 77)));
        }
        assert_eq!(parse(&[head(2), 3u32.to_le_bytes().to_vec(), path("a.x")].concat()), None, "no full path");
        assert_eq!(parse(b"short"), None);
    }

    #[test]
    fn an_unreadable_drive_does_not_hide_the_others() {
        let root = std::env::temp_dir().join(format!("sm-bins-{}", std::process::id()));
        let (gone, good) = (root.join("gone"), root.join("good"));
        std::fs::create_dir_all(&good).unwrap();
        let home = "C:\\a\\b.txt".encode_utf16().chain([0]).flat_map(u16::to_le_bytes);
        let note: Vec<u8> = [1u64, 5, 77].iter().flat_map(|n| n.to_le_bytes()).chain(home).collect();
        std::fs::write(good.join("$IX.txt"), note).unwrap();
        std::fs::write(good.join("$RX.txt"), "hello").unwrap();
        assert_eq!(list_in(&[gone.clone(), good]).unwrap().len(), 1);
        assert!(list_in(&[gone]).is_err());
        assert!(list_in(&[]).unwrap().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_deleted_file_is_listed_and_comes_back() {
        let file = std::env::temp_dir().join(format!("searchmate-bin-{}.txt", std::process::id()));
        std::fs::write(&file, "hello").unwrap();
        crate::shell::init_thread();
        assert!(crate::fileops::recycle(&[file.clone()], 0).failed.is_empty());
        let all = list().unwrap();
        let found = all.iter().find(|d| d.home.file_name() == file.file_name()).expect("it is in the list");
        assert!(found.size == 5 && !found.is_dir && found.deleted > 0);
        let report = crate::fileops::restore(&[(found.now.clone(), file.clone())]);
        assert!(report.failed.is_empty() && std::fs::read_to_string(&file).unwrap() == "hello");
        std::fs::remove_file(file).unwrap();
    }
}
