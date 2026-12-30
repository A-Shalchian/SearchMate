#![windows_subsystem = "windows"]

mod bar;
mod bulk_panel;
mod drives;
mod drop;
mod files;
mod find;
mod highlight;
mod listing;
mod look;
mod marks;
mod palette;
mod pane;
mod pane_ui;
mod preview;
mod remote;
mod report;
mod rows;
mod settings;
mod smooth;
mod settings_window;
#[cfg(feature = "shots")]
mod shots;
mod space_map;
mod tab;
mod viewer;
mod pdf;

use pane::{Pane, Reveal, Step};
use drives::Scope;
use searchmate_core::fileops::{self, Mode};
use searchmate_core::inbox::{self, Ask, Inbox, Start};
use searchmate_core::{actions, inside, dragdrop, drive, glass, icon::Rgba, idle, letters, menus, metrics, places, recycle_bin, shell, system, verbs, winmenu, work};
use settings::Settings;
use slint::platform::Key;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::{MouseScrollDelta, WindowEvent}};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, Timer, VecModel};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tab::Tab;

slint::include_modules!();

const NEW_WINDOW: &str = "--new-window";
const CLOSE_TIME: Duration = Duration::from_secs(2);
const MINIMIZED_DELAY: Duration = Duration::from_secs(2);
const UNFOCUSED_DELAY: Duration = Duration::from_secs(10);
const SAVE_DELAY: Duration = Duration::from_millis(800);

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

fn with_app(f: impl FnOnce(&Rc<App>)) {
    if let Some(app) = APP.with_borrow(|a| a.clone()) {
        f(&app);
    }
}

fn app() -> Rc<App> {
    APP.with_borrow(|a| a.clone()).expect("the app is set before any pane is used")
}

fn on_ui_thread(f: impl FnOnce(&Rc<App>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

struct App {
    ui: Explorer,
    panes: [Pane; 2],
    places: RefCell<Vec<PathBuf>>,
    files: files::Files,
    drives: drives::Drives,
    settings: RefCell<Settings>,
    /// Off when the window was opened for one folder, which should not replace the saved tabs.
    keep_tabs: bool,
    /// Only the first window has it. Folders opened from other apps arrive here.
    inbox: RefCell<Option<Inbox>>,
    look: Cell<Option<look::Look>>,
    save_id: Cell<u64>,
    preview_id: preview::Newest,
    preview_turn: preview::Newest,
    places_id: Cell<u64>,
    bulk: RefCell<Vec<(PathBuf, bool)>>,
    palette: RefCell<Vec<palette::Choice>>,
    opening: RefCell<Option<palette::Opening>>,
    player: RefCell<Option<searchmate_core::play::Player>>,
    map: space_map::Map,
    report: report::Report,
    tags: Rc<RefCell<searchmate_core::tags::Tags>>,
    phones: RefCell<Vec<String>>,
    dragging: Cell<bool>,
    /// Whether Space shows a file large, and what does it. Tests put their own here.
    large_preview: Cell<fn() -> bool>,
    show_large: Cell<fn(&Path) -> std::io::Result<()>>,
    idle_id: Cell<u64>,
    focused: Cell<bool>,
    asleep: Cell<bool>,
    ctrl_held: Cell<bool>,
    wheel: Cell<f64>,
}

impl App {
    fn pane(&self) -> &Pane {
        &self.panes[self.ui.get_active_pane() as usize]
    }

    fn activate(&self, side: usize) -> &Pane {
        if self.ui.get_active_pane() != side as i32 {
            self.pane().stop_rename();
            self.ui.set_active_pane(side as i32);
            self.pane().update_chrome();
        }
        self.pane()
    }

    fn toggle_split(&self) {
        let split = !self.ui.get_split();
        let right = &self.panes[1];
        if split {
            if right.tabs.borrow().is_empty() {
                right.tabs.borrow_mut().push(Tab::new(self.pane().path()));
            }
            self.ui.set_split(true);
            right.set_view(self.pane().ui.get_view());
            right.open_location(Reveal::Top);
        } else {
            self.activate(0);
            self.ui.set_split(false);
            right.release();
        }
        self.pane().ui.focus_list();
        self.save_soon();
    }

    fn close_tab(&self, i: usize) {
        let pane = self.pane();
        if pane.tabs.borrow().len() > 1 {
            return pane.close_tab(i);
        }
        if !self.ui.get_split() {
            return self.quit();
        }
        if pane.side == 0 {
            let (left, right) = (&self.panes[0], &self.panes[1]);
            left.tabs.swap(&right.tabs);
            left.active.set(right.active.get());
            left.open_location(Reveal::Top);
        }
        self.toggle_split();
        self.panes[1].tabs.borrow_mut().clear();
        self.panes[1].active.set(0);
    }

    /// Another app, Win+E or the search bar asks for a folder while this window is open.
    fn arrive(&self, ask: Ask) {
        let in_front = self.focused.get() && !self.minimized();
        self.wake();
        self.stay_open();
        if self.ui.get_preview_open() {
            self.toggle_preview();
        }
        if self.ui.get_palette_open() {
            self.close_palette();
        }
        self.close_map();
        match ask {
            Ask::Folder(folder) => self.show_tab(folder, Reveal::Top),
            Ask::File(file) => {
                if let Some(folder) = file.parent() {
                    self.show_tab(folder.into(), Reveal::Names(vec![tab::title(&file)]));
                }
            }
            Ask::Nothing if in_front => self.pane().new_tab(dirs::home_dir().unwrap_or_else(|| "C:\\".into())),
            Ask::Nothing => {}
        }
        glass::bring_forward(self.window_handle());
    }

    /// Goes to the tab that has this folder, or opens a new one.
    fn show_tab(&self, folder: PathBuf, reveal: Reveal) {
        let same = |a: &PathBuf| a.to_string_lossy().eq_ignore_ascii_case(&folder.to_string_lossy());
        let order = [self.pane().side, 1 - self.pane().side];
        let open = order
            .into_iter()
            .filter(|&side| self.panes[side].visible())
            .find_map(|side| Some((side, self.panes[side].tabs.borrow().iter().position(|t| same(&t.path))?)));
        match open {
            Some((side, i)) => self.activate(side).show_tab(i, reveal),
            None => {
                self.pane().new_tab(folder);
                self.pane().load(reveal, false);
            }
        }
    }

    fn new_window(&self, path: PathBuf) {
        let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg(NEW_WINDOW).arg(path).spawn());
        if let Err(e) = started {
            self.note(format!("Can't open a new window. {e}"));
        }
    }

    /// Reads the look again, after a change in the settings window or in Windows.
    fn restyle(&self) {
        let look = look::Look::now();
        if self.look.replace(Some(look)) != Some(look) {
            look.paint(self.ui.global::<Theme>());
            self.ui.window().with_winit_window(|w| look.dress(&w));
        }
    }

    fn empty_bin(&self) {
        let owner = self.window_handle();
        std::thread::spawn(move || {
            shell::init_thread();
            recycle_bin::empty(owner);
            on_ui_thread(|app| app.panes.iter().filter(|p| p.visible() && p.in_bin()).for_each(|p| p.refresh(false)));
        });
    }

    fn choose_view(&self, view: i32) {
        self.pane().set_view(view);
        self.change_settings(|s| s.view = self.pane().ui.get_view());
    }

    fn toggle_sizes(&self) {
        let on = !self.ui.get_show_sizes();
        self.ui.set_show_sizes(on);
        for pane in self.panes.iter().filter(|p| p.visible()) {
            if on {
                pane.measure_folders();
            } else {
                pane.forget_sizes();
                pane.refresh(true);
            }
        }
        self.change_settings(|s| s.sizes = on);
    }

    fn save_soon(&self) {
        let id = self.save_id.get() + 1;
        self.save_id.set(id);
        Timer::single_shot(SAVE_DELAY, move || {
            with_app(|app| {
                if app.save_id.get() == id {
                    app.save_now();
                }
            })
        });
    }

    fn save_now(&self) {
        if !self.keep_tabs {
            return;
        }
        self.change_settings(|settings| {
            settings.split = self.ui.get_split();
            for pane in &self.panes {
                settings.tabs[pane.side] = pane.tabs.borrow().iter().map(|t| t.path.clone()).collect();
                settings.active[pane.side] = pane.active.get();
            }
        });
    }

    /// Reads the file again first and saves at once, because other windows use the same file.
    fn change_settings<R>(&self, change: impl FnOnce(&mut Settings) -> R) -> R {
        let mut settings = self.settings.borrow_mut();
        let _saving = searchmate_core::config::Saving::start();
        let known = settings.catch_up(self.keep_tabs);
        let result = change(&mut settings);
        if known {
            settings.save();
        }
        result
    }

    fn pin(&self) {
        let pane = self.pane();
        let Some(path) = pane.selected().and_then(|row| pane.rows.path(row)) else { return };
        self.change_settings(|s| {
            if !s.pins.contains(&path) {
                s.pins.push(path);
            }
        });
        self.load_places();
    }

    pub fn used(&self, path: PathBuf) {
        if !remote::is_away(&path) && self.change_settings(|s| s.use_now(path)) {
            self.load_places();
        }
    }

    fn forget(&self, i: usize) {
        let Some(path) = self.places.borrow().get(i).cloned() else { return };
        self.change_settings(|s| s.used.retain(|p| *p != path));
        self.load_places();
    }

    fn move_place(&self, i: usize, pick: bool) {
        let Some(name) = self.ui.get_places().row_data(i).map(|p| p.label.to_string()) else { return };
        let owner = self.window_handle();
        std::thread::spawn(move || {
            let folder = if pick { shell::pick_folder(owner) } else { None };
            if pick && folder.is_none() {
                return;
            }
            on_ui_thread(move |app| {
                app.change_settings(|s| {
                    s.moved.retain(|(n, _)| *n != name);
                    s.moved.extend(folder.map(|folder| (name, folder)));
                });
                app.load_places();
            });
        });
    }

    fn open_place(&self, i: usize, in_tab: bool) {
        let Some((place, path)) = self.ui.get_places().row_data(i).zip(self.places.borrow().get(i).cloned()) else { return };
        match () {
            () if place.path.is_empty() => {
                let here = self.pane().path();
                self.change_settings(|s| s.pins.push(here));
                self.load_places();
            }
            () if place.file => {
                actions::open(&path.to_string_lossy());
                self.used(path);
            }
            () if in_tab => self.pane().new_tab(path),
            () => self.pane().go(path),
        }
    }

    fn fold(&self, group: &str) {
        let places = self.ui.get_places();
        let folded = !places.iter().any(|p| p.group == group && p.folded);
        self.change_settings(|s| {
            s.folded.retain(|g| g != group);
            if folded {
                s.folded.push(group.into());
            }
        });
        for (i, mut place) in places.iter().enumerate().filter(|(_, p)| p.group == group) {
            place.folded = folded;
            places.set_row_data(i, place);
        }
    }

    fn unpin(&self, i: usize) {
        let Some(path) = self.places.borrow().get(i).cloned() else { return };
        self.change_settings(|s| {
            s.no_bin |= places::is_bin(&path);
            s.pins.retain(|p| *p != path);
        });
        self.load_places();
    }

    fn command(&self, name: &str) {
        let pane = self.pane();
        if remote::is_away(&pane.path()) && matches!(name, "new-file" | "terminal" | "vscode" | "windows-menu" | "windows-explorer" | "open-with" | "run-as-admin" | "shortcut" | "wallpaper" | "properties" | "folder-properties" | "copy-to" | "move-to" | "duplicate") {
            return pane.note("This works only for files on this computer");
        }
        const FOR_FILES: &[&str] = &[
            "open", "cut", "copy", "paste", "rename", "new-folder", "new-file", "duplicate", "copy-to", "move-to", "shortcut", "open-with",
            "run-as-admin", "wallpaper", "properties", "folder-properties", "copy-folder-path", "preview", "zip", "unzip", "unzip-here", "pin",
            "map", "duplicates", "compare", "terminal", "vscode", "windows-menu", "copy-path", "open-in-tab", "open-in-window", "windows-explorer",
        ];
        let tags = name.strip_prefix("tag-").is_some_and(|color| color.parse::<u8>().is_ok());
        if pane.in_bin() && (FOR_FILES.contains(&name) || tags) {
            return pane.note(pane::IN_BIN);
        }
        match name {
            "restore" => {
                let pairs = pane.deleted();
                if !pairs.is_empty() {
                    self.start(files::Job::Restore(pairs));
                }
            }
            "empty-bin" => self.empty_bin(),
            "recycle" if pane.in_bin() => pane.note("It is already in the Recycle Bin"),
            "new-tab" => pane.new_tab(pane.path()),
            "new-window" => self.new_window(pane.path()),
            "back" => pane.travel(Tab::go_back),
            "forward" => pane.travel(Tab::go_forward),
            "up" => pane.go_up(),
            "refresh" => {
                pane.forget_sizes();
                pane.refresh(false);
            }
            "open" => pane.open_selected(),
            "cut" => self.copy_files(true),
            "copy" => self.copy_files(false),
            "paste" => self.paste(),
            "recycle" => self.recycle(),
            "rename" if pane.rows.selected().len() > 1 => self.open_bulk(),
            "rename" => pane.start_rename(),
            "new-folder" => self.new_folder(),
            "new-file" => self.new_file(),
            "duplicate" => self.duplicate(),
            "copy-to" => self.send_to_folder(Mode::Copy),
            "move-to" => self.send_to_folder(Mode::Move),
            "shortcut" => self.create_shortcuts(),
            "open-with" => self.open_with(),
            "open-with-windows" => {
                let file = self.opening.borrow().as_ref().map(|o| o.path.clone());
                self.close_palette();
                if let Some(file) = file {
                    self.with_windows_for(file, "open this", verbs::open_with);
                }
            }
            "run-as-admin" => self.with_windows("run this", verbs::run_as_admin),
            "wallpaper" => self.with_windows("use this picture", |path, _| verbs::set_wallpaper(path)),
            "properties" | "folder-properties" => {
                let selected = if name == "properties" { pane.selected_paths().into_iter().next() } else { None };
                if !verbs::properties(&selected.unwrap_or_else(|| pane.path()), self.window_handle()) {
                    pane.note("Can't show the properties");
                }
            }
            "copy-folder-path" => actions::copy_path(&pane.path().to_string_lossy()),
            "copy-name" => {
                let names: Vec<String> = pane.selected_paths().iter().map(|p| tab::title(p)).collect();
                if !names.is_empty() {
                    actions::copy_path(&names.join("\r\n"));
                }
            }
            "undo" => self.undo(),
            "cancel" => self.cancel_job(),
            "select-all" => pane.select_all(),
            "split" => self.toggle_split(),
            "folder-sizes" => self.toggle_sizes(),
            "scope" => self.toggle_drive_scope(),
            "scope-folder" => self.set_scope(Scope::Folder),
            "scope-mine" => self.set_scope(Scope::Mine),
            "scope-drive" => self.set_scope(Scope::Drive),
            "preview" => self.toggle_preview(),
            "zip" => self.zip(),
            "unzip" => self.unzip(false),
            "unzip-here" => self.unzip(true),
            "sort-added" => self.pane().sort_by(3),
            "pin" => self.pin(),
            "pin-bin" => {
                self.change_settings(|s| s.no_bin = false);
                self.load_places();
            }
            "play" => self.play_or_pause(),
            "next-page" => self.turn_page(1),
            "previous-page" => self.turn_page(-1),
            "map" => self.open_map(),
            "map-up" => self.map_up(),
            "map-list" => self.map_to_list(),
            "map-close" => self.close_map(),
            "duplicates" => self.find_duplicates(),
            "compare" => self.compare_panes(),
            "report-close" => self.close_report(),
            "report-keep-one" => self.keep_one(),
            "report-apply" => self.apply_report(),
            "server" => self.ask_for_server(),
            "palette" => self.open_palette(),
            "settings" => {
                if let Err(e) = system::open_settings() {
                    pane.note(format!("Can't open the settings. {e}"));
                }
            }
            "palette-close" => self.close_palette(),
            "search-inside" => pane.search_inside(),
            "hidden" => pane.toggle_hidden(),
            "main-explorer" => self.toggle_main_explorer(),
            "terminal" | "vscode" => {
                let path = pane.selected().and_then(|row| pane.rows.path(row)).unwrap_or_else(|| pane.path());
                let path = path.to_string_lossy();
                if !(if name == "terminal" { actions::open_terminal(&path) } else { actions::open_in_vscode(&path) }) {
                    pane.note(fileops::ODD_NAME);
                }
            }
            "bulk-close" => self.close_bulk(),
            "bulk-apply" => self.apply_bulk(),
            "windows-menu" => {
                let paths = pane.selected_paths();
                if paths.iter().any(|p| fileops::misread(p)) {
                    pane.note(fileops::ODD_NAME);
                } else if !paths.is_empty() && winmenu::open(&paths).is_err() {
                    pane.note("Can't open the Windows menu");
                }
            }
            "copy-path" => {
                let paths: Vec<String> = pane.selected_paths().iter().map(|p| p.to_string_lossy().into_owned()).collect();
                if !paths.is_empty() {
                    actions::copy_path(&paths.join("\r\n"));
                }
            }
            _ => {
                if let Some(color) = name.strip_prefix("tag-show-").and_then(|c| c.parse().ok()) {
                    return self.show_tagged(color);
                }
                if let Some(color) = name.strip_prefix("tag-").and_then(|c| c.parse().ok()) {
                    return self.tag_selected(color);
                }
                if let Some(view) = name.strip_prefix("view-").and_then(|v| v.parse().ok()) {
                    return self.choose_view(view);
                }
                let Some(row) = pane.selected() else { return };
                let Some(path) = pane.rows.path(row) else { return };
                let path = path.to_string_lossy();
                match name {
                    "open-in-tab" => pane.open_in_tab(row),
                    "open-in-window" => self.new_window(PathBuf::from(&*path)),
                    "windows-explorer" => actions::show_in_explorer(&path),
                    _ => {}
                }
            }
        }
    }

    /// `field` says what has the keyboard: 0 the list, 1 search, 2 address, 3 a rename box, 4 bulk rename, 5 preview, 6 the command palette, 7 the disk space map, 8 duplicates or folder differences.
    fn key(&self, text: &str, ctrl: bool, shift: bool, alt: bool, field: i32) -> bool {
        let is = |k: Key| text == SharedString::from(k).as_str();
        let pane = self.pane();
        if field == 3 || field == 4 {
            if is(Key::Escape) {
                if field == 3 { pane.stop_rename() } else { self.close_bulk() }
            }
            return is(Key::Escape);
        }
        if field == 6 {
            match () {
                _ if is(Key::Escape) || (ctrl && text.eq_ignore_ascii_case("k")) => self.close_palette(),
                _ if is(Key::DownArrow) => self.move_in_palette(1),
                _ if is(Key::UpArrow) => self.move_in_palette(-1),
                _ if is(Key::Return) => self.run_palette(self.ui.get_palette_selected() as usize),
                // It would go to something behind this window.
                _ if is(Key::Tab) || is(Key::Backtab) => {}
                _ => return false,
            }
            return true;
        }
        if field == 8 {
            if is(Key::Escape) {
                self.close_report();
            }
            return true;
        }
        if field == 7 {
            match () {
                _ if is(Key::Escape) => self.close_map(),
                _ if is(Key::Backspace) || (alt && is(Key::UpArrow)) => self.map_up(),
                _ => {}
            }
            return true;
        }
        let columns = pane.ui.get_columns();
        let step = match () {
            _ if is(Key::DownArrow) => Some(Step::Down),
            _ if is(Key::UpArrow) => Some(Step::Up),
            _ if is(Key::RightArrow) && (columns > 1 || field == 5) => Some(Step::Right),
            _ if is(Key::LeftArrow) && (columns > 1 || field == 5) => Some(Step::Left),
            _ if is(Key::PageDown) => Some(Step::PageDown),
            _ if is(Key::PageUp) => Some(Step::PageUp),
            _ if is(Key::Home) => Some(Step::Home),
            _ if is(Key::End) => Some(Step::End),
            _ => None,
        };
        if field == 5 {
            if text == " " || is(Key::Escape) {
                self.toggle_preview();
            } else if is(Key::Return) {
                self.toggle_preview();
                self.command("open");
            } else if text == "p" {
                self.play_or_pause();
            } else if self.ui.get_preview_pages() > 1 && (is(Key::PageDown) || is(Key::PageUp)) {
                self.turn_page(if is(Key::PageDown) { 1 } else { -1 });
            } else if let Some(step) = step {
                pane.move_by_key(step, false);
                self.show_preview();
            }
            return true;
        }
        if ctrl && !alt {
            let tabs = pane.tabs.borrow().len();
            let active = pane.active.get();
            match text.to_lowercase().as_str() {
                "t" => self.command("new-tab"),
                "w" => self.close_tab(active),
                "d" => self.command("split"),
                "f" if shift => self.command("scope"),
                "f" => self.ui.invoke_focus_search(),
                "l" => self.ui.invoke_focus_address(),
                "h" => pane.toggle_hidden(),
                "k" => self.command("palette"),
                "," => self.command("settings"),
                "e" => self.command("vscode"),
                "`" => self.command("terminal"),
                "n" if shift => self.command("new-folder"),
                "n" => self.command("new-window"),
                "c" if shift => self.command("copy-path"),
                "a" if field == 0 => self.command("select-all"),
                "c" if field == 0 => self.command("copy"),
                "x" if field == 0 => self.command("cut"),
                "v" if field == 0 => self.command("paste"),
                "z" if field == 0 => self.command("undo"),
                view @ ("1" | "2" | "3" | "4" | "5" | "6") => self.choose_view(view.parse::<i32>().unwrap() - 1),
                _ if is(Key::Backtab) || (is(Key::Tab) && shift) => pane.select_tab((active + tabs - 1) % tabs),
                _ if is(Key::Tab) => pane.select_tab((active + 1) % tabs),
                _ => return false,
            }
            return true;
        }
        if alt {
            match () {
                _ if is(Key::LeftArrow) => self.command("back"),
                _ if is(Key::RightArrow) => self.command("forward"),
                _ if is(Key::UpArrow) => self.command("up"),
                _ if is(Key::Return) => self.command("properties"),
                _ => return false,
            }
            return true;
        }
        if is(Key::F5) {
            self.command("refresh");
            return true;
        }
        if is(Key::Escape) {
            if pane.searching() {
                pane.query_changed("");
            }
            pane.update_chrome();
            pane.ui.focus_list();
            return true;
        }
        if field == 2 || (field == 1 && !(is(Key::DownArrow) || is(Key::UpArrow) || is(Key::Return))) {
            return false;
        }
        if let Some(step) = step {
            pane.move_by_key(step, shift);
            return true;
        }
        match () {
            _ if is(Key::Return) => self.command("open"),
            _ if is(Key::F2) => self.command("rename"),
            _ if is(Key::Tab) && self.ui.get_split() => self.activate(1 - pane.side).ui.focus_list(),
            _ if is(Key::Delete) && shift => pane.note("Permanent delete is off. Press Delete to use the Recycle Bin."),
            _ if is(Key::Delete) => self.command("recycle"),
            _ if is(Key::Backspace) => self.command("back"),
            _ if text == " " && !pane.typing_a_name() => self.show_large_or_beside(),
            _ => return pane.jump_to_typed(text),
        }
        true
    }

    fn show_large_or_beside(&self) {
        let pane = self.pane();
        match &pane.selected_paths()[..] {
            [one] if !pane.in_bin() && self.large_preview.get()() => {
                if self.show_large.get()(one).is_err() {
                    pane.note("The preview could not open.");
                }
            }
            _ => self.command("preview"),
        }
    }

    fn minimized(&self) -> bool {
        self.ui.window().with_winit_window(|w| w.is_minimized()).flatten().unwrap_or(false)
    }

    fn check_idle(&self) {
        if !self.focused.get() || self.minimized() {
            self.check_idle_after(MINIMIZED_DELAY);
        }
    }

    fn check_idle_after(&self, delay: Duration) {
        let id = self.idle_id.get() + 1;
        self.idle_id.set(id);
        Timer::single_shot(delay, move || {
            with_app(|app| {
                if app.idle_id.get() != id || app.busy() {
                    return;
                }
                if app.minimized() {
                    app.sleep();
                } else if !app.focused.get() {
                    if delay < UNFOCUSED_DELAY {
                        return app.check_idle_after(UNFOCUSED_DELAY);
                    }
                    idle::enter();
                    app.report_memory("unfocused");
                }
            });
        });
    }

    fn sleep(&self) {
        if !self.asleep.replace(true) {
            if self.ui.get_preview_open() {
                self.toggle_preview();
            }
            self.close_map();
            self.close_report();
            self.panes.iter().filter(|p| p.visible()).for_each(Pane::sleep);
            self.drop_drives();
            remote::disconnect();
        }
        idle::enter();
        self.report_memory("minimized");
    }

    fn wake(&self) {
        idle::leave();
        self.idle_id.set(self.idle_id.get() + 1);
        if self.asleep.replace(false) {
            self.panes.iter().for_each(Pane::wake);
        }
    }

    fn report_memory(&self, state: &str) {
        let (ram, private) = idle::process_memory_mb();
        metrics::report("memory", format!("{state} ram {ram:.1} MB private {private:.1} MB"));
    }

    fn zoom(&self, event: &WindowEvent) -> bool {
        const TOUCHPAD_STEP: f64 = 60.0;
        match event {
            WindowEvent::ModifiersChanged(m) => self.ctrl_held.set(m.state().control_key()),
            WindowEvent::MouseWheel { delta, .. } if self.ctrl_held.get() => {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y as f64,
                    MouseScrollDelta::PixelDelta(p) => p.y / TOUCHPAD_STEP,
                };
                let moved = self.wheel.get() + steps;
                self.wheel.set(moved.fract());
                if moved.trunc() != 0.0 {
                    self.choose_view(self.pane().ui.get_view() + moved.signum() as i32);
                }
                return true;
            }
            _ => {}
        }
        false
    }

    fn window_event(&self, event: &WindowEvent) {
        match event {
            WindowEvent::Focused(true) => {
                self.focused.set(true);
                self.restyle();
                self.reload_tags();
                self.look_for_phones();
                let was_asleep = self.asleep.get();
                self.wake();
                if !was_asleep {
                    self.panes.iter().filter(|p| p.visible() && !p.searching() && !remote::is_away(&p.path())).for_each(|p| p.refresh(true));
                }
            }
            WindowEvent::Focused(false) => {
                self.focused.set(false);
                self.check_idle_after(MINIMIZED_DELAY);
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                Timer::single_shot(Duration::ZERO, || with_app(|a| a.panes.iter().for_each(|p| p.set_view(p.ui.get_view()))));
            }
            WindowEvent::Resized(size) if size.width == 0 => self.check_idle_after(MINIMIZED_DELAY),
            WindowEvent::Resized(_) if self.asleep.get() => self.wake(),
            _ => {}
        }
    }

    fn load_places(&self) {
        const MAX_USED: usize = 5;
        let Settings { pins, used, moved, no_bin, .. } = self.settings.borrow().clone();
        let phones = self.phones.borrow().clone();
        let id = self.places_id.get() + 1;
        self.places_id.set(id);
        std::thread::spawn(move || {
            shell::init_thread();
            let icon = |path: &Path| shell::path_icon(&path.to_string_lossy());
            let mut found: Vec<Found> = Vec::new();
            let plain = |group, label: String, path: PathBuf| Found { group, label, icon: icon(&path), path, detail: String::new(), used: 0.0, file: false, moved: false };
            if pins.is_empty() {
                found.push(Found { icon: None, ..plain("Pinned", "Pin this folder".into(), PathBuf::new()) });
            }
            let standard = dirs::home_dir().map(|path| ("Home", path)).into_iter().chain(places::folders());
            let folders: Vec<Found> = standard
                .map(|(name, path)| match moved.iter().find(|(n, to)| n == name && to.is_dir()) {
                    Some((_, to)) => Found { moved: true, ..plain("Folders", name.into(), to.clone()) },
                    None => plain("Folders", name.into(), path),
                })
                .collect();
            let shown = |path: &Path| path.parent().is_none() || pins.iter().any(|p| p == path) || folders.iter().any(|f| f.path == path);
            let recent: Vec<Found> = used
                .into_iter()
                .filter(|path| !shown(path) && !places::is_left_over(path) && path.exists())
                .take(MAX_USED)
                .map(|path| Found { file: path.is_file(), ..plain("Recent", tab::title(&path), path) })
                .collect();
            found.extend(pins.iter().map(|path| plain("Pinned", tab::title(path), path.clone())));
            if !no_bin {
                found.push(Found { icon: shell::bin_icon(), ..plain("Pinned", places::BIN_NAME.into(), places::BIN.into()) });
            }
            found.extend(folders);
            found.extend(recent);
            for d in shell::drives() {
                let (detail, used) = if d.total > 0 {
                    let free = format!("{} free of {}", shell::format_size(d.free), shell::format_size(d.total));
                    (free, 1.0 - d.free as f32 / d.total as f32)
                } else {
                    (String::new(), 0.0)
                };
                let path = PathBuf::from(d.root);
                found.push(Found { detail, used, ..plain("Drives", d.label, path) });
            }
            for name in phones {
                let path = PathBuf::from(format!("phone:{name}"));
                found.push(Found { icon: None, ..plain("Phones", name, path) });
            }
            on_ui_thread(move |app| {
                // An older list can be ready after a newer one.
                if app.places_id.get() != id {
                    return;
                }
                let folded = app.settings.borrow().folded.clone();
                let mut last = "";
                let items: Vec<Place> = found
                    .iter()
                    .map(|p| Place {
                        group: p.group.into(),
                        first: std::mem::replace(&mut last, p.group) != p.group,
                        folded: folded.iter().any(|g| g == p.group),
                        label: p.label.as_str().into(),
                        path: remote::display(&p.path).into(),
                        glyph: if p.path.as_os_str().is_empty() { "\u{e718}" } else if searchmate_core::phone::is_phone(&p.path) { "\u{e8ea}" } else if remote::is_away(&p.path) { "\u{e968}" } else { "" }.into(),
                        icon: p.icon.as_ref().map(rows::to_image).unwrap_or_default(),
                        detail: p.detail.as_str().into(),
                        used: p.used,
                        pinned: p.group == "Pinned" && !p.path.as_os_str().is_empty(),
                        recent: p.group == "Recent",
                        file: p.file,
                        moved: p.moved,
                    })
                    .collect();
                app.ui.set_places(ModelRc::new(VecModel::from(items)));
                *app.places.borrow_mut() = found.into_iter().map(|p| p.path).collect();
            });
        });
    }
}

struct Found {
    group: &'static str,
    label: String,
    path: PathBuf,
    detail: String,
    used: f32,
    icon: Option<Rgba>,
    file: bool,
    moved: bool,
}

fn count(n: usize, noun: &str) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{out} {noun}{}", if n == 1 { "" } else { "s" })
}

fn build(settings: Settings, folder: Option<PathBuf>) -> Result<Rc<App>, slint::PlatformError> {
    let ui = Explorer::new()?;
    // Tabs that could not be read must not be replaced by the one this window starts with.
    let keep_tabs = folder.is_none() && !settings.unread;
    let mut tabs = if keep_tabs { settings.tabs.clone() } else { Default::default() };
    if tabs[0].is_empty() {
        tabs[0].push(folder.or_else(dirs::home_dir).unwrap_or_else(|| "C:\\".into()));
    }
    let tags = Rc::new(RefCell::new(marks::load_tags()));
    let split = keep_tabs && settings.split && !tabs[1].is_empty();
    let [left, right] = tabs;
    let panes = [Pane::new(&ui, 0, left, settings.active[0], tags.clone()), Pane::new(&ui, 1, right, settings.active[1], tags.clone())];
    ui.set_split(split);
    ui.set_show_sizes(settings.sizes);
    let app = Rc::new(App {
        ui,
        panes,
        places: RefCell::default(),
        files: Default::default(),
        drives: Default::default(),
        palette: RefCell::default(),
        opening: RefCell::default(),
        phones: RefCell::default(),
        player: RefCell::default(),
        map: Default::default(),
        report: Default::default(),
        tags,
        settings: RefCell::new(settings),
        keep_tabs,
        inbox: RefCell::default(),
        look: Cell::new(None),
        save_id: Cell::new(0),
        preview_id: preview::Newest::default(),
        preview_turn: preview::Newest::default(),
        places_id: Cell::new(0),
        bulk: RefCell::default(),
        dragging: Cell::new(false),
        large_preview: Cell::new(if cfg!(test) { || false } else { || searchmate_core::config::load().space_preview }),
        show_large: Cell::new(system::peek),
        idle_id: Cell::new(0),
        focused: Cell::new(true),
        asleep: Cell::new(false),
        ctrl_held: Cell::new(false),
        wheel: Cell::new(0.0),
    });
    APP.set(Some(app.clone()));

    let ui = &app.ui;
    ui.on_command(|name| with_app(|a| a.command(&name)));
    ui.on_pane_command(|side, name| {
        with_app(|a| {
            a.activate(side as usize);
            a.command(&name);
        })
    });
    ui.on_key(|text, ctrl, shift, alt, field| {
        let mut handled = false;
        with_app(|a| handled = a.key(&text, ctrl, shift, alt, field));
        handled
    });
    ui.on_go_to(|text| with_app(|a| a.pane().go_to(&text)));
    ui.on_search(|text| with_app(|a| a.pane().query_changed(&text)));
    ui.on_sort(|side, column| with_app(|a| a.activate(side as usize).sort_by(column)));
    ui.on_press_row(|side, i, ctrl, shift, right| with_app(|a| a.activate(side as usize).press_row(i as usize, ctrl, shift, right)));
    ui.on_release_row(|side, i| with_app(|a| a.panes[side as usize].release_row(i as usize)));
    ui.on_press_empty(|side, ctrl| with_app(|a| a.activate(side as usize).press_empty(ctrl)));
    ui.on_marquee(|side, a, b, c, d| with_app(|app| app.panes[side as usize].marquee((a, b), (c, d))));
    ui.on_drag_out(|side| with_app(|a| a.drag_out(side as usize)));
    ui.on_renamed(|side, id, name| with_app(|a| a.panes[side as usize].finish_rename(id, &name)));
    ui.on_set_view(|view| with_app(|a| a.choose_view(view)));
    ui.on_open_row(|side, i| with_app(|a| a.activate(side as usize).open_row(i as usize)));
    ui.on_open_row_in_tab(|side, i| with_app(|a| a.activate(side as usize).open_in_tab(i as usize)));
    ui.on_select_tab(|i| with_app(|a| a.pane().select_tab(i as usize)));
    ui.on_close_tab(|i| with_app(|a| a.close_tab(i as usize)));
    ui.on_fold(|group| with_app(|a| a.fold(&group)));
    ui.on_unpin(|i| with_app(|a| a.unpin(i as usize)));
    ui.on_palette_changed(|text| with_app(|a| a.palette_changed(&text)));
    ui.on_palette_run(|i| with_app(|a| a.run_palette(i as usize)));
    ui.on_pick_report(|i| with_app(|a| a.pick_report(i as usize)));
    ui.on_show_reported(|i| with_app(|a| a.show_reported(i as usize)));
    ui.on_seek(|part| with_app(|a| a.seek(part)));
    ui.on_open_block(|i| with_app(|a| a.open_block(i as usize)));
    ui.on_map_resized(|| with_app(|a| a.draw_map()));
    ui.on_bulk_changed(|| with_app(|a| a.bulk_changed()));
    ui.on_open_place(|i, in_tab| with_app(|a| a.open_place(i as usize, in_tab)));
    ui.on_forget(|i| with_app(|a| a.forget(i as usize)));
    ui.on_move_place(|i, pick| with_app(|a| a.move_place(i as usize, pick)));
    ui.window().on_close_requested(|| {
        let mut busy = false;
        with_app(|a| {
            busy = a.busy();
            if busy {
                a.quit();
            } else {
                a.save_now();
                *a.inbox.borrow_mut() = None;
            }
        });
        if busy {
            return CloseRequestResponse::KeepWindowShown;
        }
        // The event loop sometimes misses that its last window closed, which left a hidden process behind.
        std::thread::spawn(|| {
            std::thread::sleep(CLOSE_TIME);
            std::process::exit(0);
        });
        CloseRequestResponse::HideWindow
    });
    Ok(app)
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    match &args[..] {
        [arg, id] if arg == drive::HELPER_ARG => {
            let _ = drive::serve(id);
            return Ok(());
        }
        [arg] if arg == work::ARG => {
            work::serve();
            return Ok(());
        }
        [arg] if arg == letters::ARG => {
            letters::serve();
            return Ok(());
        }
        [arg] if arg == inside::ARG => {
            inside::serve();
            return Ok(());
        }
        [arg, x, y] if arg == winmenu::ARG => {
            winmenu::serve(x.parse().unwrap_or(0), y.parse().unwrap_or(0), look::Look::now().dark);
            return Ok(());
        }
        [arg, rest @ ..] if arg == system::EXPLORER_ARG => return explorer(rest),
        [arg] if arg == system::SETTINGS_ARG => return settings_window::run(false),
        [arg] if arg == system::WELCOME_ARG => return settings_window::run(true),
        [arg, path] if arg == system::VIEW_ARG || arg == system::PEEK_ARG => {
            let path = system::path_from_arg(path);
            if arg == system::VIEW_ARG && pdf::is_pdf(&path) {
                return pdf::run(path);
            }
            return viewer::run(path, arg == system::PEEK_ARG);
        }
        [arg, ..] if arg == NEW_WINDOW => return explorer(&args),
        [arg] if arg == "--undo-windows-settings" => {
            if let Ok(exe) = std::env::current_exe() {
                let _ = system::start_with_windows(&exe, false);
                let _ = system::set_main_explorer(&exe, false);
                let _ = system::offer_for_photos(&exe, false);
                let _ = system::replace_task_manager(false, 0);
            }
            return Ok(());
        }
        _ => {}
    }
    bar::run(args.iter().any(|a| a == "--hidden"))
}

/// The software renderer skips loading the GPU driver: about 60 MB less RAM and a faster
/// start. SLINT_BACKEND overrides it for comparisons.
fn pick_renderer() -> Result<(), slint::PlatformError> {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return Ok(());
    }
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select()
}

fn explorer(args: &[String]) -> Result<(), slint::PlatformError> {
    let own_window = args.first().is_some_and(|a| a == NEW_WINDOW);
    let asked = args.get(own_window as usize).map(|a| system::path_from_arg(a)).map(|p| if p.exists() { fileops::exact(&p) } else { p }).filter(|p| p.exists() || places::is_bin(p));
    let inbox = match own_window {
        true => Start::Alone,
        false => inbox::start(inbox::EXPLORER, &Ask::from_path(asked.as_deref()), |ask| {
            // The window can still be starting.
            let started = Instant::now();
            loop {
                let ask = ask.clone();
                let told = slint::invoke_from_event_loop(move || with_app(|app| app.arrive(ask)));
                if told.is_ok() || started.elapsed() > CLOSE_TIME {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }),
    };
    let inbox = match inbox {
        Start::First(inbox) => Some(inbox),
        Start::Sent => return Ok(()),
        Start::Alone => None,
    };
    system::own_taskbar_button();
    pick_renderer()?;
    let file = asked.as_ref().filter(|p| p.is_file()).cloned();
    let folder = match &file {
        Some(file) => file.parent().map(Into::into),
        None => asked,
    };
    let folder = if inbox.is_none() { folder.or_else(dirs::home_dir) } else { folder };

    let app = build(Settings::load(), folder)?;
    app.restyle();
    *app.inbox.borrow_mut() = inbox;
    let styled = Cell::new(false);
    let wheel = smooth::Wheel::default();
    app.ui.window().on_winit_window_event(move |window, event| {
        if !styled.replace(true) {
            look::Look::now().dress(&window.window_handle());
            glass::sharp_icon(&window.window_handle(), glass::EXPLORER_ICON);
            menus::attach(glass::hwnd(&window.window_handle()));
            Timer::single_shot(Duration::ZERO, || {
                metrics::report("first_frame_ms", format!("{:.1}", metrics::ms_since_process_start()));
                with_app(|a| {
                    a.panes.iter().filter(|p| p.visible()).for_each(|p| p.set_view(p.ui.get_view()));
                    if !dragdrop::accept(a.window_handle(), Box::new(drop::Handler)) {
                        a.note("Files can't be dropped here right now");
                    }
                });
            });
        }
        let mut handled = false;
        with_app(|a| {
            handled = a.zoom(event) || wheel.takes(window, event, &a.ui.as_weak());
            a.window_event(event);
        });
        if handled { EventResult::PreventDefault } else { EventResult::Propagate }
    });

    let _watch = look::on_change(|| with_app(|app| app.restyle()));
    app.load_places();
    std::thread::spawn(remote::remove_old_copies);
    let view = app.settings.borrow().view;
    for pane in app.panes.iter().filter(|p| p.visible()) {
        pane.set_view(view);
        let reveal = file.as_ref().map_or(Reveal::Top, |f| Reveal::Names(vec![tab::title(f)]));
        pane.open_location(reveal);
    }
    #[cfg(feature = "shots")]
    shots::listen();
    look::place_for_testing(app.ui.window());
    app.ui.show()?;
    slint::run_event_loop()
}

#[cfg(test)]
mod ui_tests;
