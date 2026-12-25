use crate::Theme;
use searchmate_core::watch::Watch;
use searchmate_core::{config, glass, menus};
use slint::winit_030::winit::raw_window_handle::HasWindowHandle;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static DARK: AtomicBool = AtomicBool::new(true);

pub fn is_dark() -> bool {
    DARK.load(Relaxed)
}

/// How the windows of this program look, from the settings and from Windows.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub glass: bool,
    pub zoom: f32,
}

impl Look {
    pub fn now() -> Look {
        let config = config::load();
        let dark = match config.theme {
            config::Theme::System => glass::windows_is_dark(),
            theme => theme == config::Theme::Dark,
        };
        DARK.store(dark, Relaxed);
        Look { dark, glass: config.glass, zoom: config.text as f32 / 100.0 }
    }

    pub fn paint(&self, theme: Theme) {
        theme.set_dark(self.dark);
        theme.set_glass(self.glass);
        theme.set_zoom(self.zoom);
        glass::menus(self.dark);
        menus::look(self.dark, self.zoom);
    }

    pub fn dress(&self, window: &impl HasWindowHandle) {
        glass::apply(window, self.dark);
    }
}

/// Runs `changed` on the window's thread after any program changes a setting.
pub fn on_change(changed: impl Fn() + Send + Clone + 'static) -> Option<Watch> {
    let folder = config::dir().filter(|_| !cfg!(test))?;
    std::fs::create_dir_all(&folder).ok()?;
    Some(Watch::new(&folder, move || drop(slint::invoke_from_event_loop(changed.clone()))))
}
