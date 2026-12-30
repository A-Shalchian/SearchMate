use std::sync::{Arc, OnceLock};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, NIF_INFO, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, SetWindowSubclass,
    Shell_NotifyIconW,
};

/// The message that the tray-icon crate gives to its icon. It has no notifications of its own.
const ICON_MESSAGE: u32 = 6002;
/// The crate counts its icons and other things up from 1 and keeps the number to itself. Windows refuses a wrong one.
const ICON_NUMBERS: std::ops::RangeInclusive<u32> = 1..=8;

static NOTICE_CLICKED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCommand {
    Open,
    OpenExplorer,
    Screenshot,
    Tasks,
    Settings,
    RebuildIndex,
    Startup,
    MainExplorer,
    Update,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    startup: CheckMenuItem,
    main_explorer: CheckMenuItem,
    update: MenuItem,
    menu: Menu,
    screenshot: MenuItem,
    tasks: MenuItem,
}

/// Where the tools are in the menu, right after the file explorer.
const TOOLS_AT: usize = 2;

impl Tray {
    pub fn show_state(&self, startup: bool, main_explorer: bool) {
        self.startup.set_checked(startup);
        self.main_explorer.set_checked(main_explorer);
    }

    pub fn show_tools(&self, screenshot: bool, tasks: bool) {
        place_tools(&self.menu, [(&self.tasks, tasks), (&self.screenshot, screenshot)]);
    }

    pub fn show_tooltip(&self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }

    pub fn show_update(&self, text: &str, enabled: bool) {
        self.update.set_text(text);
        self.update.set_enabled(enabled);
    }

    /// Shows a Windows notification. A click on it sends `TrayCommand::Update`. False when Windows would not take it.
    /// With `quietly` it only goes into the notification list.
    pub fn notify(&self, title: &str, text: &str, quietly: bool) -> bool {
        crate::toast::show(title, text, quietly, notice_clicked).is_ok() || (!quietly && notify(&self.icon, title, text))
    }
}

/// The last one ends up on top.
fn place_tools(menu: &Menu, tools: [(&MenuItem, bool); 2]) {
    for (item, on) in tools {
        let _ = menu.remove(item);
        if on {
            let _ = menu.insert(item, TOOLS_AT);
        }
    }
}

fn notice_clicked() {
    if let Some(clicked) = NOTICE_CLICKED.get() {
        clicked();
    }
}

fn notify(icon: &TrayIcon, title: &str, text: &str) -> bool {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: icon.window_handle() as _,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
        ..Default::default()
    };
    copy_text(&mut data.szInfoTitle, title);
    copy_text(&mut data.szInfo, text);
    ICON_NUMBERS.into_iter().any(|number| {
        data.uID = number;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 }
    })
}

/// Cuts the text when it is too long and always leaves the zero at the end.
fn copy_text(to: &mut [u16], text: &str) {
    let room = to.len() - 1;
    for (to, from) in to[..room].iter_mut().zip(text.encode_utf16()) {
        *to = from;
    }
}

unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    if message == ICON_MESSAGE && l as u32 == NIN_BALLOONUSERCLICK {
        notice_clicked();
    }
    unsafe { DefSubclassProc(window, message, w, l) }
}

/// Must be called on the thread that runs the window event loop: Windows sends the
/// tray's messages to a hidden window owned by that thread.
pub fn create(tooltip: &str, on_command: impl Fn(TrayCommand) + Send + Sync + 'static) -> Result<Tray, String> {
    let open = MenuItem::new("Open SearchMate", true, None);
    let explorer = MenuItem::new("Open file explorer", true, None);
    let screenshot = MenuItem::new("Take a screenshot", true, None);
    let tasks = MenuItem::new("Open task manager", true, None);
    let settings = MenuItem::new("Settings", true, None);
    let rebuild = MenuItem::new("Rebuild index", true, None);
    let startup = CheckMenuItem::new("Start with Windows", true, false, None);
    let main_explorer = CheckMenuItem::new("Use as main file explorer (Win+E)", true, false, None);
    let update = MenuItem::new("Check for updates", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    let (a, b, c) = (PredefinedMenuItem::separator(), PredefinedMenuItem::separator(), PredefinedMenuItem::separator());
    menu.append_items(&[&open, &explorer, &screenshot, &tasks, &settings, &a, &startup, &main_explorer, &b, &rebuild, &update, &c, &quit]).map_err(|e| e.to_string())?;

    let size = crate::glass::small_icon_size();
    let icon = tray_icon::Icon::from_resource(crate::glass::SEARCH_ICON, Some((size, size))).map_err(|e| e.to_string())?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip(tooltip)
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())?;

    let on_command = Arc::new(on_command);
    let clicked = on_command.clone();
    let _ = NOTICE_CLICKED.set(Box::new(move || clicked(TrayCommand::Update)));
    unsafe { SetWindowSubclass(tray.window_handle() as _, Some(on_message), 1, 0) };
    let cb = on_command.clone();
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
            cb(TrayCommand::Open);
        }
    }));

    let commands: Vec<(MenuId, TrayCommand)> = vec![
        (open.id().clone(), TrayCommand::Open),
        (explorer.id().clone(), TrayCommand::OpenExplorer),
        (screenshot.id().clone(), TrayCommand::Screenshot),
        (tasks.id().clone(), TrayCommand::Tasks),
        (settings.id().clone(), TrayCommand::Settings),
        (rebuild.id().clone(), TrayCommand::RebuildIndex),
        (startup.id().clone(), TrayCommand::Startup),
        (main_explorer.id().clone(), TrayCommand::MainExplorer),
        (update.id().clone(), TrayCommand::Update),
        (quit.id().clone(), TrayCommand::Quit),
    ];
    MenuEvent::set_event_handler(Some(Arc::new(move |ev: MenuEvent| {
        if let Some((_, command)) = commands.iter().find(|(id, _)| *id == ev.id) {
            on_command(*command);
        }
    })));

    Ok(Tray { icon: tray, startup, main_explorer, update, menu, screenshot, tasks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_leave_the_menu_and_come_back() {
        let [open, explorer, shot, tasks, settings] = ["open", "explorer", "shot", "tasks", "settings"].map(|t| MenuItem::new(t, true, None));
        let menu = Menu::new();
        menu.append_items(&[&open, &explorer, &shot, &tasks, &settings]).unwrap();
        let after = |shot_on, tasks_on| {
            place_tools(&menu, [(&tasks, tasks_on), (&shot, shot_on)]);
            menu.items().iter().map(|i| i.as_menuitem().unwrap().text()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(after(true, true), "open explorer shot tasks settings");
        assert_eq!(after(false, true), "open explorer tasks settings");
        assert_eq!(after(false, false), "open explorer settings");
        assert_eq!(after(false, false), "open explorer settings");
        assert_eq!(after(true, true), "open explorer shot tasks settings");
    }

    #[test]
    fn long_text_is_cut_and_still_ends() {
        let mut room = [0u16; 4];
        copy_text(&mut room, "ab");
        assert_eq!(room, [97, 98, 0, 0]);
        copy_text(&mut room, "abcdef");
        assert_eq!(room, [97, 98, 99, 0]);
    }

    #[test]
    #[ignore = "shows a notification on the screen"]
    fn windows_takes_a_notification() {
        let picture = tray_icon::Icon::from_rgba(vec![120; 16 * 16 * 4], 16, 16).unwrap();
        let icon = TrayIconBuilder::new().with_icon(picture).build().unwrap();
        assert!(notify(&icon, "SearchMate test", "This is a test. It goes away by itself."));
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
