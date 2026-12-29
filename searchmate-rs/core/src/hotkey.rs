use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// Lets go of the keys when it is dropped.
pub struct Hotkey {
    _manager: GlobalHotKeyManager,
}

fn number(spec: &str) -> Option<u32> {
    spec.parse::<HotKey>().ok().map(|k| k.id())
}

/// Tells whether the pressed keys were `special`, or else any other registered hotkey. Only the first call counts.
pub fn on_press(special: &str, told: impl Fn(bool) + Send + Sync + 'static) {
    let special = number(special);
    GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
        if ev.state == HotKeyState::Pressed {
            told(Some(ev.id) == special);
        }
    }));
}

/// Must be called on the thread that runs the window event loop: Windows delivers
/// hotkey messages to that thread's message queue.
pub fn register(spec: &str) -> Result<Hotkey, String> {
    let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
    let hotkey: HotKey = spec.parse().map_err(|e| format!("{e:?}"))?;
    manager.register(hotkey).map_err(|e| e.to_string())?;
    Ok(Hotkey { _manager: manager })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_keys_have_the_same_number() {
        assert!(number(crate::config::SNAP_KEYS).is_some());
        assert_eq!(number(crate::config::SNAP_KEYS), number("shift+alt+S"));
        assert_ne!(number(crate::config::SNAP_KEYS), number("Control+Space"));
    }
}
