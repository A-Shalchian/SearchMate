#![windows_subsystem = "windows"]

use searchmate_core::tray::{self, TrayCommand};
use searchmate_core::{actions::Action, file_badge, glass, hotkey, idle, metrics, search, Hit, IndexHandle};
use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

slint::include_modules!();

const HOTKEY: &str = "ctrl+shift+Space";
const MAX_RESULTS: usize = 100;
const IDLE_DELAY: Duration = Duration::from_secs(2);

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
    // The software renderer skips loading the GPU driver: about 60 MB less RAM and a
    // faster cold start. SLINT_BACKEND still overrides it for comparisons.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .select()?;
    }

    let ui = SearchWindow::new()?;
    let index = IndexHandle::default();
    let hits: Rc<RefCell<Vec<Hit>>> = Rc::default();

    start_indexing(&index, ui.as_weak());

    let (idx, h, weak) = (index.clone(), hits.clone(), ui.as_weak());
    ui.on_query_changed(move |q| {
        let found = search(&idx.get(), &q, MAX_RESULTS);
        let items: Vec<ResultItem> = found.iter().map(to_item).collect();
        *h.borrow_mut() = found;
        if let Some(ui) = weak.upgrade() {
            ui.set_results(ModelRc::new(VecModel::from(items)));
        }
    });

    let (h, weak) = (hits.clone(), ui.as_weak());
    ui.on_activate(move |i, ctrl, shift, alt| {
        if let Some(hit) = h.borrow().get(i as usize) {
            Action::from_mods(ctrl, shift, alt).run(&hit.path);
        }
        if let Some(ui) = weak.upgrade() {
            hide(&ui);
        }
    });

    let h = hits.clone();
    ui.on_copy_path(move |i| {
        if let Some(hit) = h.borrow().get(i as usize) {
            Action::Copy.run(&hit.path);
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

    let weak = ui.as_weak();
    let _hotkey = hotkey::register(HOTKEY, move || {
        let _ = weak.upgrade_in_event_loop(|ui| {
            if ui.window().is_visible() {
                hide(&ui);
            } else {
                show(&ui);
            }
        });
    })
    .map_err(|e| eprintln!("hotkey {HOTKEY} not registered: {e}"))
    .ok();

    let (weak, idx) = (ui.as_weak(), index.clone());
    let _tray = tray::create(&format!("SearchMate (Slint) - {HOTKEY}"), move |cmd| {
        let idx = idx.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| match cmd {
            TrayCommand::Open => show(&ui),
            TrayCommand::RebuildIndex => start_indexing(&idx, ui.as_weak()),
            TrayCommand::Quit => {
                let _ = slint::quit_event_loop();
            }
        });
    })
    .map_err(|e| eprintln!("tray icon not created: {e}"))
    .ok();

    show(&ui);
    slint::run_event_loop_until_quit()
}
