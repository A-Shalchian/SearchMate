use crate::config;
use crate::inbox::{self, Ask};
use std::io;
use std::path::{Path, PathBuf};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};
use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SetCurrentProcessExplicitAppUserModelID};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

const MISSING: &str = "A part of SearchMate is missing. Install it again.";
/// Starts the file explorer instead of the search bar.
pub const EXPLORER_ARG: &str = "--explorer";
pub const SETTINGS_ARG: &str = "--settings";
/// The settings that matter on the first day.
pub const WELCOME_ARG: &str = "--welcome";
/// Shows one file in a window of its own.
pub const VIEW_ARG: &str = "--view";
/// The same, but a window that is already open for this shows the new file.
pub const PEEK_ARG: &str = "--peek";
const PHOTO_CLASS: &str = "SearchMate.Photo";
const PDF_CLASS: &str = "SearchMate.Pdf";
const REGISTERED: &str = "Software\\RegisteredApplications";
const ABILITIES: &str = "Software\\SearchMate\\Capabilities";
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
/// Where Windows keeps what was turned off in its own settings or in Task Manager. The first number is odd then.
const TURNED_OFF: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const OWN: &str = "Software\\SearchMate";
const KEYS: &str = "Keys";
const ALL_MONITORS: &str = "ScreenshotAllMonitors";
const NAME: &str = "SearchMate";
const CLASSES: &str = "Software\\Classes";
/// The command Windows runs for Win+E. New Windows 11 versions skip it, see `win_e`.
const WIN_E: &str = "CLSID\\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
/// The setting behind `Config::startup_for_explorer`.
const FOR_EXPLORER: &str = "startupForExplorer";
const VERB: &str = "SearchMate";
const BEFORE: &str = "BeforeSearchMate";

fn text(e: windows_registry::Result<()>) -> io::Result<()> {
    e.map_err(|e| io::Error::other(e.message()))
}

pub fn starts_with_windows() -> bool {
    let turned_off = CURRENT_USER.open(TURNED_OFF).and_then(|k| k.get_value(NAME)).is_ok_and(|v| v.first().is_some_and(|n| n & 1 == 1));
    !turned_off && CURRENT_USER.open(RUN).and_then(|k| k.get_string(NAME)).is_ok()
}

/// What the user picks here also stays when the main explorer is turned off.
pub fn start_with_windows(exe: &Path, on: bool) -> io::Result<()> {
    if config::load().startup_for_explorer {
        config::set(FOR_EXPLORER, false.into())?;
    }
    set_startup(exe, on)
}

fn set_startup(exe: &Path, on: bool) -> io::Result<()> {
    text((|| {
        let key = CURRENT_USER.create(RUN)?;
        if on {
            if let Ok(turned_off) = CURRENT_USER.options().write().open(TURNED_OFF) {
                let _ = turned_off.remove_value(NAME);
            }
            key.set_string(NAME, format!("\"{}\" --hidden", exe.display()))
        } else if key.get_string(NAME).is_ok() {
            key.remove_value(NAME)
        } else {
            Ok(())
        }
    })())
}

pub fn is_main_explorer() -> bool {
    CURRENT_USER.open(CLASSES).is_ok_and(|c| is_main(&c))
}

/// Win+E and folders opened from other apps go to `exe`. Turning it off puts back what was there.
pub fn set_main_explorer(exe: &Path, on: bool) -> io::Result<()> {
    text((|| {
        let classes = CURRENT_USER.create(CLASSES)?;
        if on { turn_on(&classes, exe) } else { turn_off(&classes) }
    })())?;
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
    crate::win_e::setting_changed();
    Ok(())
}

/// Win+E needs the search app running on new Windows versions, so turning this on also starts it with Windows.
/// Turning it off undoes that.
pub fn use_as_main_explorer(on: bool) -> io::Result<()> {
    let exe = program().ok_or_else(|| io::Error::other(MISSING))?;
    set_main_explorer(&exe, on)?;
    if !on && config::load().startup_for_explorer {
        start_with_windows(&exe, false)?;
    }
    if on {
        if !starts_with_windows() {
            config::set(FOR_EXPLORER, true.into())?;
        }
        set_startup(&exe, true)?;
        std::process::Command::new(exe).arg("--hidden").spawn()?;
    }
    Ok(())
}

fn is_main(classes: &Key) -> bool {
    let verb = |class: &str| classes.open(format!("{class}\\shell")).and_then(|k| k.get_string(""));
    classes.open(format!("{WIN_E}\\shell\\opennewwindow\\command")).and_then(|k| k.get_string("")).is_ok()
        && verb("Directory").is_ok_and(|v| v == VERB)
}

fn turn_on(classes: &Key, exe: &Path) -> windows_registry::Result<()> {
    let win_e = classes.create(format!("{WIN_E}\\shell\\opennewwindow\\command"))?;
    win_e.set_string("", open_command(exe))?;
    win_e.set_string("DelegateExecute", "")?;
    for class in ["Directory", "Drive"] {
        let shell = classes.create(format!("{class}\\shell"))?;
        let before = shell.get_string("").unwrap_or_default();
        if before != VERB {
            shell.set_string(BEFORE, before)?;
        }
        let verb = shell.create(VERB)?;
        verb.set_string("", "Open in SearchMate Explorer")?;
        verb.set_string("Icon", format!("{},-{}", exe.display(), crate::glass::EXPLORER_ICON))?;
        verb.create("command")?.set_string("", format!("{} \"%1\"", open_command(exe)))?;
        shell.set_string("", VERB)?;
    }
    Ok(())
}

fn turn_off(classes: &Key) -> windows_registry::Result<()> {
    if classes.open(WIN_E).is_ok() {
        classes.remove_tree(WIN_E)?;
    }
    for class in ["Directory", "Drive"] {
        let Ok(shell) = classes.create(format!("{class}\\shell")) else { continue };
        if shell.get_string("").is_ok_and(|v| v == VERB) {
            match shell.get_string(BEFORE) {
                Ok(before) if !before.is_empty() => shell.set_string("", before)?,
                _ => shell.remove_value("")?,
            }
        }
        if shell.get_string(BEFORE).is_ok() {
            shell.remove_value(BEFORE)?;
        }
        if shell.open(VERB).is_ok() {
            shell.remove_tree(VERB)?;
        }
    }
    Ok(())
}

/// Opens a folder, or shows a file, in our explorer. A window that is already open gets a new tab.
/// Gives the process that has the window.
pub fn open_explorer(path: Option<&Path>) -> io::Result<u32> {
    if let Some(process) = inbox::send(inbox::EXPLORER, &Ask::from_path(path)) {
        return Ok(process);
    }
    let exe = program().ok_or_else(|| io::Error::other(MISSING))?;
    let process = std::process::Command::new(exe).arg(EXPLORER_ARG).args(path).spawn()?.id();
    unsafe { AllowSetForegroundWindow(process) };
    Ok(process)
}

pub fn program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.with_file_name("SearchMate.exe");
    exe.is_file().then_some(exe)
}

pub fn open_settings() -> io::Result<()> {
    open_window(SETTINGS_ARG)
}

pub fn open_welcome() -> io::Result<()> {
    open_window(WELCOME_ARG)
}

fn open_window(arg: &str) -> io::Result<()> {
    let process = std::process::Command::new(std::env::current_exe()?).arg(arg).spawn()?.id();
    unsafe { AllowSetForegroundWindow(process) };
    Ok(())
}

/// Opens the search bar of the copy that is already running, or starts one.
pub fn open_search() -> io::Result<()> {
    let process = std::process::Command::new(std::env::current_exe()?).spawn()?.id();
    unsafe { AllowSetForegroundWindow(process) };
    Ok(())
}

/// The small programs next to SearchMate.exe.
pub const SNAP: &str = "SearchMateSnap.exe";
pub const TASKS: &str = "SearchMateTasks.exe";

pub fn open_tool(name: &str) -> io::Result<()> {
    let process = std::process::Command::new(std::env::current_exe()?.with_file_name(name)).spawn()?.id();
    unsafe { AllowSetForegroundWindow(process) };
    Ok(())
}

/// Whether Windows opens our task manager from the taskbar and with Ctrl+Shift+Esc.
pub fn replaces_task_manager() -> bool {
    const KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe";
    let command = LOCAL_MACHINE.open(KEY).and_then(|k| k.get_string("Debugger"));
    command.is_ok_and(|c| c.to_lowercase().contains(&TASKS.to_lowercase()))
}

/// Notes which keys open the search bar. It can be others than in the settings, when another app has those.
pub fn note_working_keys(keys: &str) {
    let _ = CURRENT_USER.create(OWN).and_then(|k| k.set_string(KEYS, keys));
}

pub fn working_keys() -> Option<String> {
    CURRENT_USER.open(OWN).and_then(|k| k.get_string(KEYS)).ok()
}

/// Whether Ctrl+A in a screenshot takes all monitors. The screenshot program reads it from there too.
pub fn screenshot_all_monitors() -> bool {
    CURRENT_USER.open(OWN).and_then(|k| k.get_u32(ALL_MONITORS)).is_ok_and(|on| on != 0)
}

pub fn set_screenshot_all_monitors(on: bool) -> io::Result<()> {
    text(CURRENT_USER.create(OWN).and_then(|k| k.set_u32(ALL_MONITORS, on as u32)))
}

/// Windows asks the user for permission first, so this waits for the answer.
pub fn replace_task_manager(on: bool, owner: isize) -> io::Result<()> {
    if replaces_task_manager() == on {
        return Ok(());
    }
    let exe = std::env::current_exe()?.with_file_name(TASKS);
    if !exe.is_file() {
        return Err(io::Error::other(MISSING));
    }
    if on {
        text(CURRENT_USER.create(OWN).and_then(|k| k.set_string("Tasks", exe.to_string_lossy())))?;
    }
    crate::verbs::run_as_admin_and_wait(&exe, if on { "--replace-windows" } else { "--give-back-windows" }, owner)?;
    if replaces_task_manager() == on { Ok(()) } else { Err(io::Error::other("Windows did not allow the change.")) }
}

/// Shows a file in a window of its own.
pub fn open_view(path: &Path) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg(VIEW_ARG).arg(path).spawn();
    }
}

pub fn peek(path: &Path) -> io::Result<()> {
    if inbox::send(inbox::VIEWER, &Ask::from_path(Some(path))).is_some() {
        return Ok(());
    }
    let process = std::process::Command::new(std::env::current_exe()?).arg(PEEK_ARG).arg(path).spawn()?.id();
    unsafe { AllowSetForegroundWindow(process) };
    Ok(())
}

pub fn is_offered_for_photos() -> bool {
    CURRENT_USER.open(REGISTERED).and_then(|k| k.get_string(NAME)).is_ok()
}

/// Older versions were offered for photos only, and an update does not turn the switch on again.
pub fn refresh_offer() {
    let has_pdf = CURRENT_USER.open(ABILITIES).and_then(|k| k.open("FileAssociations")).and_then(|k| k.get_string(".pdf")).is_ok();
    if is_offered_for_photos() && !has_pdf {
        if let Some(exe) = program() {
            let _ = offer_for_photos(&exe, true);
        }
    }
}

/// Puts SearchMate in the list where Windows lets the user choose what opens photos and PDFs. Only the user can make that choice.
pub fn offer_for_photos(exe: &Path, on: bool) -> io::Result<()> {
    text((|| {
        let classes = CURRENT_USER.create(CLASSES)?;
        if on {
            for (class, name) in [(PHOTO_CLASS, "Photo"), (PDF_CLASS, "PDF")] {
                let class = classes.create(class)?;
                class.set_string("", name)?;
                class.create("shell\\open\\command")?.set_string("", format!("\"{}\" {VIEW_ARG} \"%1\"", exe.display()))?;
            }
            let abilities = CURRENT_USER.create(ABILITIES)?;
            abilities.set_string("ApplicationName", NAME)?;
            abilities.set_string("ApplicationDescription", "Fast file search, file explorer, photo viewer and PDF viewer")?;
            let kinds = abilities.create("FileAssociations")?;
            for kind in crate::photo::KINDS {
                kinds.set_string(format!(".{kind}"), PHOTO_CLASS)?;
            }
            kinds.set_string(".pdf", PDF_CLASS)?;
            return CURRENT_USER.create(REGISTERED)?.set_string(NAME, ABILITIES);
        }
        if is_offered_for_photos() {
            CURRENT_USER.create(REGISTERED)?.remove_value(NAME)?;
        }
        if CURRENT_USER.open(ABILITIES).is_ok() {
            CURRENT_USER.remove_tree(ABILITIES)?;
        }
        for class in [PHOTO_CLASS, PDF_CLASS] {
            if classes.open(class).is_ok() {
                classes.remove_tree(class)?;
            }
        }
        Ok(())
    })())?;
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
    Ok(())
}

/// Older versions had the file explorer in a program of its own, so what Windows starts may be out of date.
pub fn refresh_main_explorer() {
    let old = || {
        let command = CURRENT_USER.open(format!("{CLASSES}\\{WIN_E}\\shell\\opennewwindow\\command"))?.get_string("")?;
        windows_registry::Result::Ok(command)
    };
    if let (true, Some(exe), Ok(old)) = (is_main_explorer(), program(), old())
        && old != open_command(&exe)
    {
        let _ = set_main_explorer(&exe, true);
    }
}

fn open_command(exe: &Path) -> String {
    format!("\"{}\" {EXPLORER_ARG}", exe.display())
}

/// Windows then gives the file explorer its own taskbar button, apart from the search bar.
pub fn own_taskbar_button() {
    unsafe { SetCurrentProcessExplicitAppUserModelID(crate::shell::wide("com.searchmate.explorer").as_ptr()) };
}

/// Windows passes a drive as "C:\", and the backslash turns the closing quote into part of the text.
pub fn path_from_arg(arg: &str) -> PathBuf {
    let arg = arg.trim_matches('"');
    if arg.len() == 2 && arg.ends_with(':') { format!("{arg}\\").into() } else { arg.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_explorer_can_be_turned_on_and_off() {
        let root = format!("Software\\SearchMateTest{}", std::process::id());
        let classes = CURRENT_USER.create(&root).unwrap();
        classes.create("Directory\\shell").unwrap().set_string("", "other").unwrap();
        let exe = Path::new("C:\\a b\\x.exe");
        turn_on(&classes, exe).unwrap();
        turn_on(&classes, exe).unwrap();
        assert!(is_main(&classes));
        assert_eq!(classes.open("Drive\\shell\\SearchMate\\command").unwrap().get_string("").unwrap(), "\"C:\\a b\\x.exe\" --explorer \"%1\"");
        turn_off(&classes).unwrap();
        turn_off(&classes).unwrap();
        assert!(!is_main(&classes));
        assert_eq!(classes.open("Directory\\shell").unwrap().get_string("").unwrap(), "other");
        assert!(classes.open("Drive\\shell").unwrap().get_string("").is_err());
        assert!(classes.open(WIN_E).is_err());
        CURRENT_USER.remove_tree(&root).unwrap();
    }

    #[test]
    fn drive_arguments() {
        assert_eq!(path_from_arg("C:\""), Path::new("C:\\"));
        assert_eq!(path_from_arg("C:\\a b"), Path::new("C:\\a b"));
    }
}
