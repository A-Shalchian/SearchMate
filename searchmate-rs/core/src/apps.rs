use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use crate::config::Config;
use crate::system;
use std::path::{Path, PathBuf};

/// In front of an app's id, this is a path that Windows can open and draw an icon for.
pub const FOLDER: &str = "shell:AppsFolder\\";

#[derive(Clone, Debug, PartialEq)]
pub struct AppEntry {
    pub name: String,
    pub path: String,
}

/// The small programs of SearchMate that are switched on. They have no entry in the start menu.
pub fn own(config: &Config) -> Vec<AppEntry> {
    let tools = [("SearchMate Screenshot", system::SNAP, config.snap), ("SearchMate Tasks", system::TASKS, config.tasks)];
    let on = tools.into_iter().filter(|t| t.2);
    on.filter_map(|(name, file, _)| Some(AppEntry { name: name.into(), path: tool(file)?.to_string_lossy().into_owned() })).collect()
}

fn tool(file: &str) -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name(file)).filter(|exe| exe.is_file())
}

/// Such a path can only be opened, not shown in a folder or edited.
pub fn is_app_path(path: &str) -> bool {
    path.starts_with(FOLDER) || [system::SNAP, system::TASKS].into_iter().any(|file| tool(file).is_some_and(|exe| exe == Path::new(path)))
}

/// Every app in the start menu, from the Store or not. Takes a moment, so call it on a thread of its own.
pub fn list() -> Vec<AppEntry> {
    crate::shell::init_thread();
    let mut apps = read().unwrap_or_default();
    apps.retain(|app| is_app(app));
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps.dedup_by(|a, b| a.name == b.name);
    apps
}

fn read() -> windows::core::Result<Vec<AppEntry>> {
    let mut apps = Vec::new();
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let all: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            let _ = all.Next(&mut next, None);
            let [Some(item)] = next else { break };
            if let (Some(name), Some(id)) = (text(&item, SIGDN_NORMALDISPLAY), text(&item, SIGDN_PARENTRELATIVEPARSING)) {
                apps.push(AppEntry { name, path: format!("{FOLDER}{id}") });
            }
        }
    }
    Ok(apps)
}

unsafe fn text(item: &IShellItem, form: SIGDN) -> Option<String> {
    unsafe {
        let raw = item.GetDisplayName(form).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as _));
        text
    }
}

/// The start menu also has web links, manuals and uninstallers.
fn is_app(app: &AppEntry) -> bool {
    let (name, id) = (app.name.to_lowercase(), app.path.to_lowercase());
    let extra = [".url", ".html", ".htm", ".chm", ".txt", ".pdf", ".rtf"].iter().any(|end| id.ends_with(end));
    !extra && !id.contains("://") && !name.contains("uninstall")
}

/// The apps that fit best, best first. An app only counts when a word in its name starts with the query
/// or its first letters spell it, so that files are not pushed down by chance matches.
pub fn find<'a>(apps: &'a [AppEntry], query: &str, max: usize) -> Vec<&'a AppEntry> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u8, usize, &AppEntry)> =
        apps.iter().filter_map(|app| Some((rank(&app.name.to_lowercase(), &query)?, app.name.len(), app))).collect();
    found.sort_by_key(|f| (f.0, f.1));
    found.into_iter().take(max).map(|f| f.2).collect()
}

fn rank(name: &str, query: &str) -> Option<u8> {
    let words = || name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name.match_indices(query).any(|(at, _)| !name[..at].ends_with(char::is_alphanumeric)) {
        Some(2)
    } else {
        let first: String = words().filter_map(|w| w.chars().next()).collect();
        (query.chars().count() > 1 && first.starts_with(query)).then_some(3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_are_found_by_word_and_first_letters() {
        let app = |name: &str| AppEntry { name: name.into(), path: format!("{name}.exe") };
        let apps = ["Visual Studio Code", "Spotify", "Paint", "Codec Pack", "Éditeur"].map(app);
        let names = |query: &str| find(&apps, query, 3).into_iter().map(|a| a.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names("spot"), ["Spotify"]);
        assert_eq!(names("code"), ["Codec Pack", "Visual Studio Code"]);
        assert_eq!(names("vsc"), ["Visual Studio Code"]);
        assert_eq!(names("éd"), ["Éditeur"]);
        assert!(names("otify").is_empty() && names(" ").is_empty());
        assert!(!is_app(&app("Uninstall Spotify")));
        assert!(!is_app(&AppEntry { name: "Help".into(), path: "C:\\a\\help.URL".into() }));
    }

    #[test]
    fn own_tools_are_offered_only_when_they_are_on() {
        let files = [system::SNAP, system::TASKS].map(|f| std::env::current_exe().unwrap().with_file_name(f));
        for file in &files {
            std::fs::write(file, "").unwrap();
        }
        let names = |snap, tasks| own(&Config { snap, tasks, ..Config::default() }).into_iter().map(|a| a.name).collect::<Vec<_>>();
        assert_eq!(names(true, true), ["SearchMate Screenshot", "SearchMate Tasks"]);
        assert_eq!(names(false, true), ["SearchMate Tasks"]);
        assert!(names(false, false).is_empty());
        assert!(is_app_path(&files[0].to_string_lossy()) && !is_app_path("C:/elsewhere/SearchMateSnap.exe"));
        for file in files {
            std::fs::remove_file(file).unwrap();
        }
        assert!(names(true, true).is_empty(), "a missing program is not offered");
    }

    #[test]
    fn this_computer_has_apps() {
        let started = std::time::Instant::now();
        let apps = list();
        println!("{} apps in {:?}", apps.len(), started.elapsed());
        assert!(!apps.is_empty());
        assert!(crate::shell::thumbnail(&apps[0].path, 32).is_some(), "{:?} has no icon", apps[0]);
    }
}
