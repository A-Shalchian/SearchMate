use crate::drives::{self, Scope};
use crate::files::Job;
use crate::listing::{self, Item, SortBy};
use crate::pane_ui::PaneUi;
use crate::remote::{self, is_away};
use crate::rows::Rows;
use crate::tab::{self, Tab};
use crate::{Explorer, TabItem, app, count, on_ui_thread, with_app};
use searchmate_core::index::Filter;
use searchmate_core::watch::Watch;
use searchmate_core::query::Query;
use searchmate_core::tags::Tags;
use searchmate_core::places::{BIN, BIN_NAME, is_bin};
use searchmate_core::{Index, actions, fileops, metrics, recycle_bin, shell, sizes, unpack, verbs};
use slint::{ComponentHandle, ModelRc, Timer, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf, Prefix};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

const MAX_OPEN: usize = 15;
pub const IN_BIN: &str = "It is in the Recycle Bin. Restore it first.";
const ICON_THREADS: usize = 3;
const THUMBNAIL_SIZES: [f32; 6] = [0.0, 0.0, 44.0, 64.0, 128.0, 256.0];
const TYPE_AHEAD_GAP: Duration = Duration::from_millis(800);
const SIZES_EVERY: Duration = Duration::from_millis(150);

pub enum Reveal {
    Top,
    Names(Vec<String>),
    Rename(String),
    Keep(f32),
    /// Leaves the scroll position, cursor and selection as they are.
    Same,
}

pub struct Pane {
    pub side: usize,
    pub ui: PaneUi,
    pub rows: Rc<Rows>,
    pub tabs: RefCell<Vec<Tab>>,
    pub active: Cell<usize>,
    pub listing: RefCell<Rc<Vec<Item>>>,
    pub query: RefCell<String>,
    pub scope: Cell<Scope>,
    pub index: RefCell<Option<Arc<Index>>>,
    pub renaming: RefCell<Option<PathBuf>>,
    pub after_load: RefCell<Option<String>>,
    pub status: RefCell<String>,
    show_hidden: Cell<bool>,
    load_id: Cell<u64>,
    loading: Cell<bool>,
    /// The folder changed at a moment when the list had to stay still.
    stale: Cell<bool>,
    index_cancel: RefCell<Option<Arc<AtomicBool>>>,
    pub search_cancel: RefCell<Option<Arc<AtomicBool>>>,
    type_ahead: RefCell<(String, Option<Instant>)>,
    reveal_on_wake: RefCell<Reveal>,
    anchor: Cell<usize>,
    /// Where the cursor was before its row went away, so the arrow keys carry on from there.
    last_row: Cell<usize>,
    /// Off after a delete or refresh: picking a new row then could aim the next Delete at it.
    pub pick_first_hit: Cell<bool>,
    watch: RefCell<Option<(PathBuf, Watch)>>,
    sizes: RefCell<HashMap<String, u64>>,
    sizes_cancel: RefCell<Option<Arc<AtomicBool>>>,
    marquee_base: RefCell<Vec<usize>>,
    /// Pressing one of several selected rows may start a drag of all of them, so the
    /// selection shrinks to that row only when the button comes up.
    shrink_to: Cell<Option<usize>>,
    icon_threads: Cell<bool>,
    pub git_busy: Cell<bool>,
    pub git_again: Cell<bool>,
    pub branch: RefCell<String>,
}

pub fn drive_letter(path: &Path) -> Option<char> {
    match path.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_uppercase() as char),
            _ => None,
        },
        _ => None,
    }
}

impl Pane {
    pub fn new(win: &Explorer, side: usize, tabs: Vec<PathBuf>, active: usize, tags: Rc<RefCell<Tags>>) -> Pane {
        let ui = PaneUi { win: win.clone_strong(), right: side == 1 };
        let rows = Rc::new(Rows::new(tags));
        ui.set_rows(ModelRc::from(rows.clone()));
        Pane {
            side,
            ui,
            rows,
            active: Cell::new(active.min(tabs.len().saturating_sub(1))),
            tabs: RefCell::new(tabs.into_iter().map(Tab::new).collect()),
            listing: RefCell::default(),
            query: RefCell::default(),
            scope: Cell::default(),
            index: RefCell::default(),
            renaming: RefCell::default(),
            after_load: RefCell::default(),
            status: RefCell::default(),
            show_hidden: Cell::new(false),
            load_id: Cell::new(0),
            loading: Cell::new(false),
            stale: Cell::new(false),
            index_cancel: RefCell::default(),
            search_cancel: RefCell::default(),
            type_ahead: RefCell::default(),
            reveal_on_wake: RefCell::new(Reveal::Top),
            anchor: Cell::new(0),
            last_row: Cell::new(0),
            pick_first_hit: Cell::new(true),
            watch: RefCell::default(),
            sizes: RefCell::default(),
            sizes_cancel: RefCell::default(),
            marquee_base: RefCell::default(),
            shrink_to: Cell::new(None),
            icon_threads: Cell::new(false),
            git_busy: Cell::new(false),
            git_again: Cell::new(false),
            branch: RefCell::default(),
        }
    }

    fn start_icon_threads(&self) {
        if self.icon_threads.replace(true) {
            return;
        }
        for _ in 0..ICON_THREADS {
            let (queue, side) = (self.rows.queue(), self.side);
            std::thread::spawn(move || {
                shell::init_thread();
                loop {
                    let key = queue.next();
                    let icon = if key.px == 0 { shell::path_icon(&key.path) } else { shell::thumbnail(&key.path, key.px) };
                    on_ui_thread(move |app| app.panes[side].rows.icon_ready(key, icon));
                }
            });
        }
    }

    pub fn is_active(&self) -> bool {
        self.ui.win.get_active_pane() == self.side as i32
    }

    pub fn visible(&self) -> bool {
        self.side == 0 || self.ui.win.get_split()
    }

    /// Nothing when the pane was closed. Work that began before then can still come back to it.
    pub fn path(&self) -> PathBuf {
        self.tabs.borrow().get(self.active.get()).map(|t| t.path.clone()).unwrap_or_default()
    }

    fn is_closed(&self) -> bool {
        self.tabs.borrow().is_empty()
    }

    /// The rows are deleted items, which can only be restored. A search in other places can still list normal files here.
    pub fn in_bin(&self) -> bool {
        is_bin(&self.path()) && self.rows.items().iter().all(|i| i.bin.is_some())
    }

    /// As (place in the bin, old place).
    pub fn deleted(&self) -> Vec<(PathBuf, PathBuf)> {
        let items = self.rows.items();
        self.rows.selected().into_iter().filter_map(|i| Some((items[i].bin.clone()?, self.rows.path(i)?))).collect()
    }

    pub fn searching(&self) -> bool {
        !self.query.borrow().trim().is_empty()
    }

    pub fn note(&self, text: impl AsRef<str>) {
        *self.status.borrow_mut() = text.as_ref().to_owned();
        if self.is_active() {
            self.ui.win.set_status(text.as_ref().into());
        }
    }

    pub fn selected(&self) -> Option<usize> {
        usize::try_from(self.ui.get_selected()).ok().filter(|&i| i < self.rows.items().len())
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.rows.selected().into_iter().filter_map(|i| self.rows.path(i)).collect()
    }

    fn selected_names(&self) -> Vec<String> {
        let items = self.rows.items();
        self.rows.selected().into_iter().map(|i| items[i].name.clone()).collect()
    }

    fn keep_place(&self) -> Reveal {
        let names = self.selected_names();
        if names.is_empty() || self.searching() { Reveal::Keep(self.ui.get_scroll_y()) } else { Reveal::Names(names) }
    }

    pub fn go(&self, path: PathBuf) {
        if self.is_closed() {
            return;
        }
        self.tabs.borrow_mut()[self.active.get()].go(path);
        self.open_location(Reveal::Top);
    }

    pub fn open_location(&self, reveal: Reveal) {
        self.start_icon_threads();
        self.drop_index();
        self.forget_sizes();
        self.rows.set_marks(HashMap::new());
        self.branch.borrow_mut().clear();
        self.query.borrow_mut().clear();
        self.ui.set_searching(false);
        self.update_chrome();
        self.load(reveal, false);
        if self.is_active() {
            self.ui.focus_list();
        }
        if !is_bin(&self.path()) {
            app().remember_folder(self.path());
        }
        app().save_soon();
    }

    /// The tabs, address, search box and status line show whichever pane is active.
    pub fn update_chrome(&self) {
        if !self.is_active() {
            return;
        }
        let win = &self.ui.win;
        let tabs = self.tabs.borrow();
        let tab = &tabs[self.active.get()];
        let items: Vec<TabItem> = tabs.iter().map(|t| TabItem { title: t.title().into() }).collect();
        win.set_tabs(ModelRc::new(VecModel::from(items)));
        win.set_active_tab(self.active.get() as i32);
        win.set_address(remote::display(&tab.path).into());
        win.set_folder(tab.title().into());
        win.set_can_back(tab.can_go_back());
        win.set_can_forward(tab.can_go_forward());
        win.set_can_up(remote::parent(&tab.path).is_some());
        win.set_query(self.query.borrow().as_str().into());
        win.set_status(self.status.borrow().as_str().into());
        win.set_branch(self.branch.borrow().as_str().into());
        let (scope, place) = match (self.scope.get(), drive_letter(&tab.path)) {
            (Scope::Mine, _) => ("My files".to_owned(), "my files".to_owned()),
            (Scope::Drive, Some(d)) => (format!("Drive {d}:"), format!("Drive {d}:")),
            _ => ("This folder".to_owned(), tab.title()),
        };
        win.set_search_in(place.into());
        win.set_scope(scope.into());
    }

    pub fn load(&self, reveal: Reveal, only_if_changed: bool) {
        if self.is_closed() {
            return;
        }
        let id = self.load_id.get() + 1;
        self.load_id.set(id);
        self.loading.set(true);
        self.stale.set(false);
        let (path, side, show_hidden) = (self.path(), self.side, self.show_hidden.get());
        if is_away(&path) {
            *self.watch.borrow_mut() = None;
            self.note("Connecting\u{2026}");
        } else if self.watch.borrow().as_ref().is_none_or(|(watched, _)| *watched != path) {
            let changed = path.clone();
            let on_change = move || {
                let changed = changed.clone();
                on_ui_thread(move |app| app.panes[side].disk_changed(&changed));
            };
            let watch = if is_bin(&path) { Watch::all(recycle_bin::folders, on_change) } else { Watch::new(&path, on_change) };
            *self.watch.borrow_mut() = Some((path.clone(), watch));
        }
        let (by, ascending) = self.sort();
        self.rows.show_added.set(by == SortBy::Added);
        self.ui.set_sort_column(by as i32);
        self.ui.set_sort_ascending(ascending);
        let sizes = self.sizes.borrow().clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let read = match () {
                () if is_bin(&path) => listing::read_bin(),
                () if is_away(&path) => remote::list(&path, show_hidden),
                () => listing::read(&path, show_hidden),
            };
            let result = read.map(|mut items| {
                listing::fill_sizes(&mut items, &sizes);
                listing::sort(&mut items, by, ascending);
                items
            });
            let took = started.elapsed();
            on_ui_thread(move |app| {
                let pane = &app.panes[side];
                if pane.load_id.get() != id {
                    return;
                }
                pane.loading.set(false);
                if !(only_if_changed && result.as_ref().is_ok_and(|items| *items == **pane.listing.borrow())) {
                    pane.show_listing(result, took, reveal);
                }
                pane.read_git();
                pane.catch_up();
                if !app.focused.get() {
                    app.check_idle();
                }
            });
        });
    }

    fn disk_changed(&self, path: &Path) {
        if path == self.path() {
            self.stale.set(true);
            self.catch_up();
        }
    }

    pub fn catch_up(&self) {
        let app = app();
        let must_wait = self.loading.get() || self.renaming.borrow().is_some() || self.searching() || app.busy() || app.asleep.get();
        if self.stale.get() && !must_wait {
            self.load(Reveal::Same, true);
        }
    }

    fn show_listing(&self, result: std::io::Result<Vec<Item>>, took: Duration, reveal: Reveal) {
        let (items, error) = match result {
            Ok(items) => (items, None),
            Err(e) => (Vec::new(), Some(format!("Can't open this folder. {e}"))),
        };
        metrics::report("list", format!("{} items {:.1} ms", items.len(), took.as_secs_f64() * 1000.0));
        *self.listing.borrow_mut() = Rc::new(items);
        if self.searching() {
            return self.run_search();
        }
        let items = self.listing.borrow().clone();
        let message = error.unwrap_or_else(|| if !items.is_empty() { String::new() } else if is_bin(&self.path()) { "The Recycle Bin is empty".into() } else { "This folder is empty".into() });
        self.ui.set_message(message.into());
        let cursor = self.selected().map(|i| self.rows.items()[i].name.clone());
        let (before, scroll) = (self.selected_names(), self.ui.get_scroll_y());
        self.show_rows(items.clone());
        let find = |names: Vec<String>| -> Vec<usize> {
            let names: HashSet<String> = names.into_iter().collect();
            (0..items.len()).filter(|&i| names.contains(&items[i].name)).collect()
        };
        match reveal {
            Reveal::Top => {}
            Reveal::Names(names) => {
                let rows = find(names);
                if let Some(&first) = rows.first() {
                    self.select(first);
                    self.rows.select(rows);
                }
            }
            Reveal::Rename(name) => {
                if let Some(i) = items.iter().position(|item| item.name == name) {
                    self.select(i);
                    self.start_rename();
                }
            }
            Reveal::Keep(y) => self.ui.set_scroll_y(y),
            Reveal::Same => {
                self.rows.select(find(before));
                if let Some(row) = cursor.and_then(|name| items.iter().position(|i| i.name == name)) {
                    self.anchor.set(row);
                    self.ui.set_selected(row as i32);
                }
                self.ui.set_scroll_y(scroll);
            }
        }
        self.selection_changed();
        self.say_after_load();
        self.measure_folders();
    }

    pub fn say_after_load(&self) {
        if let Some(said) = self.after_load.borrow_mut().take().filter(|s| !s.is_empty()) {
            self.note(said);
        }
    }

    pub fn show_rows(&self, items: Rc<Vec<Item>>) {
        self.stop_rename();
        self.shrink_to.set(None);
        if let Some(row) = self.selected() {
            self.last_row.set(row);
        }
        self.rows.set(self.path(), items);
        self.ui.set_bin(self.in_bin());
        self.ui.set_scroll_y(0.0);
        self.ui.set_selected(-1);
    }

    pub fn selection_changed(&self) {
        let selected = self.rows.selected();
        self.ui.set_selection_count(selected.len() as i32);
        let items = self.rows.items();
        let only = if let [row] = selected[..] { Some(&items[row]) } else { None };
        let archive = only.filter(|i| !i.is_dir && unpack::is_archive(&i.name));
        let folder = archive.and_then(|i| Some(unpack::folder_for(Path::new(&i.name)).file_name()?.to_string_lossy().into_owned()));
        self.ui.set_zip_folder(folder.map(|name| short(&name, 32)).unwrap_or_default().into());
        self.ui.set_folder_selected(only.is_some_and(|i| i.is_dir));
        let file_here = only.filter(|i| !i.is_dir && !remote::is_away(&self.path()));
        self.ui.set_program_selected(file_here.is_some_and(|i| verbs::is_program(&i.name)));
        self.ui.set_picture_selected(file_here.is_some_and(|i| verbs::is_picture(&i.name)));
        if self.searching() {
            if let Some(path) = only.filter(|i| i.note.is_some()).and_then(|_| self.rows.path(selected[0])) {
                self.note(path.to_string_lossy());
            }
            return;
        }
        let status = if selected.is_empty() {
            count(items.len(), "item")
        } else {
            let size: u64 = selected.iter().map(|&i| items[i].size).sum();
            let size = if size > 0 { format!(", {}", shell::format_size(size)) } else { String::new() };
            format!("{}, {} selected{size}", count(items.len(), "item"), selected.len())
        };
        self.note(status);
    }

    pub fn refresh(&self, only_if_changed: bool) {
        if !only_if_changed {
            self.pick_first_hit.set(false);
            self.drop_index();
        }
        self.load(if only_if_changed { Reveal::Same } else { self.keep_place() }, only_if_changed);
    }

    pub fn select(&self, row: usize) {
        self.anchor.set(row);
        self.rows.select([row]);
        self.move_cursor(row);
    }

    fn select_to(&self, row: usize) {
        let anchor = self.anchor.get().min(self.rows.items().len().saturating_sub(1));
        self.rows.select(anchor.min(row)..=anchor.max(row));
        self.move_cursor(row);
    }

    fn move_cursor(&self, row: usize) {
        self.ui.set_selected(row as i32);
        self.ui.reveal(row as i32);
        self.selection_changed();
    }

    /// The name box is gone once its row is scrolled away, and then it can't say that it lost the keyboard.
    fn end_lost_rename(&self) {
        const TIME_FOR_THE_BOX: Duration = Duration::from_millis(50);
        if self.renaming.borrow().is_none() {
            return;
        }
        let (side, id) = (self.side, self.ui.get_rename_id());
        Timer::single_shot(TIME_FOR_THE_BOX, move || {
            with_app(|app| {
                let pane = &app.panes[side];
                if pane.renaming.borrow().is_some() && pane.ui.get_rename_id() == id {
                    pane.stop_rename();
                }
            })
        });
    }

    pub fn press_row(&self, row: usize, ctrl: bool, shift: bool, right: bool) {
        self.end_lost_rename();
        self.shrink_to.set(None);
        if row >= self.rows.items().len() {
            return;
        }
        if self.rows.is_selected(row) && (right || !(ctrl || shift)) {
            self.move_cursor(row);
            self.shrink_to.set((!right).then_some(row));
        } else if shift {
            self.select_to(row);
        } else if ctrl {
            let mut rows = self.rows.selected();
            match rows.iter().position(|&r| r == row) {
                Some(i) => drop(rows.remove(i)),
                None => rows.push(row),
            }
            self.rows.select(rows);
            self.anchor.set(row);
            self.move_cursor(row);
        } else {
            self.select(row);
        }
    }

    pub fn release_row(&self, row: usize) {
        if self.shrink_to.take() == Some(row) && row < self.rows.items().len() {
            self.select(row);
        }
    }

    pub fn press_empty(&self, ctrl: bool) {
        self.end_lost_rename();
        *self.marquee_base.borrow_mut() = if ctrl { self.rows.selected() } else { Vec::new() };
        if !ctrl {
            self.select_none();
        }
    }

    pub fn marquee(&self, lines: (i32, i32), columns: (i32, i32)) {
        let (total, width) = (self.rows.items().len(), self.ui.get_columns().max(1) as usize);
        let last_line = (lines.1.max(0) as usize).min(total / width);
        let mut rows = self.marquee_base.borrow().clone();
        for line in lines.0.max(0) as usize..=last_line {
            rows.extend((columns.0.max(0)..=columns.1).map(|c| line * width + c as usize).filter(|&r| r < total));
        }
        self.rows.select(rows);
        if let Some(&last) = self.rows.selected().last() {
            self.anchor.set(last);
            self.ui.set_selected(last as i32);
        }
        self.selection_changed();
    }

    fn select_none(&self) {
        self.rows.select([]);
        self.ui.set_selected(-1);
        self.selection_changed();
    }

    pub fn select_all(&self) {
        self.rows.select(0..self.rows.items().len());
        self.selection_changed();
    }

    pub fn set_view(&self, view: i32) {
        let view = view.clamp(0, THUMBNAIL_SIZES.len() as i32 - 1);
        self.ui.set_view(view);
        let scale = self.ui.win.window().scale_factor();
        self.rows.set_icon_px((THUMBNAIL_SIZES[view as usize] * scale).round() as u32);
        self.ui.set_scroll_y(0.0);
        let side = self.side;
        Timer::single_shot(Duration::ZERO, move || {
            let app = app();
            let pane = &app.panes[side];
            if let Some(row) = pane.selected() {
                pane.ui.reveal(row as i32);
            }
        });
    }

    pub fn open_selected(&self) {
        match self.rows.selected()[..] {
            [] => {}
            [row] => self.open_row(row),
            ref rows if rows.len() > MAX_OPEN => self.note(format!("Select {MAX_OPEN} or fewer items to open them together")),
            ref rows => {
                let targets: Vec<(PathBuf, bool)> =
                    rows.iter().filter_map(|&i| Some((self.rows.path(i)?, self.rows.items()[i].is_dir))).collect();
                for (path, is_dir) in targets {
                    match is_dir {
                        true => self.new_tab(path),
                        false if is_away(&path) => app().start(Job::Fetch(path)),
                        false => open_file(path),
                    }
                }
            }
        }
    }

    pub fn open_row(&self, row: usize) {
        if self.in_bin() {
            return self.note(IN_BIN);
        }
        let Some(path) = self.rows.path(row) else { return };
        match self.rows.items()[row].is_dir {
            true => self.go(path),
            false if is_away(&path) => app().start(Job::Fetch(path)),
            false => open_file(path),
        }
    }

    pub fn open_in_tab(&self, row: usize) {
        if self.in_bin() {
            return self.note(IN_BIN);
        }
        let Some(path) = self.rows.path(row) else { return };
        let is_dir = self.rows.items()[row].is_dir;
        let folder = if is_dir { Some(path) } else { path.parent().map(Path::to_path_buf) };
        if let Some(folder) = folder {
            self.new_tab(folder);
        }
    }

    pub fn new_tab(&self, path: PathBuf) {
        self.tabs.borrow_mut().push(Tab::new(path));
        self.active.set(self.tabs.borrow().len() - 1);
        self.open_location(Reveal::Top);
    }

    pub fn select_tab(&self, i: usize) {
        if i < self.tabs.borrow().len() && i != self.active.get() {
            self.active.set(i);
            self.open_location(Reveal::Top);
        }
    }

    pub fn show_tab(&self, i: usize, reveal: Reveal) {
        let here = i == self.active.replace(i) && !self.searching();
        if !here || !matches!(reveal, Reveal::Top) {
            self.open_location(reveal);
        }
    }

    /// The caller handles closing the last tab.
    pub fn close_tab(&self, i: usize) {
        self.tabs.borrow_mut().remove(i);
        let active = self.active.get();
        if i == active {
            self.active.set(active.min(self.tabs.borrow().len() - 1));
            return self.open_location(Reveal::Top);
        }
        if i < active {
            self.active.set(active - 1);
        }
        self.update_chrome();
        app().save_soon();
    }

    fn sort(&self) -> (SortBy, bool) {
        app().settings.borrow().sort(&self.path())
    }

    pub fn sort_by(&self, column: i32) {
        if self.searching() {
            return;
        }
        let by = SortBy::ALL[column as usize];
        let (current, ascending) = self.sort();
        let ascending = if by == current { !ascending } else { by == SortBy::Name };
        app().change_settings(|s| s.set_sort(self.path(), (by, ascending)));
        self.refresh(false);
    }

    pub fn toggle_hidden(&self) {
        self.show_hidden.set(!self.show_hidden.get());
        self.refresh(false);
    }

    pub fn forget_sizes(&self) {
        self.sizes.borrow_mut().clear();
        if let Some(cancel) = self.sizes_cancel.borrow_mut().take() {
            cancel.store(true, Relaxed);
        }
    }

    pub fn measure_folders(&self) {
        if is_away(&self.path()) || is_bin(&self.path()) || !self.ui.win.get_show_sizes() || self.sizes_cancel.borrow().is_some() {
            return;
        }
        let known = self.sizes.borrow();
        let folders: Vec<String> =
            self.listing.borrow().iter().filter(|i| i.is_dir && !known.contains_key(&i.name)).map(|i| i.name.clone()).collect();
        drop(known);
        if folders.is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *self.sizes_cancel.borrow_mut() = Some(cancel.clone());
        let (base, side) = (self.path(), self.side);
        std::thread::spawn(move || {
            let mut found = Vec::new();
            let mut sent = Instant::now();
            let last = folders.len() - 1;
            for (i, name) in folders.into_iter().enumerate() {
                let size = sizes::folder_size(&base.join(&name), &cancel);
                if cancel.load(Relaxed) {
                    return;
                }
                found.push((name, size));
                if i == last || sent.elapsed() > SIZES_EVERY {
                    sent = Instant::now();
                    let (batch, cancel) = (std::mem::take(&mut found), cancel.clone());
                    on_ui_thread(move |app| {
                        if !cancel.load(Relaxed) {
                            app.panes[side].sizes_found(batch, i == last);
                        }
                    });
                }
            }
        });
    }

    fn sizes_found(&self, batch: Vec<(String, u64)>, done: bool) {
        self.sizes.borrow_mut().extend(batch);
        let mut items = Vec::clone(&self.listing.borrow());
        listing::fill_sizes(&mut items, &self.sizes.borrow());
        let items = Rc::new(items);
        *self.listing.borrow_mut() = items.clone();
        if !self.searching() {
            self.rows.update(items);
        }
        if done {
            *self.sizes_cancel.borrow_mut() = None;
            if self.sort().0 == SortBy::Size && !self.searching() && self.renaming.borrow().is_none() {
                self.load(Reveal::Same, false);
            } else {
                self.measure_folders();
            }
        }
    }

    pub fn drop_index(&self) {
        self.stop_search();
        *self.index.borrow_mut() = None;
        if let Some(cancel) = self.index_cancel.borrow_mut().take() {
            cancel.store(true, Relaxed);
        }
    }

    pub fn query_changed(&self, query: &str) {
        *self.query.borrow_mut() = query.to_owned();
        self.pick_first_hit.set(true);
        if self.searching() {
            return self.run_search();
        }
        self.drop_index();
        self.ui.set_searching(false);
        let items = self.listing.borrow().clone();
        self.show_listing(Ok(Rc::unwrap_or_clone(items)), Duration::ZERO, Reveal::Top);
        self.catch_up();
    }

    pub fn run_search(&self) {
        self.ui.set_searching(true);
        if !self.pick_first_hit.get() {
            self.select_none();
        }
        if let Some(color) = self.query.borrow().trim().strip_prefix("tag:") {
            let color = crate::marks::color_number(color.trim());
            let paths = color.map(|c| self.rows.tags.borrow().with(c)).unwrap_or_default();
            self.note(if color.is_some() { count(paths.len(), "tagged item") } else { "Colors: red, orange, yellow, green, blue, purple".into() });
            return self.show_paths(paths);
        }
        if self.scope.get() == Scope::Mine {
            return self.search_my_files();
        }
        if is_away(&self.path()) || is_bin(&self.path()) {
            let terms: Vec<String> = self.query.borrow().to_lowercase().split_whitespace().map(str::to_owned).collect();
            let fits = |i: &&Item| searchmate_core::score_name(&i.name.to_lowercase(), &terms) > 0;
            let items: Vec<Item> = self.listing.borrow().iter().filter(fits).cloned().collect();
            self.note(format!("{} in this folder", count(items.len(), "result")));
            return self.show_results(items);
        }
        let drive = Some(self.scope.get()).filter(|s| *s == Scope::Drive).and_then(|_| drive_letter(&self.path()));
        let index = match drive {
            Some(letter) => app().drive_index(letter),
            None => self.index.borrow().clone(),
        };
        let Some(index) = index else {
            match drive {
                Some(letter) => self.note(format!("Reading drive {letter}:\u{2026}")),
                None => {
                    self.note("Indexing this folder\u{2026}");
                    self.start_index();
                }
            }
            return;
        };
        self.search_index(index, Query::parse(&self.query.borrow()));
    }

    fn search_my_files(&self) {
        let (query, side) = (self.query.borrow().clone(), self.side);
        std::thread::spawn(move || {
            let index = drives::my_files(&query);
            on_ui_thread(move |app| {
                let pane = &app.panes[side];
                if pane.scope.get() == Scope::Mine && *pane.query.borrow() == query {
                    pane.search_index(index, Query::parse(&query));
                }
            });
        });
    }

    fn start_index(&self) {
        if self.index_cancel.borrow().is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *self.index_cancel.borrow_mut() = Some(cancel.clone());
        let (root, side) = (self.path(), self.side);
        std::thread::spawn(move || {
            let index = Index::build_filtered(&[root], Filter::AllFiles, &cancel);
            on_ui_thread(move |app| {
                if cancel.load(Relaxed) {
                    return;
                }
                metrics::report("index", format!("{} files {} ms", index.entries.len(), index.build_time.as_millis()));
                let pane = &app.panes[side];
                *pane.index.borrow_mut() = Some(Arc::new(index));
                *pane.index_cancel.borrow_mut() = None;
                if pane.searching() {
                    pane.run_search();
                }
            });
        });
    }

    pub fn travel(&self, step: fn(&mut Tab) -> bool) {
        let from = self.path();
        let moved = step(&mut self.tabs.borrow_mut()[self.active.get()]);
        if moved {
            self.open_location(Reveal::Names(vec![tab::title(&from)]));
        }
    }

    pub fn go_up(&self) {
        let path = self.path();
        if let Some(parent) = remote::parent(&path) {
            self.tabs.borrow_mut()[self.active.get()].go(parent.to_path_buf());
            self.open_location(Reveal::Names(vec![tab::title(&path)]));
        }
    }

    pub fn go_to(&self, text: &str) {
        let text = text.trim().trim_matches('"').to_owned();
        if text.is_empty() {
            return self.update_chrome();
        }
        if text.eq_ignore_ascii_case(BIN_NAME) {
            return self.go(BIN.into());
        }
        let text = if text.len() == 2 && text.ends_with(':') { format!("{text}\\") } else { text };
        let side = self.side;
        if is_away(Path::new(&text)) {
            self.note("Connecting\u{2026}");
            std::thread::spawn(move || {
                let path = remote::resolve(&text);
                on_ui_thread(move |app| app.panes[side].go(path));
            });
            return;
        }
        std::thread::spawn(move || {
            let path = fileops::exact(Path::new(&text));
            let file_name = path.is_file().then(|| tab::title(&path));
            on_ui_thread(move |app| {
                let pane = &app.panes[side];
                match (file_name, path.parent()) {
                    (Some(name), Some(parent)) if !pane.is_closed() => {
                        pane.tabs.borrow_mut()[pane.active.get()].go(parent.to_path_buf());
                        pane.open_location(Reveal::Names(vec![name]));
                    }
                    _ => pane.go(path),
                }
            });
        });
    }

    pub fn move_by_key(&self, step: Step, extend: bool) {
        let rows = self.rows.items().len();
        let columns = self.ui.get_columns().max(1) as usize;
        let page = self.ui.get_page_rows().max(1) as usize * columns;
        let (at, start) = (self.selected(), self.last_row.get());
        let target = match step {
            Step::Down => at.map_or(start, |i| i + columns),
            Step::Up => at.map_or(start, |i| i.checked_sub(columns).unwrap_or(i)),
            Step::Right => at.map_or(start, |i| i + 1),
            Step::Left => at.map_or(start, |i| i.saturating_sub(1)),
            Step::PageDown => at.unwrap_or(0) + page,
            Step::PageUp => at.unwrap_or(0).saturating_sub(page),
            Step::Home => 0,
            Step::End => usize::MAX,
        };
        if rows > 0 {
            let target = target.min(rows - 1);
            if extend { self.select_to(target) } else { self.select(target) }
        }
    }

    pub fn typing_a_name(&self) -> bool {
        let typed = self.type_ahead.borrow();
        !typed.0.is_empty() && typed.1.is_some_and(|t| t.elapsed() <= TYPE_AHEAD_GAP)
    }

    pub fn jump_to_typed(&self, text: &str) -> bool {
        let printable = text.chars().next().is_some_and(|c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c));
        if !printable {
            return false;
        }
        if !self.typing_a_name() {
            self.type_ahead.borrow_mut().0.clear();
        }
        let mut typed = self.type_ahead.borrow_mut();
        typed.0.push_str(&text.to_lowercase());
        typed.1 = Some(Instant::now());
        let items = self.rows.items();
        let starts_with = |i: &usize, prefix: &str| items[*i].name.to_lowercase().starts_with(prefix);
        let first = typed.0.chars().next().unwrap_or_default();
        let found = (0..items.len()).find(|i| starts_with(i, &typed.0)).or_else(|| {
            let after = self.selected().map_or(0, |i| i + 1);
            let repeated = typed.0.chars().all(|c| c == first);
            (after..items.len()).chain(0..after.min(items.len())).find(|i| repeated && starts_with(i, &first.to_string()))
        });
        if let Some(i) = found {
            self.select(i);
        }
        true
    }

    pub fn after_change(&self, reveal: Reveal, said: &str) {
        *self.after_load.borrow_mut() = Some(said.to_owned());
        self.pick_first_hit.set(false);
        self.drop_index();
        self.load(reveal, false);
    }

    pub fn sleep(&self) {
        if self.is_closed() {
            return;
        }
        *self.reveal_on_wake.borrow_mut() = self.keep_place();
        self.release();
    }

    /// Frees everything this pane shows. `load` brings it back.
    pub fn release(&self) {
        self.stop_rename();
        self.load_id.set(self.load_id.get() + 1);
        self.loading.set(false);
        *self.watch.borrow_mut() = None;
        self.drop_index();
        self.forget_sizes();
        self.rows.release();
        *self.listing.borrow_mut() = Rc::default();
    }

    pub fn wake(&self) {
        if self.visible() {
            let reveal = std::mem::replace(&mut *self.reveal_on_wake.borrow_mut(), Reveal::Top);
            self.load(reveal, false);
        }
    }
}

pub enum Step {
    Down,
    Up,
    Left,
    Right,
    PageDown,
    PageUp,
    Home,
    End,
}

fn open_file(path: PathBuf) {
    if !actions::open(&path.to_string_lossy()) {
        return app().note(fileops::ODD_NAME);
    }
    app().used(path);
}

fn short(name: &str, most: usize) -> String {
    if name.chars().count() <= most { name.to_owned() } else { name.chars().take(most - 1).chain(['\u{2026}']).collect() }
}
