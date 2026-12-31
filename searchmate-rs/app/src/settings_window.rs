use crate::look::{self, Look};
use crate::smooth::Wheel;
use crate::{SettingsWindow, Theme};
use searchmate_core::config::{self, Config, TEXT_SIZES};
use searchmate_core::inbox::{self, Ask, Start};
use searchmate_core::update::{self, Update};
use searchmate_core::{actions, glass, hotkey, index, shell, system, win_e};
use serde_json::{Value, json};
use slint::platform::Key;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;

const WELCOMED: &str = "welcomed";
const THEMES: [&str; 3] = ["system", "light", "dark"];

thread_local! {
    static WINDOW: RefCell<Option<SettingsWindow>> = const { RefCell::new(None) };
    static PHOTOS_PICKED: Cell<bool> = const { Cell::new(false) };
    static FOUND: RefCell<Option<Update>> = const { RefCell::new(None) };
}

fn with_window(f: impl FnOnce(&SettingsWindow)) {
    if let Some(ui) = WINDOW.with_borrow(|w| w.as_ref().map(ComponentHandle::clone_strong)) {
        f(&ui);
    }
}

/// Runs in a program of its own, so its memory is free again when it closes.
pub fn run(welcome: bool) -> Result<(), slint::PlatformError> {
    let raise = |_| {
        let _ = slint::invoke_from_event_loop(|| {
            with_window(|ui| {
                ui.window().with_winit_window(|w| glass::bring_forward(glass::hwnd(w)));
            })
        });
    };
    let start = inbox::start(inbox::SETTINGS, &Ask::Nothing, raise);
    if matches!(start, Start::Sent) {
        return Ok(());
    }
    crate::pick_renderer()?;
    let ui = SettingsWindow::new()?;
    WINDOW.set(Some(ui.clone_strong()));
    ui.set_welcome(welcome);
    if welcome {
        // From now on there is a settings file, so this window does not come up by itself again.
        let _ = config::note(WELCOMED, true.into());
    }
    connect(&ui);
    refresh(&ui);
    let _watch = look::on_change(|| with_window(refresh));
    let styled = Cell::new(false);
    let (wheel, weak) = (Wheel::default(), ui.as_weak());
    ui.window().on_winit_window_event(move |window, event| {
        if wheel.takes(window, event, &weak) {
            return EventResult::PreventDefault;
        }
        if !styled.replace(true) {
            glass::sharp_icon(&window.window_handle(), glass::SEARCH_ICON);
            Look::now().dress(&window.window_handle());
        }
        if matches!(event, slint::winit_030::winit::event::WindowEvent::Focused(true)) {
            with_window(refresh);
        }
        EventResult::Propagate
    });
    look::place_for_testing(ui.window());
    #[cfg(feature = "shots")]
    crate::shots::follow(&ui, |_, _| {});
    let done = ui.run();
    if welcome && PHOTOS_PICKED.get() {
        ask_windows_for_photos();
    }
    drop(start);
    done
}

fn connect(ui: &SettingsWindow) {
    ui.on_set_switch(|key, on| match key.as_str() {
        "startup" => {
            let done = system::program().map(|exe| system::start_with_windows(&exe, on));
            say(done.unwrap_or_else(|| Err(std::io::Error::other("A part of SearchMate is missing. Install it again."))));
        }
        "main-explorer" => {
            std::thread::spawn(move || {
                let done = system::use_as_main_explorer(on);
                let _ = slint::invoke_from_event_loop(move || say(done));
            });
        }
        "space-preview" => {
            save(config::SPACE_PREVIEW, json!(on));
            win_e::setting_changed();
        }
        "snap" => {
            let taken = on && hotkey::register(&config::load().snap_keys).is_err();
            with_window(|ui| ui.set_snap_note(if taken { TAKEN } else { "" }.into()));
            save(config::SNAP, json!(on));
        }
        "snap-all" => say(system::set_screenshot_all_monitors(on)),
        "tasks" | "replace-tasks" => {
            let owner = owner();
            std::thread::spawn(move || {
                let done = if key == "tasks" && on { Ok(()) } else { system::replace_task_manager(on, owner) };
                let done = done.and_then(|()| if key == "tasks" { config::set(config::TASKS, json!(on)) } else { Ok(()) });
                let _ = slint::invoke_from_event_loop(move || say(done));
            });
        }
        "photos" => {
            let done = system::program().map(|exe| system::offer_for_photos(&exe, on));
            say(done.unwrap_or_else(|| Err(std::io::Error::other("A part of SearchMate is missing. Install it again."))));
            PHOTOS_PICKED.set(on);
            if on && !is_welcome() {
                ask_windows_for_photos();
            }
        }
        key => save(key, json!(on)),
    });
    ui.on_set_choice(|key, i| match key.as_str() {
        "theme" => save("theme", json!(THEMES[i as usize])),
        "color" => save("color", json!(config::COLORS[i as usize])),
        "glass" => save("glass", [json!(false), json!(true), json!("top")][i as usize].clone()),
        _ => save("textSize", json!(TEXT_SIZES[i as usize])),
    });
    ui.on_set_position(|spot| save("position", json!(spot.as_str())));
    ui.on_keys(|text, ctrl, shift, alt, win| change_hotkey(&text, [ctrl, shift, alt, win], false));
    ui.on_snap_keys_pressed(|text, ctrl, shift, alt, win| change_hotkey(&text, [ctrl, shift, alt, win], true));
    ui.on_add_folder(|| {
        let owner = owner();
        std::thread::spawn(move || {
            let Some(folder) = shell::pick_folder(owner) else { return };
            let _ = slint::invoke_from_event_loop(move || {
                say(config::change("searchPaths", |now| {
                    let mut folders = folders(&now);
                    (!folders.contains(&folder)).then(|| {
                        folders.push(folder);
                        json!(folders)
                    })
                }));
            });
        });
    });
    ui.on_remove_folder(|i| {
        let Some(gone) = shown(i, SettingsWindow::get_folders) else { return };
        let mut is_last = false;
        say(config::change("searchPaths", |now| {
            let mut folders = folders(&now);
            folders.retain(|f| f.to_string_lossy() != gone.as_str());
            is_last = folders.is_empty();
            (!is_last).then(|| json!(folders))
        }));
        if is_last {
            with_window(|ui| ui.set_problem("At least one folder has to stay.".into()));
        }
    });
    ui.on_add_skipped(|name| {
        let name = name.trim().to_owned();
        say(config::change("excludePatterns", |now| {
            let mut names = now.excludes;
            (!name.is_empty() && !names.contains(&name)).then(|| {
                names.push(name);
                json!(names)
            })
        }));
    });
    ui.on_remove_skipped(|i| {
        let Some(gone) = shown(i, SettingsWindow::get_skipped) else { return };
        say(config::change("excludePatterns", |now| {
            Some(json!(now.excludes.into_iter().filter(|n| *n != gone.as_str()).collect::<Vec<_>>()))
        }));
    });
    ui.on_clear_recent(|| save("recentSearches", json!([])));
    ui.on_update(update_clicked);
    ui.on_begin(|| {
        if !PHOTOS_PICKED.get() {
            let _ = system::open_search();
        }
        let _ = slint::quit_event_loop();
    });
    ui.on_leave(|| drop(slint::quit_event_loop()));
}

fn owner() -> isize {
    WINDOW.with_borrow(|w| w.as_ref().and_then(|ui| ui.window().with_winit_window(|w| glass::hwnd(w)))).unwrap_or(0)
}

fn is_welcome() -> bool {
    WINDOW.with_borrow(|w| w.as_ref().is_some_and(SettingsWindow::get_welcome))
}

fn ask_windows_for_photos() {
    actions::open("ms-settings:defaultapps?registeredAppUser=SearchMate");
}

/// The text of a row. The list in the file can be another one by now, so its place there means nothing.
fn shown(i: i32, list: fn(&SettingsWindow) -> ModelRc<SharedString>) -> Option<SharedString> {
    WINDOW.with_borrow(|w| list(w.as_ref()?).row_data(i as usize))
}

fn folders(config: &Config) -> Vec<PathBuf> {
    if config.paths.is_empty() { index::usual_folders() } else { config.paths.clone() }
}

fn save(key: &str, value: Value) {
    say(config::set(key, value));
}

fn say(done: std::io::Result<()>) {
    with_window(|ui| {
        ui.set_problem(done.err().map(|e| format!("Can't save this. {e}")).unwrap_or_default().into());
        refresh(ui);
    });
}

fn refresh(ui: &SettingsWindow) {
    const MISTAKE: &str = "There is a mistake in the settings file, so you see the usual settings. If you change one here, a new file is made and the old one is kept as config-damaged.json.";
    let config = config::try_load();
    let is_wrong = config.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::InvalidData);
    if is_wrong || ui.get_problem() == MISTAKE {
        ui.set_problem(if is_wrong { MISTAKE } else { "" }.into());
    }
    let config = config.unwrap_or_default();
    let list = |all: Vec<String>| ModelRc::new(VecModel::from(all.into_iter().map(SharedString::from).collect::<Vec<_>>()));
    let shown = |keys: &str| SharedString::from(keys.replace("Control", "Ctrl").replace("ctrl", "Ctrl").replace("shift", "Shift").replace("Super", "Win"));
    ui.set_working_keys(shown(&system::working_keys().unwrap_or_else(|| config.hotkey.clone())));
    ui.set_hotkey(shown(&config.hotkey));
    ui.set_snap_keys(shown(&config.snap_keys));
    ui.set_folders(list(folders(&config).iter().map(|p| p.to_string_lossy().into_owned()).collect()));
    ui.set_skipped(list(config.excludes));
    ui.set_only_folders(config.only_folders);
    ui.set_remember(config.remember);
    ui.set_preview(config.preview);
    ui.set_snap(config.snap);
    ui.set_snap_all(system::screenshot_all_monitors());
    ui.set_tasks(config.tasks);
    ui.set_replace_tasks(system::replaces_task_manager());
    ui.set_space_preview(config.space_preview);
    ui.set_photos(system::is_offered_for_photos());
    ui.set_recent_count(config.recent.len() as i32);
    ui.set_theme(config.theme as i32);
    ui.set_text_size(TEXT_SIZES.iter().position(|&s| s == config.text).unwrap_or(1) as i32);
    ui.set_glass(config.glass as i32);
    ui.set_tone(config.color as i32);
    ui.set_position(config.position.into());
    ui.set_startup(system::starts_with_windows());
    ui.set_main_explorer(system::is_main_explorer());
    ui.set_version(update::VERSION.into());
    let look = Look::now();
    look.paint(ui.global::<Theme>());
    ui.window().with_winit_window(|w| look.dress(&w));
}

/// The name that the hotkey library understands, or why the keys can't be used.
fn hotkey_name(text: &str, [ctrl, shift, alt, win]: [bool; 4]) -> Result<Option<String>, &'static str> {
    let modifiers = [Key::Control, Key::ControlR, Key::Shift, Key::ShiftR, Key::Alt, Key::AltGr, Key::Meta, Key::MetaR];
    if text.is_empty() || modifiers.into_iter().any(|k| SharedString::from(k) == text) {
        return Ok(None);
    }
    let functions = [
        Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12,
    ];
    let function = functions.into_iter().position(|k| SharedString::from(k) == text).map(|i| format!("F{}", i + 1));
    let key = match (&function, text) {
        (Some(name), _) => name.clone(),
        (_, " ") => "Space".into(),
        (_, t) if t.len() == 1 && (t.as_bytes()[0].is_ascii_alphanumeric() || "`-=[]\\;',./".contains(t)) => t.to_uppercase(),
        _ => return Err("Use a letter, a number, Space or an F key"),
    };
    if !(ctrl || alt || win) && function.is_none() {
        return Err("Hold Ctrl, Alt or Win as well, or that key would stop working everywhere else");
    }
    let held = [(ctrl, "Control"), (shift, "Shift"), (alt, "Alt"), (win, "Super")];
    let mut parts: Vec<&str> = held.into_iter().filter(|h| h.0).map(|h| h.1).collect();
    parts.push(&key);
    Ok(Some(parts.join("+")))
}

const TAKEN: &str = "Windows or another app uses these keys. Try others.";

/// Says whether the keys can be used and are saved.
fn change_hotkey(text: &str, held: [bool; 4], snap: bool) -> bool {
    let note = |text: &str| with_window(|ui| if snap { ui.set_snap_note(text.into()) } else { ui.set_hotkey_note(text.into()) });
    let name = match hotkey_name(text, held) {
        Ok(Some(name)) => name,
        Ok(None) => {
            if text.is_empty() {
                note("");
            }
            return false;
        }
        Err(why) => {
            note(why);
            return false;
        }
    };
    // Taken for a moment only, to see whether another app has these keys.
    let config = config::load();
    let (key, now) = if snap { (config::SNAP_KEYS, config.snap.then_some(config.snap_keys)) } else { ("hotkey", Some(config.hotkey)) };
    let free = now.is_some_and(|now| name.eq_ignore_ascii_case(&now)) || hotkey::register(&name).is_ok();
    note(if free { "" } else { TAKEN });
    if free {
        save(key, json!(name));
        // The search bar takes the new keys a moment later.
        slint::Timer::single_shot(std::time::Duration::from_secs(1), || with_window(refresh));
    }
    free
}

fn update_clicked() {
    with_window(|ui| ui.set_update_busy(true));
    let found = FOUND.with_borrow(|f| f.clone());
    let say = |text: String, button: &'static str| {
        with_window(|ui| {
            ui.set_update_busy(false);
            ui.set_update_text(text.into());
            ui.set_update_button(button.into());
        })
    };
    if let Some(new) = found {
        with_window(|ui| ui.set_update_text("Downloading…".into()));
        std::thread::spawn(move || {
            let waiting = || drop(slint::invoke_from_event_loop(|| with_window(|ui| ui.set_update_text("Waiting until files are done copying…".into()))));
            let done = update::install(&new, waiting);
            let _ = slint::invoke_from_event_loop(move || match done {
                Ok(()) => drop(slint::quit_event_loop()),
                Err(e) if e.kind() == std::io::ErrorKind::ResourceBusy => say(e.to_string(), "Try again"),
                Err(e) => {
                    FOUND.set(None);
                    say(format!("Update failed. {e}"), "Try again");
                }
            });
        });
        return;
    }
    std::thread::spawn(move || {
        let found = update::check();
        let _ = slint::invoke_from_event_loop(move || match found {
            Ok(Some(new)) => {
                say(format!("Version {} is ready", new.version), "Install");
                FOUND.set(Some(new));
            }
            Ok(None) => say("You have the newest version".into(), "Check again"),
            Err(e) => say(format!("Can't check right now. {e}"), "Try again"),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_names_that_can_be_registered() {
        let name = |text: &str, held| hotkey_name(text, held);
        assert_eq!(name(" ", [true, false, false, false]), Ok(Some("Control+Space".into())));
        assert_eq!(name("K", [true, true, false, false]), Ok(Some("Control+Shift+K".into())));
        assert_eq!(name(&SharedString::from(Key::F8), [false; 4]), Ok(Some("F8".into())));
        assert_eq!(name(&SharedString::from(Key::Control), [true, false, false, false]), Ok(None));
        assert!(name("k", [false, true, false, false]).is_err(), "Shift+K is a normal capital letter");
        assert!(name("!", [true, true, false, false]).is_err());
    }
}
