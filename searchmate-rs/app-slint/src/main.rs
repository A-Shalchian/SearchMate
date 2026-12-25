#![windows_subsystem = "windows"]

use searchmate_core::tray::{self, Tray, TrayCommand};
use searchmate_core::update::{self, Update};
use searchmate_core::{actions::Action, config, file_badge, glass, handover, hotkey, idle, metrics, search, single, system, win_e, Hit, IndexHandle};
use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

slint::include_modules!();

const HOTKEY: &str = "ctrl+Space";
const SECOND_HOTKEY: &str = "ctrl+shift+Space";
const UPDATE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_RESULTS: usize = 100;
const SETTLE: Duration = Duration::from_secs(1);
const IDLE_DELAY: Duration = Duration::from_secs(2);

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static FOUND: RefCell<Option<Update>> = const { RefCell::new(None) };
}

fn show_tray_state() {
    TRAY.with_borrow(|tray| {
        if let Some(tray) = tray {
            tray.show_state(system::starts_with_windows(), system::is_main_explorer());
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

fn check_for_updates() {
    std::thread::spawn(|| {
        let found = update::check();
        let _ = slint::invoke_from_event_loop(move || match found {
            Ok(Some(new)) => {
                update_text(&format!("Install update {}", new.version), true);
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
        let done = update::install(&new);
        let _ = slint::invoke_from_event_loop(move || match done {
            Ok(()) => drop(slint::quit_event_loop()),
            Err(e) => update_text(&format!("Update failed: {e}"), true),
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

fn to_item(h: &Hit) -> ResultItem {
    let (badge, [r, g, b]) = file_badge(&h.name, h.is_dir);
    ResultItem {
        name: h.name.as_str().into(),
        path: h.path.as_str().into(),
        badge: badge.into(),
        tint: Color::from_rgb_u8(r, g, b),
    }
}

fn show(ui: &SearchWindow) {
    idle::leave();
    ui.set_query(SharedString::new());
    ui.set_results(ModelRc::default());
    refresh_index(ui);
    let _ = ui.show();
    ui.invoke_focus_input();
    ui.window().with_winit_window(|w| w.focus_window());
}

fn hide(ui: &SearchWindow) {
    let _ = ui.hide();
    ui.set_query(SharedString::new());
    ui.set_results(ModelRc::default());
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

fn find(ui: &SearchWindow, keep_selected: bool) {
    let found = search(&INDEX.with(IndexHandle::get), &ui.get_query(), MAX_RESULTS);
    let items: Vec<ResultItem> = found.iter().map(to_item).collect();
    let row = ui.get_selected() as usize;
    let before = HITS.replace(found);
    ui.set_results(ModelRc::new(VecModel::from(items)));
    if keep_selected {
        let row = before.get(row).and_then(|old| HITS.with_borrow(|hits| hits.iter().position(|h| h.path == old.path)));
        ui.set_selected(row.unwrap_or(0) as i32);
    }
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

fn main() -> Result<(), slint::PlatformError> {
    if std::env::args().any(|a| a == "--undo-windows-settings") {
        if let Ok(exe) = std::env::current_exe() {
            let _ = system::start_with_windows(&exe, false);
            let _ = system::set_main_explorer(&exe, false);
        }
        return Ok(());
    }
    let hidden = std::env::args().any(|a| a == "--hidden");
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
    // The software renderer skips loading the GPU driver: about 60 MB less RAM and a
    // faster cold start. SLINT_BACKEND still overrides it for comparisons.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .select()?;
    }

    let ui = SearchWindow::new()?;
    *woken.lock().unwrap() = Some(ui.as_weak());
    let index = INDEX.with(IndexHandle::clone);
    let weak = ui.as_weak();
    index.on_outdated(move || drop(weak.upgrade_in_event_loop(|ui| changed_soon(&ui))));

    start_indexing(&index, ui.as_weak());

    let weak = ui.as_weak();
    ui.on_query_changed(move |_| {
        if let Some(ui) = weak.upgrade() {
            find(&ui, false);
        }
    });

    let weak = ui.as_weak();
    ui.on_activate(move |i, ctrl, shift, alt| {
        if let Some(path) = path_at(i) {
            Action::from_mods(ctrl, shift, alt).run(&path);
        }
        if let Some(ui) = weak.upgrade() {
            hide(&ui);
        }
    });

    ui.on_copy_path(|i| {
        if let Some(path) = path_at(i) {
            Action::Copy.run(&path);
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
    ui.window().on_winit_window_event(move |win, ev| {
        if !glass_applied.replace(true) {
            glass::apply(&win.window_handle());
            glass::sharp_icon(&win.window_handle());
            win.with_winit_window(|w| {
                if let Some(m) = w.current_monitor() {
                    let (ms, mp, ws) = (m.size(), m.position(), w.outer_size());
                    let x = mp.x + (ms.width as i32 - ws.width as i32) / 2;
                    let y = mp.y + (ms.height as f64 * 0.22) as i32;
                    w.set_outer_position(slint::winit_030::winit::dpi::PhysicalPosition::new(x, y));
                }
            });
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

    let register = |keys: &str| {
        let weak = ui.as_weak();
        let toggle = move || {
            let _ = weak.upgrade_in_event_loop(|ui| if ui.window().is_visible() { hide(&ui) } else { show(&ui) });
        };
        hotkey::register(keys, toggle).ok().map(|key| (key, keys.to_owned()))
    };
    let chosen = config::old().hotkey.unwrap_or_else(|| HOTKEY.into());
    let hotkey = register(&chosen).or_else(|| register(SECOND_HOTKEY));
    let hotkey_name = hotkey.as_ref().map_or("no shortcut, another app uses it", |(_, keys)| keys);

    let (weak, idx) = (ui.as_weak(), index.clone());
    let tray = tray::create(&format!("SearchMate - {hotkey_name}"), move |cmd| {
        let idx = idx.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| match cmd {
            TrayCommand::Open => show(&ui),
            TrayCommand::RebuildIndex => start_indexing(&idx, ui.as_weak()),
            TrayCommand::OpenExplorer => {
                if let Some(exe) = system::explorer_exe() {
                    let _ = std::process::Command::new(exe).spawn();
                }
            }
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
    win_e::listen(|| drop(slint::invoke_from_event_loop(show_tray_state)));
    handover::listen();
    show_tray_state();
    check_for_updates();
    let updates = slint::Timer::default();
    updates.start(slint::TimerMode::Repeated, UPDATE_EVERY, check_for_updates);

    if !hidden {
        show(&ui);
    }
    slint::run_event_loop_until_quit()
}
