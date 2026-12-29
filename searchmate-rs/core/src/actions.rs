use crate::fileops::misread;
use std::ffi::OsStr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::HSTRING;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_CONSOLE: u32 = 0x10;

/// False when Windows would open another file.
pub fn open(path: &str) -> bool {
    if path.starts_with(crate::apps::FOLDER) {
        start(path, None);
        return true;
    }
    let file = Path::new(path);
    if misread(file) {
        return false;
    }
    if file.is_dir() {
        let _ = open::that_detached(path);
    } else {
        start(path, file.parent());
    }
    true
}

/// Scripts and older programs look for their other files in the folder they start in.
fn start(path: &str, folder: Option<&Path>) {
    let folder = HSTRING::from(folder.unwrap_or(Path::new("")));
    unsafe { ShellExecuteW(None, None, &HSTRING::from(path), None, &folder, SW_SHOWNORMAL) };
}

/// Our own explorer when it is installed, otherwise the one from Windows.
pub fn show(path: &str) {
    if crate::system::open_explorer(Some(Path::new(path))).is_err() {
        show_in_explorer(path);
    }
}

pub fn show_in_explorer(path: &str) {
    crate::handover::keep_next();
    let _ = Command::new("explorer").arg(format!("/select,{path}")).spawn();
}

/// False when Windows would open another file.
pub fn open_in_vscode(path: &str) -> bool {
    if misread(Path::new(path)) {
        return false;
    }
    if let Some(code) = std::env::var_os("PATH").and_then(|folders| find(&folders, &["code.exe", "code.cmd"])) {
        let _ = Command::new(code).arg(path).creation_flags(CREATE_NO_WINDOW).spawn();
    }
    true
}

/// Gives the full path of a program. By name alone, `cmd` would first take one from the current folder.
fn find(folders: &OsStr, names: &[&str]) -> Option<PathBuf> {
    let folders = std::env::split_paths(folders).filter(|f| f.is_absolute());
    folders.flat_map(|f| names.iter().map(move |n| f.join(n))).find(|p| p.is_file())
}

/// False when Windows would open another folder.
pub fn open_terminal(path: &str) -> bool {
    let p = Path::new(path);
    let dir = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
    if misread(dir) {
        return false;
    }
    // A plain semicolon starts a second command there.
    let wt = Command::new("wt").arg("-d").arg(dir.to_string_lossy().replace(';', "\\;")).spawn();
    if wt.is_err() {
        // The full path, so that a file called cmd in that folder is never run.
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let _ = Command::new(Path::new(&system).join("System32\\cmd.exe")).current_dir(dir).creation_flags(CREATE_NEW_CONSOLE).spawn();
    }
    true
}

pub fn copy_path(path: &str) {
    copy_text(path);
}

pub fn copy_text(text: &str) -> bool {
    arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text)).is_ok()
}

pub enum Action {
    Open,
    Explorer,
    VsCode,
    Terminal,
    Copy,
}

impl Action {
    pub fn from_mods(ctrl: bool, shift: bool, alt: bool) -> Action {
        match (ctrl, shift, alt) {
            (true, true, _) => Action::Terminal,
            (true, false, _) => Action::VsCode,
            (_, _, true) => Action::Explorer,
            _ => Action::Open,
        }
    }

    /// False when Windows can't do it with such a name.
    pub fn run(&self, path: &str) -> bool {
        match self {
            Action::Open => open(path),
            Action::Explorer => {
                show(path);
                true
            }
            Action::VsCode => open_in_vscode(path),
            Action::Terminal => open_terminal(path),
            Action::Copy => {
                copy_path(path);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_gets_the_exact_file_name() {
        let root = std::env::temp_dir().join(format!("sm-code-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("code.cmd"), "@echo %*> \"%~dp0got.txt\"\r\n").unwrap();
        let folders = std::env::join_paths([Path::new("."), Path::new(""), &root]).unwrap();
        let code = find(&folders, &["code.exe", "code.cmd"]).unwrap();
        assert_eq!(code, root.join("code.cmd"));
        assert_eq!(find(OsStr::new(".;src"), &["lib.rs", "Cargo.toml"]), None, "folders without a full path don't count");
        let file = "C:\\a b\\50%PATH% & calc ^x!.txt";
        assert!(Command::new(code).arg(file).status().unwrap().success());
        assert_eq!(std::fs::read_to_string(root.join("got.txt")).unwrap().trim(), format!("\"{file}\""));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_script_starts_in_its_own_folder() {
        crate::shell::init_thread();
        let root = std::env::temp_dir().join(format!("sm open {}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let script = "CreateObject(\"Scripting.FileSystemObject\").CreateTextFile(\"here.txt\").Close";
        std::fs::write(root.join("a.vbs"), script).unwrap();
        open(&root.join("a.vbs").to_string_lossy());
        let started = std::time::Instant::now();
        while !root.join("here.txt").exists() {
            assert!(started.elapsed().as_secs() < 10, "the script did not write next to itself");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // The script keeps its folder in use until it has ended.
        while std::fs::remove_dir_all(&root).is_err() {
            assert!(started.elapsed().as_secs() < 10, "the script did not end");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
