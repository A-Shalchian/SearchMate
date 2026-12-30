use searchmate_core::tray::{self, Tray, TrayCommand};
use searchmate_core::fileops::ODD_NAME;
use searchmate_core::update::{self, Update};
use searchmate_core::{actions::Action, config, file_badge, glass, handover, hotkey, idle, metrics, shell, search_query, share, single, system, win_e, Hit, IndexHandle};
use crate::look::{self, Look};
use crate::smooth::Wheel;
use crate::preview::{self, Content};
use crate::rows;
use crate::{ResultItem, SearchWindow, Theme};
use searchmate_core::apps::{self, AppEntry};
use searchmate_core::config::Config;
use searchmate_core::hotkey::Hotkey;
use searchmate_core::query::Query;
use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const SECOND_HOTKEY: &str = "ctrl+shift+Space";
const UPDATE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// The size of the window with a full list, as in bar.slint.
const WIDTH: f32 = 600.0;
const WIDE: f32 = 980.0;
const TALLEST: f32 = 386.0;
const MAX_RESULTS: usize = 100;
const PREVIEW_DELAY: Duration = Duration::from_millis(80);
const APP_PX: u32 = 128;
const MAX_RECENT: usize = 5;
const MAX_APPS: usize = 3;
const APPS_EVERY: Duration = Duration::from_secs(5 * 60);
const ICON_PX: u32 = 32;
const SETTLE: Duration = Duration::from_secs(1);
const IDLE_DELAY: Duration = Duration::from_secs(2);

/// Counts up, so that a slow preview of an earlier row is thrown away.
static PREVIEW: AtomicU64 = AtomicU64::new(0);
/// The same for searches that read the disk.
static SEARCH: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static KEYS: RefCell<Option<Hotkey>> = const { RefCell::new(None) };
    static SNAP_KEYS: RefCell<Option<Hotkey>> = const { RefCell::new(None) };
    static CONFIG: RefCell<Config> = RefCell::new(config::load());
    /// Once is enough, also when the settings can't be saved.
    static WELCOMED: Cell<bool> = const { Cell::new(false) };
    static LOOK: Cell<Option<Look>> = const { Cell::new(None) };
    static APPS: RefCell<Vec<AppEntry>> = const { RefCell::new(Vec::new()) };
    static APPS_READ: Cell<Option<Instant>> = const { Cell::new(None) };
    static ICONS: RefCell<HashMap<String, slint::Image>> = RefCell::default();
    static FOUND: RefCell<Option<Update>> = const { RefCell::new(None) };
}

fn show_tray_state() {
    TRAY.with_borrow(|tray| {
        if let Some(tray) = tray {
            tray.show_state(system::starts_with_windows(), system::is_main_explorer());
            CONFIG.with_borrow(|c| tray.show_tools(c.snap, c.tasks));
        }
    });
}

fn update_text(text: &str, enabled: bool) {
    TRAY.with_borrow(|tray| {
        if let Some(tray) = tray {
            tray.show_update(text, enabled);
        }
    });
}

/// Pops up once for each version. After a restart it only goes back into the notification list, where a click still works.
fn tell_once(version: &str) {
    if single::is_test_copy() || FOUND.with_borrow(|f| f.as_ref().is_some_and(|f| f.version == version)) {
        return;
    }
    let again = config::load().update_shown == version;
    let title = format!("SearchMate {version} is ready");
    let text = "Click here to install it. SearchMate closes for a moment and opens again.";
    if TRAY.with_borrow(|tray| tray.as_ref().is_some_and(|t| t.notify(&title, text, again))) && !again {
        let _ = config::note("updateShown", version.into());
    }
}

fn check_for_updates() {
    std::thread::spawn(|| {
        let found = update::check();
        let _ = slint::invoke_from_event_loop(move || match found {
            Ok(Some(new)) => {
                update_text(&format!("Install update {}", new.version), true);
                tell_once(&new.version);
                FOUND.set(Some(new));
            }
            Ok(None) => update_text(&format!("Up to date ({})", update::VERSION), true),
            Err(_) => update_text("Can't check for updates. Try again", true),
        });
    });
}

fn update_clicked() {
    let Some(new) = FOUND.with_borrow(|f| f.clone()) else {
        update_text("Checking for updates…", false);
        return check_for_updates();
    };
    update_text("Downloading update…", false);
    std::thread::spawn(move || {
        let waiting = || drop(slint::invoke_from_event_loop(|| update_text("The update waits for file work to finish", false)));
        let done = update::install(&new, waiting);
        let _ = slint::invoke_from_event_loop(move || match done {
            Ok(()) => drop(slint::quit_event_loop()),
            Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy => update_text(&e.to_string(), true),
            Err(e) => {
                // A newer version can be out by now, and the file of this one is gone then.
                FOUND.set(None);
                update_text(&format!("Update failed: {e}"), true);
            }
        });
    });
}

fn toggle_startup() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = system::start_with_windows(&exe, !system::starts_with_windows());
    }
    show_tray_state();
}

fn toggle_main_explorer() {
    let _ = system::use_as_main_explorer(!system::is_main_explorer());
    show_tray_state();
}

/// Reads the start menu again now and then, so that new apps show up.
fn refresh_apps(ui: &SearchWindow) {
    if APPS_READ.get().is_some_and(|at| at.elapsed() < APPS_EVERY) {
        return;
    }
    APPS_READ.set(Some(Instant::now()));
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let own = apps::own(&config::load());
        let mut apps = apps::list();
        apps.retain(|app| !own.iter().any(|o| o.name == app.name));
        apps.extend(own);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            APPS.set(apps);
            if ui.window().is_visible() {
                find(&ui, true);
            }
        });
    });
}

fn app_item(app: &AppEntry) -> (Hit, ResultItem) {
    let icon = ICONS.with_borrow_mut(|icons| {
        let load = || shell::thumbnail(&app.path, ICON_PX).map(|i| rows::to_thumbnail(&i)).unwrap_or_default();
        icons.entry(app.path.clone()).or_insert_with(load).clone()
    });
    let item = ResultItem { name: app.name.as_str().into(), path: "App".into(), icon, ..Default::default() };
    (Hit { name: app.name.clone(), path: app.path.clone(), is_dir: false, score: 0 }, item)
}

fn to_item(h: &Hit) -> ResultItem {
    let (badge, [r, g, b]) = file_badge(&h.name, h.is_dir);
    ResultItem {
        name: h.name.as_str().into(),
        path: h.path.as_str().into(),
        badge: badge.into(),
        tint: Color::from_rgb_u8(r, g, b),
        ..Default::default()
    }
}

fn show(ui: &SearchWindow) {
    if !WELCOMED.replace(true) && config::is_new() && system::open_welcome().is_ok() {
        return;
    }
    idle::leave();
    ui.set_query(SharedString::new());
    ui.set_selected(-1);
    find(ui, true);
    refresh_index(ui);
    refresh_apps(ui);
    restyle(ui);
    place(ui);
    let _ = ui.show();
    ui.invoke_focus_input();
    ui.window().with_winit_window(|w| w.focus_window());
}

fn restyle(ui: &SearchWindow) {
    let look = Look::now();
    if LOOK.replace(Some(look)) != Some(look) {
        look.paint(ui.global::<Theme>());
        ui.window().with_winit_window(|w| look.dress(&w));
    }
}

/// Puts the window on the screen with the mouse, at the place from the settings.
fn place(ui: &SearchWindow) {
    const EDGE: f32 = 24.0;
    let position = CONFIG.with_borrow(|c| c.position.clone());
    let zoom = ui.global::<Theme>().get_zoom();
    ui.window().with_winit_window(|w| {
        let Some([left, top, right, bottom]) = glass::free_area() else { return };
        // The window can still be on another screen, with another size of things.
        let scale = glass::scale_at_mouse();
        let edge = (EDGE * scale) as i32;
        let (width, tallest) = ((if ui.get_preview_open() { WIDE } else { WIDTH } * zoom * scale) as i32, (TALLEST * zoom * scale) as i32);
        let x = match position.as_str() {
            p if p.ends_with("left") => left + edge,
            p if p.ends_with("right") => right - width - edge,
            _ => (left + right - width) / 2,
        };
        let y = match position.as_str() {
            p if p.starts_with("top") => top + edge,
            p if p.starts_with("bottom") => bottom - tallest - edge,
            _ => top + ((bottom - top) as f32 * 0.22) as i32,
        };
        w.set_outer_position(slint::winit_030::winit::dpi::PhysicalPosition::new(x, y));
    });
    look::place_for_testing(ui.window());
}

/// Another window or an older version changed the settings file.
fn settings_changed(ui: &SearchWindow) {
    let new = match config::try_load() {
        Ok(new) => new,
        // With a mistake in the file the old settings stay. The next change of the file comes here again.
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return,
        Err(_) => {
            let weak = ui.as_weak();
            return slint::Timer::single_shot(SETTLE, move || {
                if let Some(ui) = weak.upgrade() {
                    settings_changed(&ui);
                }
            });
        }
    };
    let old = CONFIG.replace(new.clone());
    set_preview(ui, new.preview);
    restyle(ui);
    if (&old.paths, &old.excludes) != (&new.paths, &new.excludes) {
        start_indexing(&INDEX.with(IndexHandle::clone), ui.as_weak());
    }
    if (&old.hotkey, old.snap, &old.snap_keys) != (&new.hotkey, new.snap, &new.snap_keys) {
        listen_for_keys();
    }
    if (old.snap, old.tasks) != (new.snap, new.tasks) {
        APPS_READ.set(None);
        show_tray_state();
    }
}

fn listen_for_keys() {
    KEYS.set(None);
    SNAP_KEYS.set(None);
    let chosen = CONFIG.with_borrow(|c| c.hotkey.clone());
    let found = [chosen.as_str(), SECOND_HOTKEY].into_iter().find_map(|keys| Some((hotkey::register(keys).ok()?, keys)));
    let name = found.as_ref().map_or("no shortcut, another app uses it", |(_, keys)| keys);
    TRAY.with_borrow(|tray| {
        if let Some(tray) = tray {
            tray.show_tooltip(&format!("SearchMate - {name}"));
        }
    });
    system::note_working_keys(found.as_ref().map_or("", |(_, keys)| keys));
    KEYS.set(found.map(|(key, _)| key));
    let snap = CONFIG.with_borrow(|c| c.snap.then(|| c.snap_keys.clone()));
    SNAP_KEYS.set(snap.and_then(|keys| hotkey::register(&keys).ok()));
}

fn hide(ui: &SearchWindow) {
    let _ = ui.hide();
    new_search(ui);
    ui.set_query(SharedString::new());
    ui.set_results(ModelRc::default());
    HITS.set(Vec::new());
    show_preview(ui);
    idle_soon(ui);
}

fn idle_soon(ui: &SearchWindow) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(IDLE_DELAY, move || {
        if weak.upgrade().is_some_and(|ui| !ui.window().is_visible()) {
            idle::enter();
        }
    });
}

thread_local! {
    static INDEX: IndexHandle = IndexHandle::default();
    static HITS: RefCell<Vec<Hit>> = const { RefCell::new(Vec::new()) };
}

/// Files changed on the disk since the last build. A hidden window waits until it is opened.
fn refresh_index(ui: &SearchWindow) {
    let Some(wait) = INDEX.with(IndexHandle::rebuild_in) else { return };
    let weak = ui.as_weak();
    slint::Timer::single_shot(wait, move || {
        let index = INDEX.with(IndexHandle::clone);
        if index.rebuild_in().is_none() {
            return;
        }
        index.build_in_background(move |idx| {
            metrics::report("index_ms", idx.build_time.as_millis());
            let _ = weak.upgrade_in_event_loop(|ui| {
                find(&ui, true);
                changed_soon(&ui);
                idle_soon(&ui);
            });
        });
    });
}

/// Programs often write many files in a row, so this waits a moment for the last one.
fn changed_soon(ui: &SearchWindow) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(SETTLE, move || {
        if let Some(ui) = weak.upgrade().filter(|ui| ui.window().is_visible()) {
            refresh_index(&ui);
        }
    });
}

/// Shows what is in the selected file, a moment after the selection stops moving.
fn show_preview(ui: &SearchWindow) {
    let id = PREVIEW.fetch_add(1, Relaxed) + 1;
    let row = ui.get_selected() as usize;
    let hit = HITS.with_borrow(|hits| hits.get(row).cloned()).filter(|_| ui.get_preview_open());
    let Some(hit) = hit else { return clear_preview(ui) };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        std::thread::sleep(PREVIEW_DELAY);
        if PREVIEW.load(Relaxed) != id {
            return;
        }
        shell::init_thread();
        let (info, content) = if apps::is_app_path(&hit.path) {
            ("App".to_owned(), Content::Picture(shell::thumbnail(&hit.path, APP_PX)))
        } else {
            let path = Path::new(&hit.path);
            (preview::describe(path), preview::read(path))
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if PREVIEW.load(Relaxed) != id {
                return;
            }
            clear_preview(&ui);
            ui.set_preview_title(hit.name.into());
            ui.set_preview_info(info.into());
            match content {
                Content::Text(text) => ui.set_preview_text(text.into()),
                Content::Code(lines) => {
                    let (widest, code) = preview::code_model(lines);
                    ui.set_preview_widest(widest);
                    ui.set_preview_code(code);
                }
                Content::Pages(_, page) => ui.set_preview_image(page.map(|i| rows::to_image(&i)).unwrap_or_default()),
                Content::Picture(image) => ui.set_preview_image(image.map(|i| rows::to_thumbnail(&i)).unwrap_or_default()),
            }
        });
    });
}

fn clear_preview(ui: &SearchWindow) {
    ui.set_preview_title(SharedString::new());
    ui.set_preview_info(SharedString::new());
    ui.set_preview_text(SharedString::new());
    ui.set_preview_code(ModelRc::default());
    ui.set_preview_image(slint::Image::default());
}

fn set_preview(ui: &SearchWindow, open: bool) {
    if ui.get_preview_open() != open {
        ui.set_preview_open(open);
        place(ui);
        show_preview(ui);
    }
}

fn recent_items() -> Vec<ResultItem> {
    CONFIG.with_borrow(|c| {
        let recent = c.recent.iter().filter(|_| c.remember).take(MAX_RECENT);
        recent.map(|text| ResultItem { name: text.as_str().into(), recent: true, ..Default::default() }).collect()
    })
}

fn activate(ui: &SearchWindow, i: i32, action: Action) {
    let query = ui.get_query();
    if query.trim().is_empty() {
        let Some(old) = ui.get_results().row_data(i as usize) else { return };
        ui.set_query(old.name);
        ui.set_selected(0);
        ui.invoke_focus_input();
        return find(ui, false);
    }
    if let Some(path) = path_at(i) {
        config::remember_search(&query);
        let action = if apps::is_app_path(&path) { Action::Open } else { action };
        if !action.run(&path) {
            return ui.set_note(ODD_NAME.into());
        }
    }
    hide(ui);
}

fn new_search(ui: &SearchWindow) -> u64 {
    ui.set_note(SharedString::new());
    SEARCH.fetch_add(1, Relaxed) + 1
}

fn find(ui: &SearchWindow, keep_selected: bool) {
    let (index, query, id) = (INDEX.with(IndexHandle::get), ui.get_query(), new_search(ui));
    if query.trim().is_empty() {
        HITS.set(Vec::new());
        show_preview(ui);
        return ui.set_results(ModelRc::new(VecModel::from(recent_items())));
    }
    let only_folders = CONFIG.with_borrow(|c| c.only_folders);
    let parsed = Query::parse(&query);
    if let Some(why) = &parsed.problem {
        ui.set_note(why.as_str().into());
    }
    if !parsed.needs_disk() || parsed.problem.is_some() {
        return show_found(ui, search_query(&index, &query, MAX_RESULTS, only_folders, || false), keep_selected);
    }
    if !keep_selected {
        show_found(ui, Vec::new(), false);
    }
    ui.set_note("Looking\u{2026}".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let old = move || SEARCH.load(Relaxed) != id;
        let found = search_query(&index, &query, MAX_RESULTS, only_folders, old);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if !old() {
                ui.set_note(SharedString::new());
                show_found(&ui, found, keep_selected);
            }
        });
    });
}

fn show_found(ui: &SearchWindow, found: Vec<Hit>, keep_selected: bool) {
    let query = ui.get_query();
    let files: Vec<ResultItem> = found.iter().map(to_item).collect();
    let apps = APPS.with_borrow(|apps| apps::find(apps, &query, MAX_APPS).into_iter().map(app_item).collect::<Vec<_>>());
    let (hits, items): (Vec<Hit>, Vec<ResultItem>) = apps.into_iter().chain(found.into_iter().zip(files)).unzip();
    let row = ui.get_selected() as usize;
    let before = HITS.replace(hits);
    ui.set_results(ModelRc::new(VecModel::from(items)));
    if keep_selected {
        let row = before.get(row).and_then(|old| HITS.with_borrow(|hits| hits.iter().position(|h| h.path == old.path)));
        ui.set_selected(row.unwrap_or(0) as i32);
    }
    show_preview(ui);
}

fn path_at(row: i32) -> Option<String> {
    HITS.with_borrow(|hits| hits.get(row as usize).map(|h| h.path.clone()))
}

fn start_indexing(index: &IndexHandle, weak: slint::Weak<SearchWindow>) {
    if let Some(ui) = weak.upgrade() {
        ui.set_status("Indexing…".into());
    }
    index.build_in_background(move |idx| {
        metrics::report("index_ms", idx.build_time.as_millis());
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_status(SharedString::new());
            idle_soon(&ui);
            if let Ok(q) = std::env::var("SEARCHMATE_DEMO_QUERY") {
                ui.set_query(q.as_str().into());
                ui.invoke_query_changed(q.into());
            }
        });
    });
}

/// The search bar and the tray icon. This is the part that stays in the background.
pub fn run(hidden: bool) -> Result<(), slint::PlatformError> {
    let woken: std::sync::Arc<std::sync::Mutex<Option<slint::Weak<SearchWindow>>>> = Default::default();
    let to_show = woken.clone();
    let first = single::first_copy("SearchMate.Search", !hidden, move || {
        if let Some(weak) = &*to_show.lock().unwrap() {
            let _ = weak.upgrade_in_event_loop(|ui| show(&ui));
        }
    });
    if !first {
        return Ok(());
    }
    crate::pick_renderer()?;

    let ui = SearchWindow::new()?;
    *woken.lock().unwrap() = Some(ui.as_weak());
    let index = INDEX.with(IndexHandle::clone);
    let weak = ui.as_weak();
    index.on_outdated(move || drop(weak.upgrade_in_event_loop(|ui| changed_soon(&ui))));

    start_indexing(&index, ui.as_weak());
    let weak = ui.as_weak();
    share::serve(index.clone(), move || drop(weak.upgrade_in_event_loop(|ui| idle_soon(&ui))));
    refresh_apps(&ui);

    let weak = ui.as_weak();
    ui.on_query_changed(move |_| {
        if let Some(ui) = weak.upgrade() {
            find(&ui, false);
        }
    });

    let weak = ui.as_weak();
    ui.on_activate(move |i, ctrl, shift, alt| {
        if let Some(ui) = weak.upgrade() {
            activate(&ui, i, Action::from_mods(ctrl, shift, alt));
        }
    });

    ui.on_copy_path(|i| {
        if let Some(path) = path_at(i).filter(|p| !apps::is_app_path(p)) {
            Action::Copy.run(&path);
        }
    });

    ui.set_preview_open(CONFIG.with_borrow(|c| c.preview));
    let weak = ui.as_weak();
    ui.on_selection_changed(move || {
        if let Some(ui) = weak.upgrade() {
            show_preview(&ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_toggle_preview(move || {
        if let Some(ui) = weak.upgrade() {
            let open = !ui.get_preview_open();
            let _ = config::note("preview", open.into());
            set_preview(&ui, open);
        }
    });

    let weak = ui.as_weak();
    ui.on_open_settings(move || {
        let _ = system::open_settings();
        if let Some(ui) = weak.upgrade() {
            hide(&ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_dismiss(move || {
        if let Some(ui) = weak.upgrade() {
            hide(&ui);
        }
    });

    let first_frame = Rc::new(Cell::new(true));
    let ff = first_frame.clone();
    let gpu_notifier = ui.window().set_rendering_notifier(move |state, _| {
        if matches!(state, slint::RenderingState::AfterRendering) && ff.replace(false) {
            metrics::report("first_frame_ms", format!("{:.1}", metrics::ms_since_process_start()));
        }
    });

    let glass_applied = Cell::new(false);
    let weak = ui.as_weak();
    let wheel = Wheel::default();
    ui.window().on_winit_window_event(move |win, ev| {
        if wheel.takes(win, ev, &weak) {
            return EventResult::PreventDefault;
        }
        if !glass_applied.replace(true) {
            Look::now().dress(&win.window_handle());
            glass::sharp_icon(&win.window_handle(), glass::SEARCH_ICON);
            if let Some(ui) = weak.upgrade() {
                place(&ui);
            }
        }
        // The software renderer has no rendering notifier, so time the first redraw request
        // and let the paint that follows finish on this same event-loop turn.
        if gpu_notifier.is_err() && matches!(ev, WindowEvent::RedrawRequested) && first_frame.get() {
            let ff = first_frame.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if ff.replace(false) {
                    metrics::report("first_frame_ms", format!("{:.1}", metrics::ms_since_process_start()));
                }
            });
        }
        if let WindowEvent::Focused(false) = ev {
            if let Some(ui) = weak.upgrade() {
                hide(&ui);
            }
        }
        EventResult::Propagate
    });

    let weak = ui.as_weak();
    hotkey::on_press(move |number| {
        if SNAP_KEYS.with_borrow(|k| k.as_ref().is_some_and(|k| k.number == number)) {
            let _ = system::open_tool(system::SNAP);
            return;
        }
        let _ = weak.upgrade_in_event_loop(|ui| if ui.window().is_visible() { hide(&ui) } else { show(&ui) });
    });

    let (weak, idx) = (ui.as_weak(), index.clone());
    let tray = tray::create("SearchMate", move |cmd| {
        let idx = idx.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| match cmd {
            TrayCommand::Open => show(&ui),
            TrayCommand::RebuildIndex => start_indexing(&idx, ui.as_weak()),
            TrayCommand::OpenExplorer => {
                let _ = system::open_explorer(None);
            }
            TrayCommand::Screenshot => drop(system::open_tool(system::SNAP)),
            TrayCommand::Tasks => drop(system::open_tool(system::TASKS)),
            TrayCommand::Settings => drop(system::open_settings()),
            TrayCommand::Startup => toggle_startup(),
            TrayCommand::MainExplorer => toggle_main_explorer(),
            TrayCommand::Update => update_clicked(),
            TrayCommand::Quit => {
                let _ = slint::quit_event_loop();
            }
        });
    })
    .map_err(|e| eprintln!("tray icon not created: {e}"))
    .ok();
    TRAY.set(tray);
    listen_for_keys();
    let weak = ui.as_weak();
    let _watch = look::on_change(move || {
        if let Some(ui) = weak.upgrade() {
            settings_changed(&ui);
        }
    });
    if !single::is_test_copy() {
        system::refresh_main_explorer();
        system::refresh_offer();
        win_e::listen(|| drop(slint::invoke_from_event_loop(show_tray_state)));
        handover::listen();
    }
    show_tray_state();
    check_for_updates();
    let updates = slint::Timer::default();
    updates.start(slint::TimerMode::Repeated, UPDATE_EVERY, check_for_updates);

    if !hidden {
        show(&ui);
    }
    slint::run_event_loop_until_quit()
}
