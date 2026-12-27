use crate::pane::Pane;
use crate::{App, on_ui_thread};
use searchmate_core::git::{self, Mark};
use searchmate_core::{config, tags::Tags};
use std::collections::HashMap;
use std::path::PathBuf;

pub const COLORS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];

fn file() -> Option<PathBuf> {
    if cfg!(test) { None } else { Some(config::dir()?.join("tags.txt")) }
}

/// Nothing when the file can't be read.
fn saved_tags() -> Option<Tags> {
    let text = file().map_or(Ok(None), |f| config::read_text(&f)).ok()?;
    Some(Tags::parse(&text.unwrap_or_default()))
}

pub fn load_tags() -> Tags {
    saved_tags().unwrap_or_default()
}

pub fn color_number(name: &str) -> Option<u8> {
    COLORS.iter().position(|c| *c == name).map(|i| i as u8 + 1)
}

impl App {
    /// Reads the file again first, because another window may have added tags.
    fn change_tags(&self, change: impl FnOnce(&mut Tags) -> bool) {
        let _saving = config::Saving::start();
        if file().is_some() {
            let Some(saved) = saved_tags() else { return self.note("Can't read the color tags now, so nothing was changed. Try again.") };
            *self.tags.borrow_mut() = saved;
        }
        if !change(&mut self.tags.borrow_mut()) {
            return;
        }
        if let Some(file) = file() {
            let new = file.with_extension("new");
            let _ = file.parent().map(std::fs::create_dir_all);
            let saved = std::fs::write(&new, self.tags.borrow().to_text()).and_then(|()| std::fs::rename(new, file));
            if saved.is_err() {
                self.note("Can't save the color tags");
            }
        }
        for pane in &self.panes {
            pane.rows.redraw();
        }
    }

    pub fn reload_tags(&self) {
        let Some(new) = saved_tags() else { return };
        if file().is_some() && *self.tags.borrow() != new {
            *self.tags.borrow_mut() = new;
            self.panes.iter().for_each(|p| p.rows.redraw());
        }
    }

    pub fn tag_selected(&self, color: u8) {
        let paths = self.pane().selected_paths();
        if paths.iter().any(|p| crate::remote::is_away(p)) {
            return self.note("Color tags work only on this computer's files");
        }
        self.change_tags(|tags| {
            paths.into_iter().for_each(|p| tags.set(p, color));
            true
        });
    }

    pub fn tags_follow(&self, pairs: &[(PathBuf, PathBuf)]) {
        if !self.tags.borrow().is_empty() {
            self.change_tags(|tags| tags.moved(pairs));
        }
    }

    pub fn show_tagged(&self, color: u8) {
        self.pane().query_changed(&format!("tag:{}", COLORS[color as usize - 1]));
        self.pane().update_chrome();
    }
}

impl Pane {
    /// Asks git in the background, one question at a time.
    pub fn read_git(&self) {
        if self.git_busy.replace(true) {
            return self.git_again.set(true);
        }
        let (path, side) = (self.path(), self.side);
        std::thread::spawn(move || {
            let state = if crate::remote::is_away(&path) { None } else { git::state(&path) }.unwrap_or_default();
            on_ui_thread(move |app| {
                let pane = &app.panes[side];
                pane.git_busy.set(false);
                if pane.git_again.replace(false) || pane.tabs.borrow().is_empty() || pane.path() != path {
                    if pane.visible() && !app.asleep.get() && !pane.tabs.borrow().is_empty() {
                        pane.read_git();
                    }
                    return;
                }
                let number = |m: Mark| match m {
                    Mark::New => 1,
                    Mark::Changed => 2,
                    Mark::Conflict => 3,
                };
                *pane.branch.borrow_mut() = state.branch;
                pane.rows.set_marks(state.marks.into_iter().map(|(name, m)| (name, number(m))).collect::<HashMap<String, i32>>());
                if pane.is_active() {
                    pane.ui.win.set_branch(pane.branch.borrow().as_str().into());
                }
            });
        });
    }
}
