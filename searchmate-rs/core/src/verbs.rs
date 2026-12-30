use crate::fileops::{ODD_NAME, misread};
use crate::shell::init_thread;
use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, IPersistFile};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    DWPOS_FILL, DesktopWallpaper, IDesktopWallpaper, IShellLinkW, OAIF_ALLOW_REGISTRATION, OAIF_EXEC,
    OPENASINFO, SHOP_FILEPATH, SHObjectProperties, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    SHOpenWithDialog, ShellExecuteExW, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Interface, PCWSTR, w};

fn right_file(path: &Path) -> io::Result<()> {
    if misread(path) { Err(io::Error::other(ODD_NAME)) } else { Ok(()) }
}

fn text(path: &Path) -> HSTRING {
    HSTRING::from(path.as_os_str())
}

/// Windows' own window with the details, sharing and security of a file. Returns at once.
pub fn properties(path: &Path, owner: isize) -> bool {
    !misread(path) && unsafe { SHObjectProperties(Some(HWND(owner as _)), SHOP_FILEPATH, &text(path), PCWSTR::null()).as_bool() }
}

/// Lets the user choose an app. Blocks until that window closes, so call it on a thread of its own.
pub fn open_with(path: &Path, owner: isize) -> io::Result<()> {
    right_file(path)?;
    init_thread();
    let path = text(path);
    let info = OPENASINFO { pcszFile: PCWSTR(path.as_ptr()), oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION, ..Default::default() };
    match unsafe { SHOpenWithDialog(Some(HWND(owner as _)), &info) } {
        Err(e) if !given_up(&e) => Err(e.into()),
        _ => Ok(()),
    }
}

/// Blocks while Windows asks for permission.
pub fn run_as_admin(path: &Path, owner: isize) -> io::Result<()> {
    right_file(path)?;
    init_thread();
    let folder = path.parent().map(text).unwrap_or_default();
    let started = unsafe { ShellExecuteW(Some(HWND(owner as _)), w!("runas"), &text(path), None, &folder, SW_SHOWNORMAL) };
    let e = windows::core::Error::from_thread();
    if started.0 as usize > 32 || given_up(&e) { Ok(()) } else { Err(e.into()) }
}

/// Blocks until the program is done. Fails when the user says no, or when the program does.
pub fn run_as_admin_and_wait(program: &Path, argument: &str, owner: isize) -> io::Result<()> {
    init_thread();
    let (file, argument) = (text(program), HSTRING::from(argument));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND(owner as _),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(argument.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            return Err(if given_up(&e) { io::Error::other("Windows needs your permission for it.") } else { e.into() });
        }
        let mut code = 1;
        WaitForSingleObject(info.hProcess, INFINITE);
        let done = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        done?;
        if code == 0 { Ok(()) } else { Err(io::Error::other("Windows did not allow the change.")) }
    }
}

fn given_up(e: &windows::core::Error) -> bool {
    const ERROR_CANCELLED: u32 = 1223;
    e.code() == windows::core::HRESULT::from_win32(ERROR_CANCELLED)
}

/// Makes a shortcut beside the file, with a name that is still free.
pub fn create_shortcut(path: &Path) -> io::Result<PathBuf> {
    right_file(path)?;
    init_thread();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let names = (1..).map(|n| if n == 1 { format!("{name} - Shortcut.lnk") } else { format!("{name} - Shortcut ({n}).lnk") });
    let link_path = names.map(|n| path.with_file_name(n)).find(|p| !crate::fileops::exists(p)).expect("the counter never runs out");
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL)?;
        link.SetPath(&text(path))?;
        if let Some(folder) = path.parent().filter(|_| path.is_file()) {
            link.SetWorkingDirectory(&text(folder))?;
        }
        link.cast::<IPersistFile>()?.Save(&text(&link_path), true)?;
    }
    Ok(link_path)
}

pub fn set_wallpaper(path: &Path) -> io::Result<()> {
    right_file(path)?;
    init_thread();
    unsafe {
        let desktop: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
        desktop.SetWallpaper(PCWSTR::null(), &text(path))?;
        desktop.SetPosition(DWPOS_FILL)?;
    }
    Ok(())
}

pub fn is_program(name: &str) -> bool {
    ends_with(name, &["exe", "bat", "cmd", "msi", "lnk"])
}

pub fn is_picture(name: &str) -> bool {
    ends_with(name, &["png", "jpg", "jpeg", "bmp", "gif", "webp", "heic", "tif", "tiff"])
}

fn ends_with(name: &str, list: &[&str]) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| list.contains(&ext.to_ascii_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_points_to_its_file() {
        use windows::Win32::System::Com::STGM_READ;
        let root = std::env::temp_dir().join(format!("searchmate-link-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("é note.txt");
        std::fs::write(&file, "x").unwrap();
        let first = create_shortcut(&file).unwrap();
        let second = create_shortcut(&file).unwrap();
        assert!(first.ends_with("é note.txt - Shortcut.lnk") && second.ends_with("é note.txt - Shortcut (2).lnk"));
        let mut target = [0u16; 260];
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL).unwrap();
            link.cast::<IPersistFile>().unwrap().Load(&text(&first), STGM_READ).unwrap();
            assert!(windows::Win32::UI::Shell::SHGetPathFromIDListW(link.GetIDList().unwrap(), &mut target).as_bool());
        }
        let end = target.iter().position(|&c| c == 0).unwrap();
        assert!(PathBuf::from(String::from_utf16_lossy(&target[..end])).ends_with("é note.txt"));
        assert!(is_program("Setup.EXE") && !is_program("exe") && is_picture("a.JPG"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
