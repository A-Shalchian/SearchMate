use std::ffi::OsStr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::HSTRING;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn open(path: &str) {
    if path.starts_with(crate::apps::FOLDER) {
        return open_app(path);
    }
    let _ = open::that_detached(path);
}

fn open_app(path: &str) {
    let path = HSTRING::from(path);
    unsafe { ShellExecuteW(None, None, &path, None, None, SW_SHOWNORMAL) };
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

pub fn open_in_vscode(path: &str) {
    if let Some(code) = std::env::var_os("PATH").and_then(|folders| find(&folders, &["code.exe", "code.cmd"])) {
        let _ = Command::new(code).arg(path).creation_flags(CREATE_NO_WINDOW).spawn();
    }
}

/// Gives the full path of a program. By name alone, `cmd` would first take one from the current folder.
fn find(folders: &OsStr, names: &[&str]) -> Option<PathBuf> {
    let folders = std::env::split_paths(folders).filter(|f| f.is_absolute());
    folders.flat_map(|f| names.iter().map(move |n| f.join(n))).find(|p| p.is_file())
}

pub fn open_terminal(path: &str) {
    let p = Path::new(path);
    let dir = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
    let wt = Command::new("wt").arg("-d").arg(dir).spawn();
    if wt.is_err() {
        let _ = Command::new("cmd").args(["/C", "start", "cmd"]).current_dir(dir).creation_flags(CREATE_NO_WINDOW).spawn();
    }
}

pub fn copy_path(path: &str) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set_text(path.to_owned());
    }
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

    pub fn run(&self, path: &str) {
        match self {
            Action::Open => open(path),
            Action::Explorer => show(path),
            Action::VsCode => open_in_vscode(path),
            Action::Terminal => open_terminal(path),
            Action::Copy => copy_path(path),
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
}
