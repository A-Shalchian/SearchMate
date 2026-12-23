use crate::sftp::Entry;
use std::io;
use std::path::Path;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_RENAMEONCOLLISION, FOLDERID_ComputerFolder, FileOperation,
    IEnumShellItems, IFileOperation, IShellItem, IShellItem2, KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem,
    SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
};
use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_FLAGS};
use windows::core::{GUID, HSTRING, Interface, PWSTR, Result};

const PREFIX: &str = "phone:";
const FILE_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x41CF5AE0_F75A_4806_BD87_59C7D9248EB9), pid: 100 };
const SIZE: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC), pid: 12 };
const MODIFIED: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC), pid: 14 };
const SECONDS_1601_TO_1970: u64 = 11_644_473_600;

pub fn is_phone(path: &Path) -> bool {
    path.to_string_lossy().starts_with(PREFIX)
}

fn text(name: Result<PWSTR>) -> Option<String> {
    let name = name.ok()?;
    let out = unsafe { name.to_string() }.ok();
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as _)) };
    out
}

fn name(item: &IShellItem) -> Option<String> {
    let own = item.cast::<IShellItem2>().and_then(|i| unsafe { i.GetString(&FILE_NAME) });
    text(own).or_else(|| text(unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }))
}

fn has(item: &IShellItem, flag: SFGAO_FLAGS) -> bool {
    unsafe { item.GetAttributes(flag) }.is_ok_and(|a| a.contains(flag))
}

fn children(folder: &IShellItem) -> Result<Vec<IShellItem>> {
    let list: IEnumShellItems = unsafe { folder.BindToHandler(None, &BHID_EnumItems) }?;
    let mut out = Vec::new();
    loop {
        let mut next = [None];
        let mut got = 0;
        unsafe { list.Next(&mut next, Some(&mut got)) }?;
        match next[0].take() {
            Some(item) if got == 1 => out.push(item),
            _ => return Ok(out),
        }
    }
}

fn computer() -> Result<IShellItem> {
    unsafe { SHGetKnownFolderItem(&FOLDERID_ComputerFolder, KF_FLAG_DEFAULT, None) }
}

fn is_device(item: &IShellItem) -> bool {
    has(item, SFGAO_FOLDER)
        && !has(item, SFGAO_FILESYSTEM)
        && text(unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }).is_some_and(|p| p.contains("\\\\?\\usb"))
}

/// Phones and cameras that are plugged in.
pub fn devices() -> Vec<String> {
    let all = computer().and_then(|c| children(&c)).unwrap_or_default();
    all.iter().filter(|i| is_device(i)).filter_map(name).collect()
}

fn walk(mut at: IShellItem, parts: &[&str]) -> io::Result<IShellItem> {
    for part in parts {
        let found = children(&at).map_err(io::Error::other)?.into_iter().find(|c| name(c).is_some_and(|n| n == *part));
        at = found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{part} isn't there. Is the phone unlocked?")))?;
    }
    Ok(at)
}

fn item(path: &Path) -> io::Result<IShellItem> {
    let text = path.to_string_lossy().replace('\\', "/");
    let parts: Vec<&str> = text.trim_start_matches(PREFIX).split('/').filter(|p| !p.is_empty()).collect();
    let Some((device, inner)) = parts.split_first() else { return Err(io::ErrorKind::NotFound.into()) };
    let all = computer().and_then(|c| children(&c)).map_err(io::Error::other)?;
    let device = all.into_iter().find(|i| is_device(i) && name(i).is_some_and(|n| n == *device));
    walk(device.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "The phone is not connected"))?, inner)
}

fn entries(folder: &IShellItem) -> io::Result<Vec<Entry>> {
    let one = |item: IShellItem| {
        let details = item.cast::<IShellItem2>().ok()?;
        let modified = unsafe { details.GetFileTime(&MODIFIED) }.map_or(0, |t| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64);
        Some(Entry {
            name: name(&item)?,
            is_dir: has(&item, SFGAO_FOLDER) && !is_zip(&item),
            is_link: false,
            size: unsafe { details.GetUInt64(&SIZE) }.unwrap_or(0),
            modified: (modified / 10_000_000).saturating_sub(SECONDS_1601_TO_1970),
        })
    };
    Ok(children(folder).map_err(io::Error::other)?.into_iter().filter_map(one).collect())
}

fn is_zip(item: &IShellItem) -> bool {
    name(item).is_some_and(|n| n.to_lowercase().ends_with(".zip"))
}

/// Needs COM on this thread.
pub fn list(path: &Path) -> io::Result<Vec<Entry>> {
    entries(&item(path)?)
}

fn real(path: &Path) -> io::Result<IShellItem> {
    if is_phone(path) {
        return item(path);
    }
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }.map_err(io::Error::other)
}

/// Copies between a phone and this computer. Windows shows its own progress window, and a second
/// file with the same name gets a new name.
pub fn copy(sources: &[std::path::PathBuf], dest: &Path, owner: isize) -> io::Result<()> {
    let sources: Vec<IShellItem> = sources.iter().map(|p| real(p)).collect::<io::Result<_>>()?;
    copy_items(&sources, &real(dest)?, owner).map_err(io::Error::other)
}

fn copy_items(sources: &[IShellItem], dest: &IShellItem, owner: isize) -> Result<()> {
    unsafe {
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(FOF_NOCONFIRMATION | FOF_NOCONFIRMMKDIR | FOF_RENAMEONCOLLISION)?;
        if owner != 0 {
            work.SetOwnerWindow(windows::Win32::Foundation::HWND(owner as _))?;
        }
        for source in sources {
            work.CopyItem(source, dest, None, None)?;
        }
        work.PerformOperations()?;
        if work.GetAnyOperationsAborted()?.as_bool() {
            return Err(windows::core::Error::new(windows::Win32::Foundation::E_ABORT, "The copy was stopped"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No phone here, so this walks a normal folder through the same Windows calls.
    #[test]
    fn walks_lists_and_copies() {
        crate::shell::init_thread();
        let dir = std::env::temp_dir().join(format!("sm-phone-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("DCIM").join("Camera")).unwrap();
        std::fs::create_dir_all(dir.join("to")).unwrap();
        std::fs::write(dir.join("DCIM").join("Camera").join("a.jpg"), "photo").unwrap();
        let root = real(&dir).unwrap();
        let camera = walk(root.clone(), &["DCIM", "Camera"]).unwrap();
        let found = entries(&camera).unwrap();
        assert_eq!((found[0].name.as_str(), found[0].is_dir, found[0].size), ("a.jpg", false, 5));
        assert!(found[0].modified > 1_600_000_000);
        assert!(entries(&walk(root.clone(), &["DCIM"]).unwrap()).unwrap()[0].is_dir);
        assert!(walk(root.clone(), &["nope"]).is_err());
        let photo = children(&camera).unwrap();
        let to = walk(root, &["to"]).unwrap();
        copy_items(&photo, &to, 0).unwrap();
        copy_items(&photo, &to, 0).unwrap();
        assert_eq!(std::fs::read_dir(dir.join("to")).unwrap().count(), 2, "the second copy gets its own name");
        std::fs::remove_dir_all(dir).unwrap();
        let _ = devices();
    }
}
