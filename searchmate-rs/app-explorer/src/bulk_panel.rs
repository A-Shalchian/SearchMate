use crate::files::Job;
use crate::{App, Change};
use searchmate_core::bulk::{Rule, new_names, problem};
use slint::{ModelRc, SharedString, VecModel};
use std::path::PathBuf;

impl App {
    pub fn open_bulk(&self) {
        let pane = self.pane();
        let items = pane.rows.items();
        let picked: Vec<(PathBuf, bool)> =
            pane.rows.selected().into_iter().filter_map(|i| Some((pane.rows.path(i)?, items[i].is_dir))).collect();
        self.ui.set_bulk_count(picked.len() as i32);
        *self.bulk.borrow_mut() = picked;
        self.ui.set_bulk_find(SharedString::new());
        self.ui.set_bulk_with(SharedString::new());
        self.ui.set_bulk_base(SharedString::new());
        self.ui.set_bulk_start("1".into());
        self.ui.set_bulk_open(true);
        self.bulk_changed();
        self.ui.invoke_focus_bulk();
    }

    fn bulk_pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        let picked = self.bulk.borrow();
        let items: Vec<(String, bool)> = picked.iter().map(|(p, is_dir)| (crate::tab::title(p), *is_dir)).collect();
        let base = self.ui.get_bulk_base().trim().to_owned();
        let rule = if !self.ui.get_bulk_numbered() {
            Rule::Replace { find: self.ui.get_bulk_find().into(), with: self.ui.get_bulk_with().into() }
        } else if base.is_empty() {
            Rule::Replace { find: String::new(), with: String::new() }
        } else {
            Rule::Number { base, start: self.ui.get_bulk_start().trim().parse().unwrap_or(1) }
        };
        let names = new_names(&items, &rule);
        picked.iter().zip(names).map(|((path, _), name)| (path.clone(), path.with_file_name(name))).collect()
    }

    pub fn bulk_changed(&self) {
        let pairs = self.bulk_pairs();
        let title = |p: &PathBuf| SharedString::from(crate::tab::title(p));
        let shown: Vec<Change> = pairs.iter().map(|(from, to)| Change { from: title(from), to: title(to) }).collect();
        self.ui.set_bulk_changes(ModelRc::new(VecModel::from(shown)));
        let changed: Vec<(PathBuf, PathBuf)> = pairs.into_iter().filter(|(from, to)| from != to).collect();
        self.ui.set_bulk_problem(problem(&changed).unwrap_or_default().into());
    }

    pub fn close_bulk(&self) {
        self.bulk.borrow_mut().clear();
        self.ui.set_bulk_open(false);
        self.pane().ui.focus_list();
    }

    pub fn apply_bulk(&self) {
        self.bulk_changed();
        if !self.ui.get_bulk_open() || !self.ui.get_bulk_problem().is_empty() {
            return;
        }
        let pairs: Vec<(PathBuf, PathBuf)> = self.bulk_pairs().into_iter().filter(|(from, to)| from != to).collect();
        self.close_bulk();
        if !pairs.is_empty() {
            self.start(Job::Rename { pairs, back: false });
        }
    }
}
