//! Makes Windows start this program where it would start its own Task Manager.
//!
//! The setting holds for everyone who uses the computer, so it names a copy in Program Files. Other people
//! can't open the files of the person who installed SearchMate, and only administrators can change that copy.

use crate::wide;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, IsUserAnAdmin, SHGetKnownFolderPath};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

/// `searchmate_core::system` starts this program with these two, as administrator.
const TAKE_OVER: &str = "--replace-windows";
const GIVE_BACK: &str = "--give-back-windows";
const OPTIONS: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe";
const DEBUGGER: &str = "Debugger";
/// What another task manager had put there.
const BEFORE: &str = "BeforeSearchMate";
const FILE: &str = "SearchMateTasks.exe";
/// Where `searchmate_core::system` notes the program that updates replace.
const NEWEST: (&str, &str) = ("Software\\SearchMate", "Tasks");

/// The exit code, when this start was only about the setting.
pub fn ran(arg: Option<&str>) -> Option<i32> {
    let done = match arg? {
        TAKE_OVER => take_over(),
        GIVE_BACK => give_back(),
        _ => return None,
    };
    Some(done.is_err() as i32)
}

/// The copy in Program Files does not get updates, so it starts the program that does.
/// Never with administrator rights, because any program of the user can change that file.
pub fn started_newest() -> bool {
    let (Ok(me), Some(copy)) = (std::env::current_exe(), copy()) else { return false };
    if unsafe { IsUserAnAdmin() } != 0 || !is_same(&me, &copy) {
        return false;
    }
    let Some(newest) = read(HKEY_CURRENT_USER, NEWEST.0, NEWEST.1).map(PathBuf::from) else { return false };
    if is_same(&newest, &copy) {
        return false;
    }
    let Ok(child) = std::process::Command::new(newest).spawn() else { return false };
    unsafe { AllowSetForegroundWindow(child.id()) };
    true
}

fn is_same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn copy() -> Option<PathBuf> {
    unsafe {
        let mut text = null_mut();
        if SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, null_mut(), &mut text) != 0 {
            return None;
        }
        let length = (0..).take_while(|&i| *text.add(i) != 0).count();
        let folder = std::ffi::OsString::from_wide(std::slice::from_raw_parts(text, length));
        Some(PathBuf::from(folder).join("SearchMate").join(FILE))
    }
}

fn take_over() -> io::Result<()> {
    let copy = copy().ok_or_else(io::Error::last_os_error)?;
    let me = std::env::current_exe()?;
    if !is_same(&me, &copy) {
        std::fs::create_dir_all(copy.parent().unwrap())?;
        // A copy that is open can't be replaced, but it can be renamed.
        let old = copy.with_extension("old");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&copy, &old);
        std::fs::copy(me, &copy)?;
        let _ = std::fs::remove_file(old);
    }
    point_at(HKEY_LOCAL_MACHINE, OPTIONS, &copy)
}

fn give_back() -> io::Result<()> {
    put_back(HKEY_LOCAL_MACHINE, OPTIONS)?;
    if let Some(copy) = copy() {
        let _ = std::fs::remove_file(copy.with_extension("old"));
        let _ = std::fs::remove_file(&copy);
        let _ = std::fs::remove_dir(copy.parent().unwrap());
    }
    Ok(())
}

pub fn point_at(root: HKEY, key: &str, program: &Path) -> io::Result<()> {
    if let Some(before) = read(root, key, DEBUGGER).filter(|now| !is_ours(now)) {
        write(root, key, BEFORE, &before)?;
    }
    write(root, key, DEBUGGER, &format!("\"{}\"", program.display()))
}

pub fn put_back(root: HKEY, key: &str) -> io::Result<()> {
    if !read(root, key, DEBUGGER).is_some_and(|now| is_ours(&now)) {
        return Ok(());
    }
    match read(root, key, BEFORE) {
        Some(before) => write(root, key, DEBUGGER, &before)?,
        None => remove(root, key, DEBUGGER)?,
    }
    remove(root, key, BEFORE)
}

fn is_ours(command: &str) -> bool {
    command.to_lowercase().contains(&FILE.to_lowercase())
}

pub fn read(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    let done = unsafe { RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), text.as_mut_ptr().cast(), &mut size) };
    (done == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]))
}

pub fn write(root: HKEY, key: &str, name: &str, value: &str) -> io::Result<()> {
    let (key, name, value) = (wide(key), wide(name), wide(value));
    let size = size_of_val(&value[..]) as u32;
    checked(unsafe { RegSetKeyValueW(root, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), size) })
}

fn remove(root: HKEY, key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    match unsafe { RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        done => checked(done),
    }
}

fn checked(done: u32) -> io::Result<()> {
    if done == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(done as i32)) }
}
