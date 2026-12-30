use crate::pane::{Pane, Reveal};
use crate::remote::{self, is_away};
use crate::{App, count, on_ui_thread, with_app};
use searchmate_core::fileops::{self, Mode, Parts, Progress, Report};
use searchmate_core::working::Working;
use searchmate_core::{actions, archive, bulk, clipboard, glass, metrics, shell, verbs};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Timer};
use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const PROGRESS_EVERY: Duration = Duration::from_millis(100);
const MAX_UNDO: usize = 50;

pub enum Job {
    Paste { sources: Vec<PathBuf>, dest: PathBuf, mode: Mode },
    /// As (place now, old place), and what arrived of a move that stopped part way.
    MoveBack(Vec<(PathBuf, PathBuf)>, Parts),
    Recycle(Vec<PathBuf>),
    /// Undoes a copy, so it can't be undone itself: Ctrl+Z would then go back and forth.
    TakeBack(Vec<PathBuf>),
    /// As (place in the Recycle Bin, old place).
    Restore(Vec<(PathBuf, PathBuf)>),
    Rename { pairs: Vec<(PathBuf, PathBuf)>, back: bool },
    Fill { pairs: Vec<(PathBuf, PathBuf)>, mode: Mode },
    Zip(Vec<PathBuf>),
    /// `here` puts the files beside the archive instead of in a new folder.
    Unzip { archive: PathBuf, here: bool },
    /// Copies a file from a phone or a server to this computer, then opens the copy.
    Fetch(PathBuf),
}

impl Job {
    fn settled(self) -> Job {
        match self {
            Job::Paste { sources, dest, mode } => {
                let mode = remote::mode(&sources, &dest, mode);
                Job::Paste { sources, dest, mode }
            }
            job => job,
        }
    }

    fn works_only_here(&self) -> Option<&'static str> {
        let away = |pairs: &[(PathBuf, PathBuf)]| pairs.iter().any(|(a, b)| is_away(a) || is_away(b));
        match self {
            Job::Recycle(paths) | Job::TakeBack(paths) if paths.iter().any(|p| is_away(p)) => Some("Deleting is off for phones and servers, because they have no Recycle Bin"),
            Job::Zip(paths) if paths.iter().any(|p| is_away(p)) => Some("Copy it to this computer first"),
            Job::Unzip { archive, .. } if is_away(archive) => Some("Copy it to this computer first"),
            Job::Rename { pairs, .. } | Job::MoveBack(pairs, _) | Job::Fill { pairs, .. } if away(pairs) => Some("Rename one item at a time on a server"),
            _ => None,
        }
    }

    /// For a job that undoes something: what it still has to do.
    fn not_undone(self, report: &Report) -> Option<Undo> {
        let done: HashSet<&PathBuf> = report.finished.iter().map(|(from, _)| from).collect();
        let left = |path: &PathBuf| !done.contains(path) && fileops::exists(path);
        let turned = |pairs: Vec<(PathBuf, PathBuf)>| -> Vec<_> { pairs.into_iter().filter(|(now, _)| left(now)).map(|(now, old)| (old, now)).collect() };
        let undo = match self {
            Job::MoveBack(pairs, mut parts) => {
                parts.files.retain(|(_, now)| left(now));
                Undo::Move(turned(pairs), parts)
            }
            Job::TakeBack(paths) => Undo::Create(paths.into_iter().filter(left).collect()),
            Job::Restore(pairs) => Undo::Recycle(turned(pairs)),
            Job::Rename { pairs, back: true } => Undo::Rename(turned(pairs)),
            _ => return None,
        };
        (!undo.is_empty()).then_some(undo)
    }
}

enum Undo {
    Move(Vec<(PathBuf, PathBuf)>, Parts),
    Create(Vec<PathBuf>),
    Rename(Vec<(PathBuf, PathBuf)>),
    Recycle(Vec<(PathBuf, PathBuf)>),
}

impl Undo {
    fn is_empty(&self) -> bool {
        match self {
            Undo::Move(pairs, parts) => pairs.is_empty() && parts.files.is_empty(),
            Undo::Create(paths) => paths.is_empty(),
            Undo::Rename(pairs) | Undo::Recycle(pairs) => pairs.is_empty(),
        }
    }
}

#[derive(Default)]
pub struct Files {
    /// Cut files that are on their way.
    moving: RefCell<Vec<PathBuf>>,
    waiting: RefCell<VecDeque<Job>>,
    progress: RefCell<Option<Arc<Progress>>>,
    undo: RefCell<Vec<Undo>>,
    quit_when_done: Cell<bool>,
    working: RefCell<Option<Working>>,
}

impl App {
    pub fn busy(&self) -> bool {
        self.files.progress.borrow().is_some()
    }

    pub fn note(&self, text: impl AsRef<str>) {
        self.pane().note(text);
    }

    pub fn window_handle(&self) -> isize {
        self.ui.window().with_winit_window(|w| glass::hwnd(w)).unwrap_or(0)
    }

    fn mark_cut(&self, paths: Vec<PathBuf>) {
        for pane in &self.panes {
            pane.rows.set_cut(paths.clone());
        }
    }

    pub fn copy_files(&self, cut: bool) {
        let paths = self.pane().selected_paths();
        if paths.is_empty() {
            return;
        }
        if !clipboard::set_files(&paths, cut) {
            return self.note("Another app is using the clipboard. Try again.");
        }
        self.note(format!("{} ready to {}", count(paths.len(), "item"), if cut { "move" } else { "copy" }));
        self.mark_cut(if cut { paths } else { Vec::new() });
    }

    pub fn paste(&self) {
        let Some((sources, cut)) = clipboard::files() else { return self.note("No files on the clipboard") };
        if cut {
            if self.busy() && *self.files.moving.borrow() == sources {
                return self.note("These files are already being moved");
            }
            *self.files.moving.borrow_mut() = sources.clone();
        }
        let mode = if cut { Mode::Move } else { Mode::Copy };
        self.start(Job::Paste { sources, dest: self.pane().path(), mode });
    }

    /// Files that did not move stay cut, so that pasting again can finish the job.
    fn settle_cut(&self, sources: &[PathBuf], complete: bool) {
        self.files.moving.borrow_mut().retain(|p| !sources.contains(p));
        if clipboard::files().is_none_or(|(now, cut)| !cut || now != sources) {
            return;
        }
        let left: Vec<PathBuf> = if complete { Vec::new() } else { sources.iter().filter(|p| is_away(p) || fileops::exists(p)).cloned().collect() };
        if left.is_empty() {
            clipboard::clear();
        } else if left.len() < sources.len() {
            clipboard::set_files(&left, true);
        }
        self.mark_cut(left);
    }

    pub fn recycle(&self) {
        let paths = self.pane().selected_paths();
        if !paths.is_empty() {
            self.start(Job::Recycle(paths));
        }
    }

    pub fn zip(&self) {
        let paths = self.pane().selected_paths();
        if !paths.is_empty() {
            self.start(Job::Zip(paths));
        }
    }

    pub fn unzip(&self, here: bool) {
        let paths = self.pane().selected_paths();
        if let [path] = &paths[..] {
            self.start(Job::Unzip { archive: path.clone(), here });
        }
    }

    pub fn undo(&self) {
        let last = self.files.undo.borrow_mut().pop();
        match last {
            Some(Undo::Move(pairs, parts)) => self.start(Job::MoveBack(pairs.into_iter().map(|(from, to)| (to, from)).collect(), parts)),
            Some(Undo::Create(paths)) => self.start(Job::TakeBack(paths)),
            Some(Undo::Recycle(pairs)) => self.start(Job::Restore(pairs.into_iter().map(|(home, bin)| (bin, home)).collect())),
            Some(Undo::Rename(pairs)) => {
                let pairs = pairs.into_iter().map(|(from, to)| (to, from)).collect();
                self.start(Job::Rename { pairs, back: true });
            }
            None => self.note("Nothing to undo"),
        }
    }

    fn remember(&self, undo: Undo) {
        let mut stack = self.files.undo.borrow_mut();
        stack.push(undo);
        if stack.len() > MAX_UNDO {
            stack.remove(0);
        }
    }

    pub fn cancel_job(&self) {
        let waiting = std::mem::take(&mut *self.files.waiting.borrow_mut());
        waiting.into_iter().rev().filter_map(|job| job.not_undone(&Report::default())).for_each(|undo| self.remember(undo));
        if let Some(progress) = &*self.files.progress.borrow() {
            progress.cancel.store(true, Relaxed);
        }
    }

    /// Quitting in the middle of a copy would leave half of it behind.
    pub fn quit(&self) {
        if self.busy() {
            self.files.quit_when_done.set(true);
            self.note("Closing when the current file work is done. Press Cancel to stop it now.");
        } else {
            self.save_now();
            *self.inbox.borrow_mut() = None;
            let _ = slint::quit_event_loop();
        }
    }

    pub fn stay_open(&self) {
        self.files.quit_when_done.set(false);
    }

    pub fn start(&self, job: Job) {
        if let Some(why) = job.works_only_here() {
            return self.note(why);
        }
        let job = job.settled();
        if self.busy() {
            return self.files.waiting.borrow_mut().push_back(job);
        }
        let progress = Arc::new(Progress::default());
        *self.files.progress.borrow_mut() = Some(progress.clone());
        *self.files.working.borrow_mut() = Some(Working::start());
        let owner = self.window_handle();
        self.show_progress_later();
        std::thread::spawn(move || {
            let started = Instant::now();
            let report = run(&job, owner, &progress);
            metrics::report("file_job", format!("{:.0} ms", started.elapsed().as_secs_f64() * 1000.0));
            on_ui_thread(move |app| app.finished(job, report));
        });
    }

    /// Blocks the window until the job is done.
    pub fn run_now(&self, job: Job) {
        let job = job.settled();
        let _working = Working::start();
        let report = run(&job, self.window_handle(), &Progress::default());
        self.show_result(job, report);
    }

    fn show_progress_later(&self) {
        Timer::single_shot(PROGRESS_EVERY, || {
            with_app(|app| {
                let Some(p) = app.files.progress.borrow().clone() else { return };
                let (done, total) = (p.done_bytes.load(Relaxed), p.total_bytes.load(Relaxed));
                app.ui.set_busy(true);
                app.ui.set_progress(if total == 0 { 0.0 } else { done as f32 / total as f32 });
                if !app.files.quit_when_done.get() {
                    app.note(if total == 0 {
                        "Working…".to_owned()
                    } else if p.total_files.load(Relaxed) == 0 {
                        // 7z and RAR files only say how many files they hold at the end.
                        format!("{} of {}, {} done", shell::format_size(done), shell::format_size(total), count(p.done_files.load(Relaxed) as usize, "file"))
                    } else {
                        format!(
                            "{} of {}, {} of {}",
                            shell::format_size(done),
                            shell::format_size(total),
                            p.done_files.load(Relaxed),
                            count(p.total_files.load(Relaxed) as usize, "file"),
                        )
                    });
                }
                app.show_progress_later();
            })
        });
    }

    fn finished(&self, job: Job, report: Report) {
        *self.files.progress.borrow_mut() = None;
        self.ui.set_busy(false);
        self.show_result(job, report);
        let next = self.files.waiting.borrow_mut().pop_front();
        match next {
            Some(job) => return self.start(job),
            None if self.files.quit_when_done.get() => self.quit(),
            None => self.check_idle(),
        }
        *self.files.working.borrow_mut() = None;
    }

    fn show_result(&self, job: Job, report: Report) {
        let some = report.parts.files.len();
        let done = match report.finished.len() {
            0 if some > 0 => count(some, "file"),
            n if some > 0 => format!("{} and {} from other folders", count(n, "item"), count(some, "file")),
            n => count(n, "item"),
        };
        let complete = report.failed.is_empty() && !report.cancelled;
        let pairs = report.finished.clone();
        let made: Vec<PathBuf> = pairs.iter().map(|p| p.1.clone()).chain(report.parts.tops.iter().cloned()).collect();
        let (said, undo) = match &job {
            Job::Paste { mode: Mode::Move, .. } => (format!("Moved {done}"), Some(Undo::Move(pairs, report.parts.clone()))),
            Job::Paste { mode: Mode::Copy, .. } | Job::Fill { .. } => (format!("Copied {done}"), Some(Undo::Create(made.clone()))),
            Job::Rename { back: false, .. } => (format!("Renamed {done}"), Some(Undo::Rename(pairs))),
            Job::Rename { back: true, .. } => (format!("Renamed {done} back"), None),
            Job::Zip(_) => (made.first().map(|p| format!("Made {}", name_of(p))).unwrap_or_default(), Some(Undo::Create(made.clone()))),
            Job::Unzip { here: true, .. } => (format!("Extracted {done} here"), Some(Undo::Create(made.clone()))),
            Job::Unzip { .. } => {
                let what = if complete { "Extracted everything" } else { "Extracted only a part" };
                (made.first().map(|p| format!("{what} into the folder {}", name_of(p))).unwrap_or_default(), Some(Undo::Create(made.clone())))
            }
            Job::MoveBack(..) => (format!("Moved {done} back"), None),
            Job::Fetch(_) => {
                if let Some(copy) = made.first() {
                    actions::open(&copy.to_string_lossy());
                }
                let said = made.first().map(|p| format!("Opened a copy of {}. Changes to it don't go back.", name_of(p)));
                (said.unwrap_or_default(), None)
            }
            Job::Recycle(_) => {
                let known: Vec<_> = pairs.into_iter().filter(|(_, bin)| !bin.as_os_str().is_empty()).collect();
                let undo = (!known.is_empty()).then_some(Undo::Recycle(known));
                (format!("Moved {done} to the Recycle Bin"), undo)
            }
            Job::TakeBack(_) => (format!("Moved {done} to the Recycle Bin"), None),
            Job::Restore(_) => (format!("Brought back {done}"), None),
        };
        if matches!(job, Job::Paste { mode: Mode::Move, .. } | Job::Rename { .. } | Job::MoveBack(..)) {
            self.tags_follow(&[&report.finished[..], &report.parts.files[..]].concat());
        }
        let undo = undo.filter(|_| !made.is_empty() && !made.iter().any(|p| is_away(p)));
        let can_undo = undo.is_some();
        if let Some(undo) = undo {
            self.remember(undo);
        }
        if let Job::Paste { sources, .. } = &job {
            self.settle_cut(sources, complete && !report.used_windows);
        }
        let not_undone = if complete { None } else { job.not_undone(&report) };
        let goes_on = not_undone.is_some();
        not_undone.into_iter().for_each(|undo| self.remember(undo));
        let said = match report.failed.first() {
            Some((path, why)) => {
                let more = if report.failed.len() > 1 { format!(" and {} more", report.failed.len() - 1) } else { String::new() };
                format!("{said}. Failed: {}{more}. {why}", name_of(path)).trim_start_matches(". ").to_owned()
            }
            None if report.cancelled && goes_on => format!("Cancelled. {said}. Press Ctrl+Z to go on."),
            None if report.cancelled && some > 0 && can_undo => format!("Cancelled. {said}. Press Ctrl+Z to undo that."),
            None if report.cancelled => format!("Cancelled. {said}").trim_end().to_owned(),
            None if report.used_windows => "Done".into(),
            None => said,
        };
        self.note(&said);
        if self.asleep.get() {
            return;
        }
        for pane in self.panes.iter().filter(|p| p.visible()) {
            let here = pane.path();
            let names: Vec<String> = made.iter().filter(|p| p.parent() == Some(&here)).map(|p| name_of(p)).collect();
            let said = if pane.is_active() { &said[..] } else { "" };
            pane.after_change(if names.is_empty() { Reveal::Same } else { Reveal::Names(names) }, said);
        }
    }

    pub fn new_folder(&self) {
        self.create("folder", |dir| if is_away(dir) { remote::new_folder(dir) } else { fileops::new_folder(dir) });
    }

    pub fn new_file(&self) {
        self.create("file", fileops::new_file);
    }

    /// Copies next to the original. Windows' own "- Copy" name is used.
    pub fn duplicate(&self) {
        let sources = self.pane().selected_paths();
        let Some(dest) = sources.first().and_then(|p| p.parent()).map(Path::to_path_buf) else { return };
        if sources.iter().all(|p| p.parent() == Some(&dest)) {
            return self.start(Job::Paste { sources, dest, mode: Mode::Copy });
        }
        // Search results can come from many folders.
        let beside = |source: &PathBuf| fileops::plan(std::slice::from_ref(source), source.parent()?, Mode::Copy).pop();
        self.start(Job::Fill { pairs: sources.iter().filter_map(beside).collect(), mode: Mode::Copy });
    }

    pub fn send_to_folder(&self, mode: Mode) {
        let (sources, owner) = (self.pane().selected_paths(), self.window_handle());
        if sources.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            if let Some(dest) = shell::pick_folder(owner) {
                on_ui_thread(move |app| app.start(Job::Paste { sources, dest, mode }));
            }
        });
    }

    pub fn create_shortcuts(&self) {
        let (paths, side) = (self.pane().selected_paths(), self.pane().side);
        std::thread::spawn(move || {
            let (mut made, mut failed) = (Vec::new(), Vec::new());
            for path in &paths {
                match verbs::create_shortcut(path) {
                    Ok(link) => made.push(link),
                    Err(e) => failed.push(format!("Can't make a shortcut to {}. {e}", name_of(path))),
                }
            }
            on_ui_thread(move |app| {
                let said = match failed.len() {
                    0 => String::new(),
                    1 => failed.remove(0),
                    n => format!("{} {} more failed.", failed[0], n - 1),
                };
                if made.is_empty() {
                    return app.panes[side].note(said);
                }
                app.panes[side].after_change(Reveal::Names(made.iter().map(|p| name_of(p)).collect()), &said);
                app.remember(Undo::Create(made));
            });
        });
    }

    /// Runs something that shows a window of Windows, and says so when it fails.
    pub fn with_windows(&self, what: &'static str, run: fn(&Path, isize) -> std::io::Result<()>) {
        if let Some(path) = self.pane().selected_paths().into_iter().next() {
            self.with_windows_for(path, what, run);
        }
    }

    pub fn with_windows_for(&self, path: PathBuf, what: &'static str, run: fn(&Path, isize) -> std::io::Result<()>) {
        let owner = self.window_handle();
        std::thread::spawn(move || {
            if let Err(e) = run(&path, owner) {
                on_ui_thread(move |app| app.note(format!("Can't {what}. {e}")));
            }
        });
    }

    fn create(&self, what: &'static str, make: fn(&Path) -> std::io::Result<PathBuf>) {
        let (dir, side) = (self.pane().path(), self.pane().side);
        std::thread::spawn(move || {
            let result = make(&dir);
            on_ui_thread(move |app| {
                let pane = &app.panes[side];
                match result {
                    Ok(path) => {
                        if !is_away(&path) {
                            app.remember(Undo::Create(vec![path.clone()]));
                        }
                        if pane.path() == dir {
                            pane.after_change(Reveal::Rename(name_of(&path)), "");
                        }
                    }
                    Err(e) => pane.note(format!("Can't create a {what} here. {e}")),
                }
            });
        });
    }
}

fn run(job: &Job, owner: isize, progress: &Progress) -> Report {
    match job {
        Job::Paste { sources, dest, mode } if is_away(dest) || sources.iter().any(|s| is_away(s)) => {
            remote::paste(sources, dest, *mode, owner, progress)
        }
        Job::Fetch(source) => remote::fetch(source, owner, progress),
        Job::Paste { sources, dest, mode } => fileops::paste(sources, dest, *mode, owner, progress),
        Job::Fill { pairs, mode } => fileops::transfer(pairs.clone(), *mode, owner, progress),
        Job::MoveBack(pairs, parts) => fileops::move_back(pairs, parts, owner, progress),
        Job::Recycle(paths) | Job::TakeBack(paths) => fileops::recycle(paths, owner),
        Job::Restore(pairs) => fileops::restore(pairs),
        Job::Rename { pairs, .. } => bulk::rename_all(pairs),
        Job::Zip(paths) => archive::compress(paths, progress),
        Job::Unzip { archive, here: true } => archive::extract_here(archive, progress),
        Job::Unzip { archive, here: false } => archive::extract(archive, progress),
    }
}

impl Pane {
    pub fn start_rename(&self) {
        let [row] = self.rows.selected()[..] else { return };
        let Some(path) = self.rows.path(row) else { return };
        let name = name_of(&path);
        let stem = bulk::split_name(&name, self.rows.items()[row].is_dir).0.len();
        *self.renaming.borrow_mut() = Some(path);
        self.ui.set_rename_id(self.ui.get_rename_id() + 1);
        self.ui.set_rename_stem(stem as i32);
        self.ui.reveal(row as i32);
        self.ui.set_renaming(row as i32);
    }

    pub fn stop_rename(&self) {
        *self.renaming.borrow_mut() = None;
        if self.ui.get_renaming() >= 0 {
            self.ui.set_renaming(-1);
            if self.is_active() {
                self.ui.focus_list();
            }
            self.catch_up();
        }
    }

    pub fn finish_rename(&self, id: i32, name: &str) {
        if id != self.ui.get_rename_id() {
            return;
        }
        let Some(from) = self.renaming.borrow_mut().take() else { return };
        let side = self.side;
        // The text box that called this is still running, so it can only be removed afterwards.
        Timer::single_shot(Duration::ZERO, move || {
            with_app(|app| {
                let pane = &app.panes[side];
                if pane.ui.get_rename_id() == id {
                    pane.stop_rename();
                }
            })
        });
        let name = name.trim_start().to_owned();
        if name == name_of(&from) {
            return;
        }
        if let Err(why) = fileops::check_name(&name) {
            return self.note(why);
        }
        std::thread::spawn(move || {
            let to = from.with_file_name(&name);
            let result = if is_away(&from) { remote::rename(&from, &to) } else { fileops::rename(&from, &to) };
            on_ui_thread(move |app| {
                let pane = &app.panes[side];
                match result {
                    Ok(()) => {
                        app.tags_follow(&[(from.clone(), to.clone())]);
                        if !is_away(&from) {
                            app.remember(Undo::Move(vec![(from, to)], Parts::default()));
                        }
                        pane.after_change(Reveal::Names(vec![name.clone()]), &format!("Renamed to {name}"));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => pane.note(format!("{name} already exists here")),
                    Err(e) => pane.note(format!("Can't rename. {e}")),
                }
            });
        });
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_undo_keeps_what_is_left() {
        let root = std::env::temp_dir().join(format!("sm-undo-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let [done, left, gone] = ["done", "left", "gone"].map(|n| root.join(n));
        std::fs::write(&left, "x").unwrap();
        std::fs::write(&done, "x").unwrap();
        let old = |p: &PathBuf| p.with_extension("old");
        let pairs = || [&done, &left, &gone].map(|p| (p.clone(), old(p))).to_vec();
        let report = Report { finished: vec![(done.clone(), old(&done))], ..Default::default() };
        let kept = vec![(old(&left), left.clone())];
        assert!(matches!(Job::MoveBack(pairs(), Parts::default()).not_undone(&report), Some(Undo::Move(p, _)) if p == kept));
        assert!(matches!(Job::Restore(pairs()).not_undone(&report), Some(Undo::Recycle(p)) if p == kept));
        assert!(matches!(Job::Rename { pairs: pairs(), back: true }.not_undone(&report), Some(Undo::Rename(p)) if p == kept));
        assert!(matches!(Job::TakeBack(vec![done.clone(), left.clone()]).not_undone(&report), Some(Undo::Create(p)) if p == [left.clone()]));
        assert!(Job::TakeBack(vec![gone]).not_undone(&report).is_none());
        assert!(Job::Recycle(vec![left]).not_undone(&report).is_none(), "only an undo is kept");
        std::fs::remove_dir_all(root).unwrap();
    }
}
