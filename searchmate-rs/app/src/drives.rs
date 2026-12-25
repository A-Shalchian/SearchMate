use crate::{App, count, on_ui_thread};
use searchmate_core::drive::Helper;
use searchmate_core::index::Filter;
use searchmate_core::{Index, metrics, share};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FAST_MAX_AGE: Duration = Duration::from_secs(60);
const SLOW_MAX_AGE: Duration = Duration::from_secs(600);

/// Kept open, so Windows asks for permission once and not at every search.
static HELPER: Mutex<Option<Helper>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Scope {
    #[default]
    Folder,
    /// The folders from the settings, the same ones as in the search bar.
    Mine,
    Drive,
}

/// Our own copy of the search bar's index, only for when no search bar is running.
static MINE: Mutex<Option<(Arc<Index>, Instant)>> = Mutex::new(None);

/// Slow the first time when no search bar is running, so call it on a thread of its own.
pub fn my_files(query: &str) -> Arc<Index> {
    if let Some(found) = share::ask(query).ok().filter(|_| !cfg!(test)) {
        *MINE.lock().unwrap() = None;
        return Arc::new(found);
    }
    let mut mine = MINE.lock().unwrap();
    match &*mine {
        Some((index, built)) if built.elapsed() < FAST_MAX_AGE => index.clone(),
        _ => {
            let index = Arc::new(Index::of_settings(&AtomicBool::new(false)));
            *mine = Some((index.clone(), Instant::now()));
            index
        }
    }
}

pub struct Ready {
    pub index: Arc<Index>,
    pub read_at: Instant,
    pub fast: bool,
}

#[derive(Default)]
pub struct Drives {
    pub ready: RefCell<HashMap<char, Ready>>,
    reading: RefCell<HashMap<char, Arc<AtomicBool>>>,
    refused: Cell<bool>,
}

impl App {
    pub fn toggle_drive_scope(&self) {
        let whole = self.pane().scope.get() == Scope::Drive;
        self.set_scope(if whole { Scope::Folder } else { Scope::Drive });
    }

    pub fn set_scope(&self, scope: Scope) {
        let pane = self.pane();
        let letter = crate::pane::drive_letter(&pane.path());
        if scope == Scope::Drive && letter.is_none() {
            return pane.note("Whole-drive search works only on drives with a letter");
        }
        pane.scope.set(scope);
        pane.update_chrome();
        if let Some(letter) = letter.filter(|_| scope == Scope::Drive) {
            self.drives.refused.set(false);
            if self.drive_index(letter).is_none() {
                pane.note(format!("Reading drive {letter}:\u{2026}"));
            }
        }
        if self.panes.iter().all(|p| p.scope.get() != Scope::Drive) {
            self.drop_drives();
        }
        if self.panes.iter().all(|p| p.scope.get() != Scope::Mine) {
            *MINE.lock().unwrap() = None;
        }
        if pane.searching() {
            pane.run_search();
        }
        self.ui.invoke_focus_search();
    }

    pub fn drop_drives(&self) {
        self.drives.ready.borrow_mut().clear();
        for (_, cancel) in self.drives.reading.borrow_mut().drain() {
            cancel.store(true, Relaxed);
        }
    }

    /// Returns what is in memory at once, and reads the drive again behind it when that is old.
    pub fn drive_index(&self, letter: char) -> Option<Arc<Index>> {
        let ready = self.drives.ready.borrow();
        let found = ready.get(&letter);
        let old = found.is_none_or(|r| r.read_at.elapsed() > if r.fast { FAST_MAX_AGE } else { SLOW_MAX_AGE });
        if old {
            self.read_drive(letter);
        }
        found.map(|r| r.index.clone())
    }

    fn read_drive(&self, letter: char) {
        if self.drives.reading.borrow().contains_key(&letter) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.drives.reading.borrow_mut().insert(letter, cancel.clone());
        let owner = self.window_handle();
        let may_ask = !self.drives.refused.get() && !cfg!(test);
        std::thread::spawn(move || {
            let read_at = Instant::now();
            let quick = read_table(letter, owner, may_ask);
            let refused = quick.is_none() && HELPER.lock().unwrap().is_none();
            let fast = quick.is_some();
            let index = quick.unwrap_or_else(|| Index::build_filtered(&[PathBuf::from(format!("{letter}:\\"))], Filter::AllFiles, &cancel));
            on_ui_thread(move |app| {
                if cancel.load(Relaxed) {
                    return;
                }
                let files = index.entries.len();
                metrics::report("drive", format!("{files} files {} ms fast {fast}", read_at.elapsed().as_millis()));
                app.drives.reading.borrow_mut().remove(&letter);
                app.drives.refused.set(refused);
                let first = app.drives.ready.borrow_mut().insert(letter, Ready { index: Arc::new(index), read_at, fast }).is_none();
                if !first {
                    return;
                }
                for pane in app.panes.iter().filter(|p| p.scope.get() == Scope::Drive) {
                    if pane.searching() {
                        pane.run_search();
                    } else if fast {
                        pane.note(format!("Drive {letter}: ready, {}", count(files, "file")));
                    } else {
                        pane.note(format!("Drive {letter}: ready, {}. Without admin permission, some folders are left out.", count(files, "file")));
                    }
                }
            });
        });
    }
}

fn read_table(letter: char, owner: isize, may_ask: bool) -> Option<Index> {
    let mut helper = HELPER.lock().unwrap();
    if helper.is_none() && may_ask {
        *helper = Helper::start(owner).ok();
    }
    match helper.as_mut()?.index(letter) {
        Ok(index) => Some(index),
        Err(e) => {
            if matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe | ErrorKind::Other) {
                *helper = None;
            }
            None
        }
    }
}
