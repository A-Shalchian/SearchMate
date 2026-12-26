use crate::listing::Item;
use crate::pane::Pane;
use crate::{count, on_ui_thread};
use rayon::prelude::*;
use searchmate_core::inside::Finder;
use searchmate_core::query::Query;
use searchmate_core::{Hit, Index, metrics, search_where};
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_RESULTS: usize = 500;
const READERS: usize = 4;
const SHOW_EVERY: Duration = Duration::from_millis(200);
const BATCH: usize = 4096;

pub fn item(hit: Hit) -> Item {
    Item {
        folder: Path::new(&hit.path).parent().map(|p| p.to_string_lossy().into_owned()),
        name: hit.name,
        is_dir: hit.is_dir,
        size: 0,
        modified: 0,
        added: 0,
        note: None,
        bin: None,
    }
}

fn candidates(index: &Index, query: &Query, max: usize) -> Vec<Hit> {
    search_where(index, &query.names, max, |name, is_dir| query.fits_name(name, is_dir))
}

/// Sizes and dates come from the disk, in the order of the results.
fn on_disk(hits: Vec<Hit>, query: &Query, max: usize, cancel: &AtomicBool) -> Vec<Item> {
    let mut found = Vec::new();
    let mut hits = hits.into_iter();
    while found.len() < max && !cancel.load(Relaxed) {
        let batch: Vec<Hit> = hits.by_ref().take(BATCH).collect();
        if batch.is_empty() {
            break;
        }
        found.par_extend(batch.into_par_iter().filter_map(|hit| {
            let meta = Path::new(&hit.path).metadata().ok()?;
            let (size, modified) = (meta.file_size(), meta.last_write_time());
            query.fits_disk(size, modified).then(|| Item { size, modified, ..item(hit) })
        }));
    }
    found.truncate(max);
    found
}

impl Pane {
    pub fn stop_search(&self) {
        if let Some(cancel) = self.search_cancel.borrow_mut().take() {
            cancel.store(true, Relaxed);
        }
    }

    pub fn search_index(&self, index: Arc<Index>, query: Query) {
        self.stop_search();
        if query.is_empty() {
            self.note("Add a value, for example type:pdf, size:>10mb, date:week or text:invoice");
            return self.show_results(Vec::new());
        }
        if let Some(why) = &query.problem {
            self.note(why);
            return self.show_results(Vec::new());
        }
        let started = Instant::now();
        if !query.needs_disk() && query.text.is_none() {
            let items: Vec<Item> = candidates(&index, &query, MAX_RESULTS).into_iter().map(item).collect();
            self.say_found(items.len(), index.files(), started.elapsed());
            return self.show_results(items);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *self.search_cancel.borrow_mut() = Some(cancel.clone());
        self.note("Searching\u{2026}");
        self.show_results(Vec::new());
        self.ui.set_message("Searching\u{2026}".into());
        let side = self.side;
        std::thread::spawn(move || {
            let hits = candidates(&index, &query, usize::MAX);
            let files = index.files();
            drop(index);
            let limit = if query.text.is_some() { usize::MAX } else { MAX_RESULTS };
            let items = if query.needs_disk() {
                on_disk(hits, &query, limit, &cancel)
            } else {
                hits.into_iter().map(item).collect()
            };
            let items = match &query.text {
                Some(text) => read_inside(items, text, side, &cancel),
                None => items,
            };
            on_ui_thread(move |app| {
                if !cancel.load(Relaxed) {
                    let pane = &app.panes[side];
                    pane.say_found(items.len(), files, started.elapsed());
                    pane.show_results(items);
                }
            });
        });
    }

    fn say_found(&self, found: usize, files: usize, took: Duration) {
        let shown = if found >= MAX_RESULTS { format!("First {MAX_RESULTS} results") } else { count(found, "result") };
        let ms = took.as_secs_f64() * 1000.0;
        let took = if ms < 1000.0 { format!("{ms:.1} ms") } else { format!("{:.1} s", ms / 1000.0) };
        self.note(format!("{shown} in {}, {took}", count(files, "file")));
        metrics::report("search", format!("{found} hits {ms:.2} ms"));
    }

    pub fn show_results(&self, items: Vec<Item>) {
        self.ui.set_message(if items.is_empty() { "No matches" } else { "" }.into());
        let any = !items.is_empty();
        self.show_rows(std::rc::Rc::new(items));
        if any && self.pick_first_hit.get() {
            self.select(0);
        }
        self.selection_changed();
        self.say_after_load();
    }

    /// More results for a search that is still running. Rows already on screen stay where they are.
    fn add_results(&self, items: Vec<Item>) {
        let (selected, scroll) = (self.rows.selected(), self.ui.get_scroll_y());
        self.ui.set_message(slint::SharedString::new());
        self.show_rows(std::rc::Rc::new(items));
        if let Some(&row) = selected.last() {
            self.rows.select(selected);
            self.ui.set_selected(row as i32);
        }
        self.ui.set_scroll_y(scroll);
        self.selection_changed();
    }

    pub fn search_inside(&self) {
        self.query_changed("text:");
        self.update_chrome();
        self.ui.win.invoke_focus_search_end();
    }

    pub fn show_paths(&self, paths: Vec<std::path::PathBuf>) {
        self.stop_search();
        let mut items: Vec<Item> = paths
            .into_iter()
            .filter_map(|path| {
                let meta = path.metadata().ok()?;
                let hit = Hit { name: crate::tab::title(&path), path: path.to_string_lossy().into_owned(), is_dir: meta.is_dir(), score: 0 };
                Some(Item { size: if meta.is_dir() { 0 } else { meta.len() }, modified: meta.last_write_time(), ..item(hit) })
            })
            .collect();
        crate::listing::sort(&mut items, crate::listing::SortBy::Name, true);
        self.show_results(items);
    }
}

fn read_inside(items: Vec<Item>, text: &str, side: usize, cancel: &Arc<AtomicBool>) -> Vec<Item> {
    let (next, found) = (AtomicUsize::new(0), Mutex::new(Vec::<(usize, Item)>::new()));
    let shown = Mutex::new((Instant::now(), 0));
    let total = items.len();
    let in_order = |found: &Vec<(usize, Item)>| found.iter().map(|f| f.1.clone()).collect::<Vec<Item>>();
    std::thread::scope(|scope| {
        for _ in 0..READERS {
            scope.spawn(|| {
                let mut finder = Finder::new(text);
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    if cancel.load(Relaxed) || i >= total || found.lock().unwrap().len() >= MAX_RESULTS {
                        return;
                    }
                    let one = &items[i];
                    let path = Path::new(one.folder.as_deref().unwrap_or_default()).join(&one.name);
                    if let Some(hit) = finder.first(&path) {
                        found.lock().unwrap().push((i, Item { note: Some(format!("{}: {}", hit.line, hit.text)), ..one.clone() }));
                    }
                    let mut last = shown.lock().unwrap();
                    if last.0.elapsed() < SHOW_EVERY {
                        continue;
                    }
                    let so_far = found.lock().unwrap();
                    let new = (so_far.len() > last.1).then(|| in_order(&so_far));
                    *last = (Instant::now(), so_far.len());
                    drop(so_far);
                    let cancel = cancel.clone();
                    on_ui_thread(move |app| {
                        if cancel.load(Relaxed) {
                            return;
                        }
                        let pane = &app.panes[side];
                        if let Some(items) = new {
                            pane.add_results(items);
                        }
                        pane.note(format!("Reading {} of {}", count(i + 1, "file"), count(total, "file")));
                    });
                }
            });
        }
    });
    let found = found.into_inner().unwrap();
    let mut items = in_order(&found);
    items.truncate(MAX_RESULTS);
    items
}
