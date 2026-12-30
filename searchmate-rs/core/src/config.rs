use crate::shell::wide;
use serde_json::{Map, Value, json};
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

pub const DEFAULT_HOTKEY: &str = "Control+Space";
pub const POSITIONS: [&str; 7] = ["top-left", "top", "top-right", "center", "bottom-left", "bottom", "bottom-right"];
pub const TEXT_SIZES: [u32; 4] = [90, 100, 115, 130];
const MAX_RECENT: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

/// The names in the settings file. The first one is the usual gray.
pub const COLORS: [&str; 6] = ["gray", "black", "blue", "purple", "green", "rose"];

pub const SPACE_PREVIEW: &str = "spacePreview";
pub const SNAP: &str = "screenshots";
pub const SNAP_KEYS: &str = "screenshotKeys";
pub const TASKS: &str = "tasks";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Glass {
    Off,
    All,
    /// Clear tabs and address bar, solid below.
    Top,
}

/// Lives in the same file, under the same names, as the settings of SearchMate 1.4 and older.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub paths: Vec<PathBuf>,
    pub excludes: Vec<String>,
    pub hotkey: String,
    pub position: String,
    pub theme: Theme,
    /// In percent.
    pub text: u32,
    pub glass: Glass,
    /// A place in `COLORS`.
    pub color: usize,
    pub only_folders: bool,
    pub remember: bool,
    /// Whether the search bar shows what is in the selected file.
    pub preview: bool,
    /// Whether Space shows the selected file on the desktop and in Windows Explorer.
    pub space_preview: bool,
    /// Whether `snap_keys` takes a screenshot.
    pub snap: bool,
    pub snap_keys: String,
    /// Whether the search bar and the tray menu offer the task manager.
    pub tasks: bool,
    /// Newest first.
    pub recent: Vec<String>,
    /// The newest version the user was already told about.
    pub update_shown: String,
    /// Starting with Windows was only turned on because the main file explorer needs it.
    pub startup_for_explorer: bool,
}

impl Default for Config {
    fn default() -> Config {
        parse("{}")
    }
}

/// Where settings live. SEARCHMATE_CONFIG points it somewhere else for testing.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("SEARCHMATE_CONFIG").map(PathBuf::from).or_else(|| Some(dirs::config_dir()?.join(crate::NAME)))
}

/// Nothing when the file does not exist. Fails when it can't be read, so that nobody saves over it.
/// Text that is not UTF-8 is first copied to a file with "-damaged" in its name.
pub fn read_text(file: &Path) -> std::io::Result<Option<String>> {
    let mut tries = 5;
    let data = loop {
        match std::fs::read(file) {
            Ok(data) => break data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if tries == 0 => return Err(e),
            Err(_) => {
                // Backup programs and virus scanners hold a file only for a moment.
                tries -= 1;
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    };
    match String::from_utf8(data) {
        // Some editors put an invisible mark at the start of the file.
        Ok(text) => Ok(Some(text.trim_start_matches('\u{feff}').to_owned())),
        Err(e) => {
            std::fs::copy(file, damaged(file))?;
            Ok(Some(String::from_utf8_lossy(e.as_bytes()).into_owned()))
        }
    }
}

fn damaged(file: &Path) -> PathBuf {
    let part = |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
    file.with_file_name(format!("{}-damaged.{}", part(file.file_stem()), part(file.extension())))
}

/// Held while a settings file is read, changed and saved, so that two programs can't undo each other's changes.
pub struct Saving(HANDLE);

impl Saving {
    pub fn start() -> Saving {
        const LONGEST_MS: u32 = 3000;
        unsafe {
            let mutex = CreateMutexW(null(), 0, wide(&format!("Local\\{}", crate::single::name("SearchMate.Saving"))).as_ptr());
            WaitForSingleObject(mutex, LONGEST_MS);
            Saving(mutex)
        }
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub fn load() -> Config {
    try_load().unwrap_or_default()
}

/// Fails with `InvalidData` when there is a mistake in the file.
pub fn try_load() -> io::Result<Config> {
    let text = dir().map_or(Ok(None), |dir| read_text(&dir.join("config.json")))?;
    let Some(text) = text else { return Ok(Config::default()) };
    serde_json::from_str::<Map<String, Value>>(&text).map_err(mistake)?;
    Ok(parse(&text))
}

/// serde calls an empty or cut off file something else.
fn mistake(e: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

/// Nobody changed a setting or finished the first screen yet.
pub fn is_new() -> bool {
    dir().is_some_and(|dir| dir.join("config.json").try_exists().is_ok_and(|exists| !exists))
}

/// Changes one setting and leaves the rest of the file alone.
pub fn set(key: &str, value: Value) -> std::io::Result<()> {
    change(key, |_| Some(value))
}

/// The same for things the app saves by itself. It leaves a file with a mistake in it to the user.
pub fn note(key: &str, value: Value) -> io::Result<()> {
    change_in(&folder()?, key, false, |_| Some(value))
}

fn folder() -> io::Result<PathBuf> {
    dir().ok_or_else(|| io::Error::other("There is no settings folder"))
}

/// Makes the new value out of what is in the file now, and changes nothing when that can't be read.
pub fn change(key: &str, make: impl FnOnce(Config) -> Option<Value>) -> std::io::Result<()> {
    change_in(&folder()?, key, true, make)
}

fn change_in(folder: &Path, key: &str, may_replace: bool, make: impl FnOnce(Config) -> Option<Value>) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let _saving = Saving::start();
    let file = folder.join("config.json");
    let text = read_text(&file)?;
    let Some(value) = make(parse(text.as_deref().unwrap_or_default())) else { return Ok(()) };
    let mut all = match text.map(|text| serde_json::from_str::<Map<String, Value>>(&text)) {
        Some(Ok(all)) => all,
        Some(Err(e)) if !may_replace => return Err(mistake(e)),
        Some(Err(_)) => {
            std::fs::copy(&file, damaged(&file))?;
            Map::new()
        }
        None => Map::new(),
    };
    all.insert(key.to_owned(), value);
    let new = file.with_extension("new");
    std::fs::write(&new, serde_json::to_string_pretty(&all)?)?;
    std::fs::rename(new, file)
}

pub fn remember_search(text: &str) {
    let text = text.trim();
    let Ok(folder) = folder() else { return };
    let _ = change_in(&folder, "recentSearches", false, |now| {
        let skip = !now.remember || text.chars().count() < 2 || now.recent.first().is_some_and(|r| r == text);
        (!skip).then(|| json!(with_recent(now.recent, text)))
    });
}

fn with_recent(mut recent: Vec<String>, text: &str) -> Vec<String> {
    recent.retain(|r| !r.eq_ignore_ascii_case(text));
    recent.insert(0, text.to_owned());
    recent.truncate(MAX_RECENT);
    recent
}

fn parse(text: &str) -> Config {
    const OLD_TEXT_SIZE: u64 = 16;
    let all = serde_json::from_str::<Value>(text).unwrap_or_default();
    let list = |key: &str| -> Vec<String> {
        all[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
    };
    let percent = all["textSize"].as_u64().or_else(|| Some(all["fontSize"].as_u64()? * 100 / OLD_TEXT_SIZE)).unwrap_or(100) as i64;
    Config {
        paths: list("searchPaths").into_iter().map(PathBuf::from).collect(),
        excludes: list("excludePatterns"),
        hotkey: all["hotkey"].as_str().unwrap_or(DEFAULT_HOTKEY).to_owned(),
        position: all["position"].as_str().filter(|p| POSITIONS.contains(p)).unwrap_or("center").to_owned(),
        theme: match all["theme"].as_str() {
            Some("light") => Theme::Light,
            Some("dark") => Theme::Dark,
            _ => Theme::System,
        },
        text: TEXT_SIZES.into_iter().min_by_key(|&size| (size as i64 - percent).abs()).unwrap_or(100),
        glass: match &all["glass"] {
            Value::Bool(false) => Glass::Off,
            Value::String(s) if s == "top" => Glass::Top,
            _ => Glass::All,
        },
        color: COLORS.iter().position(|c| all["color"].as_str() == Some(c)).unwrap_or(0),
        startup_for_explorer: all["startupForExplorer"].as_bool().unwrap_or(false),
        only_folders: all["onlyFolders"].as_bool().unwrap_or(false),
        remember: all["rememberSearches"].as_bool().unwrap_or(true),
        preview: all["preview"].as_bool().unwrap_or(false),
        space_preview: all[SPACE_PREVIEW].as_bool().unwrap_or(false),
        snap: all[SNAP].as_bool().unwrap_or(false),
        snap_keys: all[SNAP_KEYS].as_str().unwrap_or("F9").to_owned(),
        tasks: all[TASKS].as_bool().unwrap_or(true),
        recent: list("recentSearches"),
        update_shown: all["updateShown"].as_str().unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_that_take_a_key_start_switched_off() {
        let c = parse("{}");
        assert!(!c.snap && !c.space_preview && c.tasks);
        let c = parse(r#"{"screenshots":true,"tasks":false}"#);
        assert!(c.snap && !c.tasks);
    }

    #[test]
    fn settings_from_version_1_are_understood() {
        let c = parse(r#"{"searchPaths":["C:\\a",1],"theme":"dark","fontSize":17,"position":"top","hotkey":"Alt+Space"}"#);
        assert_eq!((c.paths, c.theme, c.text), (vec!["C:\\a".into()], Theme::Dark, 100));
        assert_eq!((&c.position[..], &c.hotkey[..], c.glass, c.remember), ("top", "Alt+Space", Glass::All, true));
        let c = parse(r#"{"glass":"top","color":"blue"}"#);
        assert_eq!((c.glass, COLORS[c.color], parse(r#"{"glass":false}"#).glass), (Glass::Top, "blue", Glass::Off));
        let c = parse("broken");
        assert_eq!((c.theme, c.text, &c.position[..], &c.hotkey[..]), (Theme::System, 100, "center", DEFAULT_HOTKEY));
        assert_eq!(with_recent(vec!["a b".into(), "x".into()], "X"), ["X", "a b"]);
    }

    #[test]
    fn changes_at_the_same_moment_are_all_kept() {
        let dir = std::env::temp_dir().join(format!("sm-config-both-{}", std::process::id()));
        std::thread::scope(|s| {
            for thread in 0..4 {
                let dir = &dir;
                s.spawn(move || (0..25).for_each(|i| change_in(dir, &format!("{thread}-{i}"), true, |_| Some(json!(i))).unwrap()));
            }
        });
        let all: Map<String, Value> = serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
        assert_eq!(all.len(), 100);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_that_cannot_be_read_are_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("sm-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, backup) = (dir.join("config.json"), dir.join("config-damaged.json"));
        change_in(&dir, "theme", true, |_| Some(json!("dark"))).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(4).open(&file).unwrap();
        assert!(change_in(&dir, "color", true, |_| Some(json!("blue"))).is_err());
        assert!(change_in(&dir, "excludePatterns", true, |_| panic!("nothing is known here")).is_err());
        drop(held);
        change_in(&dir, "color", true, |_| Some(json!("blue"))).unwrap();
        let now = parse(&read_text(&file).unwrap().unwrap());
        assert_eq!((now.theme, COLORS[now.color], backup.exists()), (Theme::Dark, "blue", false));

        let old: Vec<u8> = "\u{feff}{\"theme\":\"dark\"}".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(&file, &old).unwrap();
        change_in(&dir, "color", true, |_| Some(json!("rose"))).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), old);
        assert_eq!(read_text(&dir.join("none")).unwrap(), None);

        std::fs::write(&file, "\u{feff}{\"theme\":\"light\"}").unwrap();
        assert_eq!(parse(&read_text(&file).unwrap().unwrap()).theme, Theme::Light);

        for typo in ["", "{\"theme\":", "{\"theme\":\"dark\",}"] {
            std::fs::write(&file, typo).unwrap();
            let refused = change_in(&dir, "recentSearches", false, |_| Some(json!(["x"]))).unwrap_err();
            assert_eq!((refused.kind(), &std::fs::read_to_string(&file).unwrap()[..]), (io::ErrorKind::InvalidData, typo));
        }
        change_in(&dir, "color", true, |_| Some(json!("rose"))).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "{\"theme\":\"dark\",}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
