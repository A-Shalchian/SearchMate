//! The programs that can open a file. Asking Windows for them takes a tenth of a second, its own window for this takes much longer.

use crate::dragdrop::data_object;
use crate::fileops::{ODD_NAME, misread};
use crate::icon::Rgba;
use crate::shell::{init_thread, thumbnail};
use std::io;
use std::path::Path;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    ASSOC_FILTER_NONE, ASSOCF_NONE, ASSOCSTR_EXECUTABLE, AssocQueryStringW, IAssocHandler, SHAssocEnumHandlers, SHLoadIndirectString,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

#[derive(Clone, Debug, PartialEq)]
pub struct Opener {
    pub name: String,
    /// The program's file, or its name when it comes from the Store.
    pub id: String,
    /// Opens this kind of file on a double click.
    pub is_default: bool,
    icon: String,
}

impl Opener {
    /// Some programs stay in the list of Windows after they are removed.
    fn is_gone(&self) -> bool {
        let icon = Path::new(&self.icon);
        icon.is_absolute() && !icon.exists() && !Path::new(&self.id).exists()
    }
}

/// The best ones first. Call it on a thread of its own.
pub fn list(path: &Path) -> Vec<Opener> {
    init_thread();
    let default = default_program(path);
    let mut found: Vec<Opener> = Vec::new();
    for (_, mut opener) in handlers(path) {
        opener.is_default = default.as_ref().is_some_and(|d| d.eq_ignore_ascii_case(&opener.id));
        if !opener.name.is_empty() && !opener.is_gone() && !found.iter().any(|f| f.id == opener.id && f.name == opener.name) {
            found.push(opener);
        }
    }
    found.sort_by_key(|f| !f.is_default);
    found
}

/// Opens the file with one of the programs of `list`. Call it on a thread of its own.
pub fn open(path: &Path, with: &Opener) -> io::Result<()> {
    if misread(path) {
        return Err(io::Error::other(ODD_NAME));
    }
    init_thread();
    let (handler, _) = handlers(path)
        .into_iter()
        .find(|(_, o)| o.id == with.id && title(&o.name) == title(&with.name))
        .ok_or_else(|| io::Error::other("The program is gone."))?;
    let file = data_object(&[path.to_path_buf()])?;
    Ok(unsafe { handler.Invoke(&file) }?)
}

pub fn icon(opener: &Opener) -> Option<Rgba> {
    init_thread();
    if !opener.icon.starts_with('@') {
        return thumbnail(&opener.icon, 32);
    }
    let mut file = [0u16; 1024];
    unsafe { SHLoadIndirectString(&HSTRING::from(&opener.icon), &mut file, None) }.ok()?;
    thumbnail(&until_zero(&file), 32)
}

fn kind(path: &Path) -> HSTRING {
    let mut kind = std::ffi::OsString::from(".");
    kind.push(path.extension().unwrap_or_default());
    HSTRING::from(kind)
}

fn default_program(path: &Path) -> Option<String> {
    let (mut exe, mut length) = ([0u16; 1024], 1024);
    unsafe { AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, &kind(path), PCWSTR::null(), Some(PWSTR(exe.as_mut_ptr())), &mut length) }.ok().ok()?;
    Some(until_zero(&exe))
}

fn handlers(path: &Path) -> Vec<(IAssocHandler, Opener)> {
    let mut found = Vec::new();
    unsafe {
        let Ok(all) = SHAssocEnumHandlers(&kind(path), ASSOC_FILTER_NONE) else { return found };
        loop {
            let mut next = [None];
            let _ = all.Next(&mut next, None);
            let [Some(handler)] = next else { return found };
            let (mut icon, mut index) = (PWSTR::null(), 0);
            let _ = handler.GetIconLocation(&mut icon, &mut index);
            let opener = Opener {
                name: title(&handler.GetUIName().map(|t| taken(t)).unwrap_or_default()).to_owned(),
                id: handler.GetName().map(|t| taken(t)).unwrap_or_default(),
                is_default: false,
                icon: taken(icon),
            };
            found.push((handler, opener));
        }
    }
}

/// Programs without a name of their own come with the name of their file.
fn title(name: &str) -> &str {
    name.strip_suffix(".exe").unwrap_or(name)
}

unsafe fn taken(raw: PWSTR) -> String {
    if raw.is_null() {
        return String::new();
    }
    unsafe {
        let text = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0 as _));
        text
    }
}

fn until_zero(text: &[u16]) -> String {
    String::from_utf16_lossy(text.split(|&c| c == 0).next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_knows_programs_for_a_file() {
        for name in ["note.txt", "picture.png", "no ending", "odd.qqqq"] {
            let started = std::time::Instant::now();
            let found = list(Path::new(name));
            let listed = started.elapsed();
            let icons = found.iter().filter(|o| icon(o).is_some()).count();
            println!("{name}: {} programs in {listed:?}, {icons} icons in {:?}, first {:?}", found.len(), started.elapsed() - listed, found.first());
            assert!(found.iter().all(|o| !o.name.is_empty() && !o.name.ends_with(".exe")));
            assert!(found.iter().filter(|o| o.is_default).count() <= 1 || found[0].is_default);
        }
        assert!(!list(Path::new("note.txt")).is_empty());
    }

    #[test]
    fn a_program_that_is_gone_is_said() {
        let gone = Opener { name: "Gone".into(), id: "C:\\gone.exe".into(), is_default: false, icon: String::new() };
        assert!(open(Path::new("C:\\note.txt"), &gone).is_err());
        assert!(!gone.is_gone(), "without an icon it can still be there");
        assert!(Opener { icon: "C:\\gone\\gone.exe".into(), ..gone.clone() }.is_gone());
        assert!(!Opener { icon: "@{Microsoft.Paint?ms-resource://Paint.png}".into(), ..gone }.is_gone());
    }
}
