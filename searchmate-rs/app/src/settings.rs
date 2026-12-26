use crate::listing::SortBy;
use searchmate_core::places::is_bin;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_SORTS: usize = 200;

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Settings {
    pub view: i32,
    pub split: bool,
    pub sizes: bool,
    pub tabs: [Vec<PathBuf>; 2],
    pub active: [usize; 2],
    pub pins: Vec<PathBuf>,
    pub recent: Vec<PathBuf>,
    /// Files and folders in the Recent group, newest first.
    pub used: Vec<PathBuf>,
    /// Sidebar folders that open another place than the one Windows has for them.
    pub moved: Vec<(String, PathBuf)>,
    /// The user took the Recycle Bin off the sidebar.
    pub no_bin: bool,
    /// Sidebar groups that are folded up.
    pub folded: Vec<String>,
    /// Folders with an order of their own, the last changed one at the end.
    pub sorts: Vec<(PathBuf, (SortBy, bool))>,
    /// The file could not be read at the start, so the tabs in it are not known.
    pub unread: bool,
}

fn usual_sort(folder: &Path) -> (SortBy, bool) {
    static DOWNLOADS: OnceLock<Option<PathBuf>> = OnceLock::new();
    let newest_first = is_bin(folder) || DOWNLOADS.get_or_init(dirs::download_dir).as_deref() == Some(folder);
    if newest_first { (SortBy::Added, false) } else { (SortBy::Name, true) }
}

fn file() -> Option<PathBuf> {
    if cfg!(test) { None } else { Some(searchmate_core::config::dir()?.join("explorer.txt")) }
}

impl Settings {
    pub fn load() -> Settings {
        match Settings::saved() {
            Ok(saved) => saved.unwrap_or_default(),
            Err(_) => Settings { unread: true, ..Settings::default() },
        }
    }

    fn saved() -> std::io::Result<Option<Settings>> {
        let text = file().map_or(Ok(None), |f| searchmate_core::config::read_text(&f))?;
        Ok(text.map(|text| Settings::parse(&text)))
    }

    /// Takes over what other windows saved. Only the tabs belong to one window, the one with `keep_tabs`.
    /// False when the file can't be read, and then saving would lose what is in it.
    pub fn catch_up(&mut self, keep_tabs: bool) -> bool {
        let saved = Settings::saved();
        let known = saved.is_ok();
        if let Ok(Some(saved)) = saved {
            self.take(saved, keep_tabs);
        }
        known
    }

    fn take(&mut self, saved: Settings, keep_tabs: bool) {
        let old = std::mem::replace(self, saved);
        if keep_tabs {
            (self.split, self.tabs, self.active) = (old.split, old.tabs, old.active);
        }
    }

    /// Says whether the list is different now.
    pub fn use_now(&mut self, path: PathBuf) -> bool {
        const MOST: usize = 30;
        let old = self.used.clone();
        // Folders that were only on the way to this one are not worth a place in the list.
        self.used.retain(|p| !path.starts_with(p));
        self.used.insert(0, path);
        self.used.truncate(MOST);
        self.used != old
    }

    pub fn sort(&self, folder: &Path) -> (SortBy, bool) {
        self.sorts.iter().find(|(path, _)| path == folder).map_or_else(|| usual_sort(folder), |(_, sort)| *sort)
    }

    pub fn set_sort(&mut self, folder: PathBuf, sort: (SortBy, bool)) {
        self.sorts.retain(|(path, _)| *path != folder);
        if sort != usual_sort(&folder) {
            self.sorts.push((folder, sort));
        }
        let extra = self.sorts.len().saturating_sub(MAX_SORTS);
        self.sorts.drain(..extra);
    }

    /// Written to a second file first, so a crash can't leave half a settings file.
    pub fn save(&self) {
        let Some(file) = file() else { return };
        let new = file.with_extension("new");
        let _ = file.parent().map(std::fs::create_dir_all);
        if std::fs::write(&new, self.to_text()).is_ok() {
            let _ = std::fs::rename(new, file);
        }
    }

    fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            match key {
                "view" => s.view = value.parse().unwrap_or(0),
                "split" => s.split = value == "true",
                "no-bin" => s.no_bin = value == "true",
                "sizes" => s.sizes = value == "true",
                "left" => s.tabs[0].push(value.into()),
                "right" => s.tabs[1].push(value.into()),
                "left-active" => s.active[0] = value.parse().unwrap_or(0),
                "right-active" => s.active[1] = value.parse().unwrap_or(0),
                "pin" => s.pins.push(value.into()),
                "recent" => s.recent.push(value.into()),
                "sort" => s.sorts.extend(parse_sort(value)),
                "used" => s.used.push(value.into()),
                "place" => s.moved.extend(value.split_once(',').map(|(name, path)| (name.to_owned(), path.into()))),
                "folded" => s.folded.push(value.into()),
                _ => {}
            }
        }
        s
    }

    fn to_text(&self) -> String {
        let mut out = format!(
            "view={}\nsplit={}\nsizes={}\nleft-active={}\nright-active={}\n",
            self.view, self.split, self.sizes, self.active[0], self.active[1]
        );
        for (key, paths) in [("left", &self.tabs[0]), ("right", &self.tabs[1]), ("pin", &self.pins), ("recent", &self.recent), ("used", &self.used)] {
            for path in paths {
                out += &format!("{key}={}\n", path.display());
            }
        }
        if self.no_bin {
            out += "no-bin=true\n";
        }
        for (folder, (by, ascending)) in &self.sorts {
            out += &format!("sort={},{ascending},{}\n", *by as usize, folder.display());
        }
        for (name, path) in &self.moved {
            out += &format!("place={name},{}\n", path.display());
        }
        for group in &self.folded {
            out += &format!("folded={group}\n");
        }
        out
    }
}

fn parse_sort(text: &str) -> Option<(PathBuf, (SortBy, bool))> {
    let mut parts = text.splitn(3, ',');
    let by = *SortBy::ALL.get(parts.next()?.parse::<usize>().ok()?)?;
    let ascending = parts.next()? == "true";
    Some((parts.next()?.into(), (by, ascending)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let s = Settings {
            view: 3,
            split: true,
            sizes: true,
            tabs: [vec!["C:\\a=b".into(), "D:\\".into()], vec!["C:\\\u{fc}".into()]],
            active: [1, 0],
            pins: vec!["C:\\pin".into()],
            recent: vec!["C:\\seen".into()],
            used: vec!["C:\\seen\\file.txt".into()],
            moved: vec![("Documents".into(), "D:\\a,b".into())],
            no_bin: true,
            folded: vec!["Drives".into()],
            sorts: vec![("C:\\a,b".into(), (SortBy::Added, false))],
            unread: false,
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(Settings::parse("junk\nview=x\n"), Settings::default());
    }

    #[test]
    fn a_window_keeps_only_its_tabs_when_another_one_saved() {
        let mine = Settings { tabs: [vec!["C:\\mine".into()], vec![]], split: true, ..Default::default() };
        let saved = Settings { pins: vec!["C:\\new pin".into()], tabs: [vec!["C:\\theirs".into()], vec![]], ..Default::default() };
        let mut first = mine.clone();
        first.take(saved.clone(), true);
        assert_eq!((first.pins, first.tabs, first.split), (saved.pins.clone(), mine.tabs.clone(), true));
        let mut other = mine;
        other.take(saved.clone(), false);
        assert_eq!(other, saved);
    }

    #[test]
    fn recent_leaves_out_folders_on_the_way() {
        let mut s = Settings::default();
        for path in ["C:\\", "C:\\a", "D:\\x", "C:\\a\\b.txt"] {
            assert!(s.use_now(path.into()));
        }
        assert_eq!(s.used, [PathBuf::from("C:\\a\\b.txt"), "D:\\x".into()]);
        assert!(!s.use_now("C:\\a\\b.txt".into()));
    }

    #[test]
    fn each_folder_keeps_its_own_order() {
        let mut s = Settings::default();
        let downloads = dirs::download_dir().unwrap();
        assert_eq!(s.sort(&downloads), (SortBy::Added, false));
        s.set_sort("C:\\a".into(), (SortBy::Size, false));
        assert_eq!(s.sort(Path::new("C:\\a")), (SortBy::Size, false));
        assert_eq!(s.sort(Path::new("C:\\b")), (SortBy::Name, true));
        s.set_sort("C:\\a".into(), (SortBy::Name, true));
        assert!(s.sorts.is_empty());
    }
}
