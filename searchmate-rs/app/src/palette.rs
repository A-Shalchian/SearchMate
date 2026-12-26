use crate::{App, PaletteItem, on_ui_thread, tab};
use searchmate_core::{places, score_name, system};
use slint::{ModelRc, SharedString, VecModel};
use std::path::PathBuf;

const MAX_SHOWN: usize = 40;

/// Title, keys, command name.
const COMMANDS: &[(&str, &str, &str)] = &[
    ("New folder", "Ctrl+Shift+N", "new-folder"),
    ("New file", "", "new-file"),
    ("New tab", "Ctrl+T", "new-tab"),
    ("New window", "Ctrl+N", "new-window"),
    ("Two panes", "Ctrl+D", "split"),
    ("Copy", "Ctrl+C", "copy"),
    ("Cut", "Ctrl+X", "cut"),
    ("Paste", "Ctrl+V", "paste"),
    ("Undo", "Ctrl+Z", "undo"),
    ("Rename", "F2", "rename"),
    ("Move to Recycle Bin", "Del", "recycle"),
    ("Duplicate", "", "duplicate"),
    ("Copy to folder", "", "copy-to"),
    ("Move to folder", "", "move-to"),
    ("Create shortcut", "", "shortcut"),
    ("Open with", "", "open-with"),
    ("Properties", "Alt+Enter", "properties"),
    ("Copy name", "", "copy-name"),
    ("Compress to ZIP", "", "zip"),
    ("Extract all into a new folder", "", "unzip"),
    ("Extract all here", "", "unzip-here"),
    ("Sort by latest added", "", "sort-added"),
    ("Preview", "Space", "preview"),
    ("Pin to sidebar", "", "pin"),
    ("Pin Recycle Bin to sidebar", "", "pin-bin"),
    ("Copy path", "Ctrl+Shift+C", "copy-path"),
    ("Open in Terminal", "Ctrl+`", "terminal"),
    ("Open in VS Code", "Ctrl+E", "vscode"),
    ("Show in Windows Explorer", "", "windows-explorer"),
    ("Select all", "Ctrl+A", "select-all"),
    ("Show folder sizes", "", "folder-sizes"),
    ("Show hidden files", "Ctrl+H", "hidden"),
    ("Search inside files", "text:", "search-inside"),
    ("Search the whole drive", "Ctrl+Shift+F", "scope"),
    ("Search my files", "", "scope-mine"),
    ("Disk space map", "", "map"),
    ("Find duplicate files", "", "duplicates"),
    ("Compare the two panes", "", "compare"),
    ("Remove color tag", "", "tag-0"),
    ("Tag red", "", "tag-1"),
    ("Tag orange", "", "tag-2"),
    ("Tag yellow", "", "tag-3"),
    ("Tag green", "", "tag-4"),
    ("Tag blue", "", "tag-5"),
    ("Tag purple", "", "tag-6"),
    ("Show red files", "tag:red", "tag-show-1"),
    ("Show orange files", "tag:orange", "tag-show-2"),
    ("Show yellow files", "tag:yellow", "tag-show-3"),
    ("Show green files", "tag:green", "tag-show-4"),
    ("Show blue files", "tag:blue", "tag-show-5"),
    ("Show purple files", "tag:purple", "tag-show-6"),
    ("Connect to a server (SFTP)", "sftp://", "server"),
    ("Settings", "Ctrl+,", "settings"),
    ("Refresh", "F5", "refresh"),
    ("Details view", "Ctrl+1", "view-0"),
    ("List view", "Ctrl+2", "view-1"),
    ("Tiles view", "Ctrl+3", "view-2"),
    ("Medium icons", "Ctrl+4", "view-3"),
    ("Large icons", "Ctrl+5", "view-4"),
    ("Extra large icons", "Ctrl+6", "view-5"),
    ("Use as main file explorer (Win+E)", "", "main-explorer"),
];

#[derive(Clone)]
pub enum Choice {
    Command(&'static str),
    Folder(PathBuf),
}

impl App {
    pub fn open_palette(&self) {
        self.pane().stop_rename();
        self.ui.set_palette_text(SharedString::new());
        self.ui.set_palette_open(true);
        self.palette_changed("");
        self.ui.invoke_focus_palette();
    }

    pub fn close_palette(&self) {
        self.palette.borrow_mut().clear();
        self.ui.set_palette_open(false);
        self.ui.set_palette_items(ModelRc::default());
        self.pane().ui.focus_list();
    }

    pub fn palette_changed(&self, text: &str) {
        let terms: Vec<String> = text.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let score = |name: &str| if terms.is_empty() { 1 } else { score_name(&name.to_lowercase(), &terms) };
        let main = system::is_main_explorer();
        let mut found: Vec<(u32, Choice, PaletteItem)> = Vec::new();
        for &(title, keys, command) in COMMANDS {
            let title = if command == "main-explorer" && main { "Stop being the main file explorer" } else { title };
            let points = score(title);
            if points > 0 {
                let item = PaletteItem { title: title.into(), detail: keys.into(), folder: false };
                found.push((points + 20, Choice::Command(command), item));
            }
        }
        if !terms.is_empty() {
            let here = self.pane().path();
            let inside = self.pane().listing.borrow().iter().filter(|i| i.is_dir).map(|i| here.join(&i.name)).collect::<Vec<_>>();
            let mut seen = std::collections::HashSet::new();
            let known = self.places.borrow().iter().cloned().chain(self.settings.borrow().recent.iter().filter(|p| !places::is_left_over(p)).cloned()).chain(inside).collect::<Vec<_>>();
            for path in known.into_iter().filter(|p| seen.insert(p.clone())) {
                let name = tab::title(&path);
                let points = score(&name);
                if points > 0 {
                    let item = PaletteItem { title: name.into(), detail: path.to_string_lossy().as_ref().into(), folder: true };
                    found.push((points, Choice::Folder(path), item));
                }
            }
            found.sort_by(|a, b| b.0.cmp(&a.0));
        }
        found.truncate(MAX_SHOWN);
        let (choices, items): (Vec<Choice>, Vec<PaletteItem>) = found.into_iter().map(|(_, c, i)| (c, i)).unzip();
        *self.palette.borrow_mut() = choices;
        self.ui.set_palette_items(ModelRc::new(VecModel::from(items)));
        self.ui.invoke_pick_palette(0);
    }

    pub fn move_in_palette(&self, by: i32) {
        let count = self.palette.borrow().len() as i32;
        if count > 0 {
            self.ui.invoke_pick_palette((self.ui.get_palette_selected() + by).rem_euclid(count));
        }
    }

    pub fn run_palette(&self, i: usize) {
        let choice = self.palette.borrow().get(i).cloned();
        self.close_palette();
        match choice {
            Some(Choice::Command(name)) => self.command(name),
            Some(Choice::Folder(path)) => self.pane().go(path),
            None => {}
        }
    }

    /// Newest first.
    pub fn remember_folder(&self, path: PathBuf) {
        const MAX_RECENT: usize = 60;
        let changed = self.change_settings(|s| {
            s.recent.retain(|p| *p != path);
            s.recent.insert(0, path.clone());
            s.recent.truncate(MAX_RECENT);
            !crate::remote::is_away(&path) && s.use_now(path)
        });
        if changed {
            self.load_places();
        }
    }

    pub fn toggle_main_explorer(&self) {
        let on = !system::is_main_explorer();
        std::thread::spawn(move || {
            let done = system::use_as_main_explorer(on);
            on_ui_thread(move |app| {
                app.note(match done {
                    Ok(()) if on => "Win+E and folders from other apps now open here. SearchMate starts with Windows to make this work.".to_owned(),
                    Ok(()) => "Win+E opens Windows Explorer again".to_owned(),
                    Err(e) => format!("Windows refused the change. {e}"),
                })
            });
        });
    }
}
