use std::os::windows::process::CommandExt;
use std::path::Path;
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

pub fn open_bin() {
    let _ = Command::new("explorer").arg("shell:RecycleBinFolder").spawn();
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
    // Without the quotes, `cmd` would run what follows an `&` in a file name.
    let _ = Command::new("cmd").raw_arg(format!("/D /C code \"{path}\"")).creation_flags(CREATE_NO_WINDOW).spawn();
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
