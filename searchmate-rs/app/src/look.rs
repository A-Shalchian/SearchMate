use crate::Theme;
use searchmate_core::watch::Watch;
use searchmate_core::config::{self, Glass};
use searchmate_core::{glass, menus};
use slint::Color;
use slint::winit_030::winit::raw_window_handle::HasWindowHandle;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Background and accent of each color in the settings, for dark and for light windows.
const TONES: [[(u32, u32); 2]; config::COLORS.len()] = [
    [(0x1c1c1e, 0x10b981), (0xf6f6f8, 0x10b981)],
    [(0x000000, 0x10b981), (0xffffff, 0x10b981)],
    [(0x111b2e, 0x60a5fa), (0xeef4fd, 0x60a5fa)],
    [(0x1e1630, 0xc084fc), (0xf6f0fd, 0xc084fc)],
    [(0x10211a, 0x34d399), (0xeef8f2, 0x34d399)],
    [(0x2a151c, 0xfb7185), (0xfdf0f3, 0xfb7185)],
];

static DARK: AtomicBool = AtomicBool::new(true);

pub fn is_dark() -> bool {
    DARK.load(Relaxed)
}

/// How the windows of this program look, from the settings and from Windows.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub glass: Glass,
    pub color: usize,
    pub zoom: f32,
}

/// SEARCHMATE_AT=x,y opens the windows at that spot, so testing can stay away from the main screen.
pub fn place_for_testing(window: &slint::Window) {
    let at = std::env::var("SEARCHMATE_AT").ok();
    if let Some((x, y)) = at.as_deref().and_then(|at| at.split_once(',')).and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))) {
        window.set_position(slint::PhysicalPosition::new(x, y));
    }
}

impl Look {
    pub fn now() -> Look {
        let config = config::load();
        let dark = match config.theme {
            config::Theme::System => glass::windows_is_dark(),
            theme => theme == config::Theme::Dark,
        };
        DARK.store(dark, Relaxed);
        Look { dark, glass: config.glass, color: config.color, zoom: config.text as f32 / 100.0 }
    }

    pub fn paint(&self, theme: Theme) {
        theme.set_dark(self.dark);
        theme.set_glass(self.glass != Glass::Off);
        theme.set_clear_top(self.glass == Glass::Top);
        let color = |rgb: u32| Color::from_argb_encoded(0xff00_0000 | rgb);
        let (tone, accent) = TONES[self.color][!self.dark as usize];
        theme.set_tone(color(tone));
        theme.set_accent(color(accent));
        theme.set_zoom(self.zoom);
        theme.set_icons(menus::icon_font().into());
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
