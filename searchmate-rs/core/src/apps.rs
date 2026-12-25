use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};

/// In front of an app's id, this is a path that Windows can open and draw an icon for.
pub const FOLDER: &str = "shell:AppsFolder\\";

#[derive(Clone, Debug, PartialEq)]
pub struct AppEntry {
    pub name: String,
    pub id: String,
}

impl AppEntry {
    pub fn path(&self) -> String {
        format!("{FOLDER}{}", self.id)
    }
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
                apps.push(AppEntry { name, id });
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
    let (name, id) = (app.name.to_lowercase(), app.id.to_lowercase());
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
        let app = |name: &str| AppEntry { name: name.into(), id: format!("{name}.exe") };
        let apps = ["Visual Studio Code", "Spotify", "Paint", "Codec Pack", "Éditeur"].map(app);
        let names = |query: &str| find(&apps, query, 3).into_iter().map(|a| a.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names("spot"), ["Spotify"]);
        assert_eq!(names("code"), ["Codec Pack", "Visual Studio Code"]);
        assert_eq!(names("vsc"), ["Visual Studio Code"]);
        assert_eq!(names("éd"), ["Éditeur"]);
        assert!(names("otify").is_empty() && names(" ").is_empty());
        assert!(!is_app(&app("Uninstall Spotify")));
        assert!(!is_app(&AppEntry { name: "Help".into(), id: "C:\\a\\help.URL".into() }));
    }

    #[test]
    fn this_computer_has_apps() {
        let started = std::time::Instant::now();
        let apps = list();
        println!("{} apps in {:?}", apps.len(), started.elapsed());
        assert!(!apps.is_empty());
        assert!(crate::shell::thumbnail(&apps[0].path(), 32).is_some(), "{:?} has no icon", apps[0]);
    }
}
