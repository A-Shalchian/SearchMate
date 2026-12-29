use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// Lets go of the keys when it is dropped.
pub struct Hotkey {
    pub number: u32,
    _manager: GlobalHotKeyManager,
}

/// Gets the number of the hotkey that was pressed. Only the first call counts.
pub fn on_press(told: impl Fn(u32) + Send + Sync + 'static) {
    GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
        if ev.state == HotKeyState::Pressed {
            told(ev.id);
        }
    }));
}

/// Must be called on the thread that runs the window event loop: Windows delivers
/// hotkey messages to that thread's message queue.
pub fn register(spec: &str) -> Result<Hotkey, String> {
    let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
    let hotkey: HotKey = spec.parse().map_err(|e| format!("{e:?}"))?;
    manager.register(hotkey).map_err(|e| e.to_string())?;
    Ok(Hotkey { number: hotkey.id(), _manager: manager })
}
