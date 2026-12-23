use std::sync::Arc;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug)]
pub enum TrayCommand {
    Open,
    RebuildIndex,
    Quit,
}

pub struct Tray {
    _icon: TrayIcon,
}

/// Must be called on the thread that runs the window event loop: Windows sends the
/// tray's messages to a hidden window owned by that thread.
pub fn create(tooltip: &str, on_command: impl Fn(TrayCommand) + Send + Sync + 'static) -> Result<Tray, String> {
    let open = MenuItem::new("Open SearchMate", true, None);
    let rebuild = MenuItem::new("Rebuild Index", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    menu.append_items(&[&open, &rebuild, &PredefinedMenuItem::separator(), &quit])
        .map_err(|e| e.to_string())?;

    let img = crate::icon::rgba();
    let icon = tray_icon::Icon::from_rgba(img.pixels, img.width, img.height).map_err(|e| e.to_string())?;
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

    let (open_id, rebuild_id, quit_id) = (open.id().clone(), rebuild.id().clone(), quit.id().clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |ev: MenuEvent| {
        let cmd = if ev.id == open_id {
            TrayCommand::Open
        } else if ev.id == rebuild_id {
            TrayCommand::RebuildIndex
        } else if ev.id == quit_id {
            TrayCommand::Quit
        } else {
            return;
        };
        on_command(cmd);
    })));

    Ok(Tray { _icon: tray })
}
