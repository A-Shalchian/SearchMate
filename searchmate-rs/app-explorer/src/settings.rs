use std::path::PathBuf;

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Settings {
    pub view: i32,
    pub split: bool,
    pub sizes: bool,
    pub tabs: [Vec<PathBuf>; 2],
    pub active: [usize; 2],
    pub pins: Vec<PathBuf>,
    pub recent: Vec<PathBuf>,
}

fn file() -> Option<PathBuf> {
    if cfg!(test) { None } else { Some(searchmate_core::config::dir()?.join("explorer.txt")) }
}

impl Settings {
    pub fn load() -> Settings {
        file().and_then(|f| std::fs::read_to_string(f).ok()).map(|text| Settings::parse(&text)).unwrap_or_default()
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
                "sizes" => s.sizes = value == "true",
                "left" => s.tabs[0].push(value.into()),
                "right" => s.tabs[1].push(value.into()),
                "left-active" => s.active[0] = value.parse().unwrap_or(0),
                "right-active" => s.active[1] = value.parse().unwrap_or(0),
                "pin" => s.pins.push(value.into()),
                "recent" => s.recent.push(value.into()),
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
        for (key, paths) in [("left", &self.tabs[0]), ("right", &self.tabs[1]), ("pin", &self.pins), ("recent", &self.recent)] {
            for path in paths {
                out += &format!("{key}={}\n", path.display());
            }
        }
        out
    }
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
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        assert_eq!(Settings::parse("junk\nview=x\n"), Settings::default());
    }
}
