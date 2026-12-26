use crate::files::Job;
use crate::{App, ReportRow, count, on_ui_thread, with_app};
use searchmate_core::compare::{self, Kind};
use searchmate_core::dupes::{self, Group, Work};
use searchmate_core::fileops::Mode;
use searchmate_core::shell;
use slint::{Model, ModelRc, Timer, VecModel};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

const TICK: Duration = Duration::from_millis(200);
const MAX_GROUPS: usize = 2000;

#[derive(Default, Clone, Copy, PartialEq)]
enum What {
    #[default]
    Duplicates,
    Folders,
}

struct Line {
    path: PathBuf,
    group: usize,
    kind: Option<Kind>,
}

/// The window that lists duplicate files or the differences between two folders.
#[derive(Default)]
pub struct Report {
    what: Cell<What>,
    lines: RefCell<Vec<Line>>,
    rows: RefCell<Rc<VecModel<ReportRow>>>,
    sides: RefCell<[PathBuf; 2]>,
    sizes: RefCell<Vec<u64>>,
    work: RefCell<Option<Arc<Work>>>,
}

fn header(title: String) -> ReportRow {
    ReportRow { title: title.into(), header: true, ..Default::default() }
}

impl App {
    fn begin_report(&self, what: What, title: String) -> Arc<Work> {
        self.close_report();
        let work = Arc::new(Work::default());
        *self.report.work.borrow_mut() = Some(work.clone());
        self.report.what.set(what);
        self.ui.set_report_open(true);
        self.ui.set_report_duplicates(what == What::Duplicates);
        self.ui.set_report_title(title.into());
        self.ui.set_report_info("Looking\u{2026}".into());
        self.ui.set_report_ready(false);
        work
    }

    pub fn close_report(&self) {
        if let Some(work) = self.report.work.borrow_mut().take() {
            work.cancel.store(true, Relaxed);
        }
        self.report.lines.borrow_mut().clear();
        *self.report.rows.borrow_mut() = Rc::default();
        self.ui.set_report_rows(ModelRc::default());
        if self.ui.get_report_open() {
            self.ui.set_report_open(false);
            self.pane().ui.focus_list();
        }
    }

    fn show_report(&self, lines: Vec<Line>, rows: Vec<ReportRow>) {
        let rows = Rc::new(VecModel::from(rows));
        *self.report.lines.borrow_mut() = lines;
        *self.report.rows.borrow_mut() = rows.clone();
        self.ui.set_report_rows(rows.into());
        self.count_picked();
    }

    pub fn find_duplicates(&self) {
        let path = self.pane().path();
        if crate::remote::is_away(&path) {
            return self.note("This works only on this computer's drives");
        }
        let work = self.begin_report(What::Duplicates, format!("Duplicate files in {}", path.display()));
        self.show_checked(work.clone());
        std::thread::spawn(move || {
            let groups = dupes::find(&path, 1, &work);
            on_ui_thread(move |app| {
                if !work.cancel.swap(true, Relaxed) {
                    app.show_duplicates(&path, groups);
                }
            });
        });
    }

    fn show_checked(&self, work: Arc<Work>) {
        if !work.cancel.load(Relaxed) {
            self.ui.set_report_info(format!("Looking, {} compared", count(work.checked.load(Relaxed) as usize, "file")).into());
            Timer::single_shot(TICK, move || with_app(|app| app.show_checked(work)));
        }
    }

    fn show_duplicates(&self, base: &Path, mut groups: Vec<Group>) {
        groups.truncate(MAX_GROUPS);
        let (mut lines, mut rows) = (Vec::new(), Vec::new());
        for (g, group) in groups.iter().enumerate() {
            let size = shell::format_size(group.size);
            rows.push(header(format!("{} files, {size} each", group.files.len())));
            lines.push(Line { path: PathBuf::new(), group: g, kind: None });
            for file in &group.files {
                rows.push(ReportRow {
                    title: crate::tab::title(file).into(),
                    detail: file.parent().map(|p| inside(p, base)).unwrap_or_default().into(),
                    can_pick: true,
                    ..Default::default()
                });
                lines.push(Line { path: file.clone(), group: g, kind: None });
            }
        }
        *self.report.sizes.borrow_mut() = groups.iter().map(|g| g.size).collect();
        self.show_report(lines, rows);
    }

    pub fn compare_panes(&self) {
        if !self.ui.get_split() {
            return self.note("Open two panes first with Ctrl+D, then compare the two folders");
        }
        let sides = [self.panes[0].path(), self.panes[1].path()];
        if sides[0] == sides[1] || sides.iter().any(|s| crate::remote::is_away(s)) {
            return self.note("Open a different folder from this computer in each pane");
        }
        let work = self.begin_report(What::Folders, format!("{}  and  {}", sides[0].display(), sides[1].display()));
        *self.report.sides.borrow_mut() = sides.clone();
        std::thread::spawn(move || {
            let found = compare::folders(&sides[0], &sides[1], &work.cancel);
            on_ui_thread(move |app| {
                if work.cancel.swap(true, Relaxed) {
                    return;
                }
                match found {
                    Ok(found) => app.show_differences(found),
                    Err(e) => app.ui.set_report_info(format!("Can't read one of the folders. {e}").into()),
                }
            });
        });
    }

    fn show_differences(&self, found: Vec<compare::Difference>) {
        let parts = [
            ("Only in the left folder", Kind::OnlyLeft),
            ("Only in the right folder", Kind::OnlyRight),
            ("Newer on the left", Kind::NewerLeft),
            ("Newer on the right", Kind::NewerRight),
            ("Different, with the same date", Kind::Different),
            ("Can't be read, so not compared", Kind::Unread),
        ];
        let (mut lines, mut rows) = (Vec::new(), Vec::new());
        for (g, (title, kind)) in parts.into_iter().enumerate() {
            let some: Vec<_> = found.iter().filter(|d| d.kind == kind).collect();
            if some.is_empty() {
                continue;
            }
            rows.push(header(format!("{title}, {}", count(some.len(), "item"))));
            lines.push(Line { path: PathBuf::new(), group: g, kind: None });
            for d in some {
                let missing = matches!(kind, Kind::OnlyLeft | Kind::OnlyRight);
                rows.push(ReportRow {
                    title: d.path.to_string_lossy().as_ref().into(),
                    detail: if d.is_dir { "Folder" } else { "" }.into(),
                    can_pick: missing,
                    picked: missing,
                    ..Default::default()
                });
                lines.push(Line { path: d.path.clone(), group: g, kind: Some(kind) });
            }
        }
        self.show_report(lines, rows);
    }

    pub fn pick_report(&self, i: usize) {
        let rows = self.report.rows.borrow().clone();
        if let Some(mut row) = rows.row_data(i).filter(|r| r.can_pick) {
            row.picked = !row.picked;
            rows.set_row_data(i, row);
            self.count_picked();
        }
    }

    /// Marks every copy except the first one in each group.
    pub fn keep_one(&self) {
        let rows = self.report.rows.borrow().clone();
        let mut first = false;
        for i in 0..rows.row_count() {
            let Some(mut row) = rows.row_data(i) else { continue };
            if row.header {
                first = true;
                continue;
            }
            if row.picked == first {
                row.picked = !first;
                rows.set_row_data(i, row);
            }
            first = false;
        }
        self.count_picked();
    }

    fn picked_lines(&self) -> Vec<usize> {
        self.report.rows.borrow().iter().enumerate().filter(|(_, r)| r.picked).map(|(i, _)| i).collect()
    }

    fn count_picked(&self) {
        let (picked, lines) = (self.picked_lines(), self.report.lines.borrow());
        let info = if lines.is_empty() {
            self.ui.set_report_ready(false);
            if self.report.what.get() == What::Duplicates { "No duplicates here" } else { "The folders are the same" }.to_owned()
        } else if self.report.what.get() == What::Duplicates {
            let sizes = self.report.sizes.borrow();
            let whole = self.group_without_a_copy(&picked).is_some();
            self.ui.set_report_ready(!picked.is_empty() && !whole);
            let freed: u64 = picked.iter().map(|&i| sizes[lines[i].group]).sum();
            if whole {
                "Leave at least one file unmarked in each group".to_owned()
            } else {
                format!("{}, {} marked, frees {}", count(sizes.len(), "group"), count(picked.len(), "file"), shell::format_size(freed))
            }
        } else {
            self.ui.set_report_ready(!picked.is_empty());
            format!("{} marked. Files that exist on both sides are never replaced.", count(picked.len(), "missing item"))
        };
        self.ui.set_report_info(info.into());
    }

    fn group_without_a_copy(&self, picked: &[usize]) -> Option<usize> {
        let lines = self.report.lines.borrow();
        let picked: std::collections::HashSet<usize> = picked.iter().copied().collect();
        let mut kept = vec![false; self.report.sizes.borrow().len()];
        for (i, line) in lines.iter().enumerate().filter(|(_, l)| !l.path.as_os_str().is_empty()) {
            kept[line.group] |= !picked.contains(&i);
        }
        kept.iter().position(|k| !k)
    }

    pub fn apply_report(&self) {
        let picked = self.picked_lines();
        if picked.is_empty() || !self.ui.get_report_ready() {
            return;
        }
        match self.report.what.get() {
            What::Duplicates => self.recycle_duplicates(picked),
            What::Folders => self.copy_missing(picked),
        }
    }

    fn recycle_duplicates(&self, picked: Vec<usize>) {
        if self.group_without_a_copy(&picked).is_some() {
            return;
        }
        let (mut remove, mut keep) = (Vec::new(), std::collections::HashMap::new());
        for (i, line) in self.report.lines.borrow().iter().enumerate().filter(|(_, l)| !l.path.as_os_str().is_empty()) {
            if picked.binary_search(&i).is_ok() { remove.push((line.group, line.path.clone())) } else { drop(keep.insert(line.group, line.path.clone())) }
        }
        self.ui.set_report_ready(false);
        self.ui.set_report_info("Checking the files once more\u{2026}".into());
        std::thread::spawn(move || {
            // Something may have changed since the list was made, so each file is compared with the one that stays.
            let same: Vec<PathBuf> =
                remove.into_iter().filter(|(g, file)| keep.get(g).is_some_and(|k| dupes::same(k, file))).map(|(_, file)| file).collect();
            on_ui_thread(move |app| {
                app.close_report();
                if same.is_empty() { app.note("Those files have changed. Look for duplicates again.") } else { app.start(Job::Recycle(same)) }
            });
        });
    }

    fn copy_missing(&self, picked: Vec<usize>) {
        let sides = self.report.sides.borrow().clone();
        let mut pairs = Vec::new();
        let lines = self.report.lines.borrow();
        for line in picked.iter().map(|&i| &lines[i]) {
            match line.kind {
                Some(Kind::OnlyLeft) => pairs.push((sides[0].join(&line.path), sides[1].join(&line.path))),
                Some(Kind::OnlyRight) => pairs.push((sides[1].join(&line.path), sides[0].join(&line.path))),
                _ => {}
            }
        }
        drop(lines);
        self.close_report();
        self.start(Job::Fill { pairs, mode: Mode::Copy });
    }

    pub fn show_reported(&self, i: usize) {
        let line = self.report.lines.borrow().get(i).map(|l| (l.path.clone(), l.kind));
        let Some((path, kind)) = line.filter(|l| !l.0.as_os_str().is_empty()) else { return };
        let sides = self.report.sides.borrow().clone();
        let path = match kind {
            Some(Kind::OnlyRight | Kind::NewerRight) => sides[1].join(path),
            Some(_) => sides[0].join(path),
            None => path,
        };
        self.close_report();
        self.pane().go_to(&path.to_string_lossy());
    }
}

fn inside(path: &Path, base: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rest) if rest.as_os_str().is_empty() => "in this folder".into(),
        Ok(rest) => rest.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}
