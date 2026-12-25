use std::sync::Arc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCommand {
    Open,
    OpenExplorer,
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
}

impl Tray {
    pub fn show_state(&self, startup: bool, main_explorer: bool) {
        self.startup.set_checked(startup);
        self.main_explorer.set_checked(main_explorer);
    }

    pub fn show_tooltip(&self, text: &str) {
        let _ = self.icon.set_tooltip(Some(text));
    }

    pub fn show_update(&self, text: &str, enabled: bool) {
        self.update.set_text(text);
        self.update.set_enabled(enabled);
    }
}

/// Must be called on the thread that runs the window event loop: Windows sends the
/// tray's messages to a hidden window owned by that thread.
pub fn create(tooltip: &str, on_command: impl Fn(TrayCommand) + Send + Sync + 'static) -> Result<Tray, String> {
    let open = MenuItem::new("Open SearchMate", true, None);
    let explorer = MenuItem::new("Open file explorer", true, None);
    let settings = MenuItem::new("Settings", true, None);
    let rebuild = MenuItem::new("Rebuild index", true, None);
    let startup = CheckMenuItem::new("Start with Windows", true, false, None);
    let main_explorer = CheckMenuItem::new("Use as main file explorer (Win+E)", true, false, None);
    let update = MenuItem::new("Check for updates", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    let (a, b, c) = (PredefinedMenuItem::separator(), PredefinedMenuItem::separator(), PredefinedMenuItem::separator());
    menu.append_items(&[&open, &explorer, &settings, &a, &startup, &main_explorer, &b, &rebuild, &update, &c, &quit]).map_err(|e| e.to_string())?;

    let size = crate::glass::small_icon_size();
    let icon = tray_icon::Icon::from_resource(crate::glass::SEARCH_ICON, Some((size, size))).map_err(|e| e.to_string())?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip(tooltip)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())?;

    let on_command = Arc::new(on_command);
    let cb = on_command.clone();
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
            cb(TrayCommand::Open);
        }
    }));

    let commands: Vec<(MenuId, TrayCommand)> = vec![
        (open.id().clone(), TrayCommand::Open),
        (explorer.id().clone(), TrayCommand::OpenExplorer),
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

    Ok(Tray { icon: tray, startup, main_explorer, update })
}
