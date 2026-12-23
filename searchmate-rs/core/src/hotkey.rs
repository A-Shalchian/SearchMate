use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

pub struct Hotkey {
    _manager: GlobalHotKeyManager,
}

/// Must be called on the thread that runs the window event loop: Windows delivers
/// hotkey messages to that thread's message queue.
pub fn register(spec: &str, on_press: impl Fn() + Send + Sync + 'static) -> Result<Hotkey, String> {
    let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
    let hotkey: HotKey = spec.parse().map_err(|e| format!("{e:?}"))?;
    let id = hotkey.id();
    manager.register(hotkey).map_err(|e| e.to_string())?;
    GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
        if ev.id == id && ev.state == HotKeyState::Pressed {
            on_press();
        }
    }));
    Ok(Hotkey { _manager: manager })
}
