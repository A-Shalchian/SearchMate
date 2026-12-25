use crate::files::Job;
use crate::pane::drive_letter;
use crate::{App, on_ui_thread, with_app};
use searchmate_core::dragdrop::{self, DropHandler, Hover};
use searchmate_core::fileops::Mode;
use searchmate_core::places::BIN;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, Timer};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Handler;

#[derive(PartialEq)]
enum Spot {
    Row(usize, i32),
    Folder(usize),
    Place(i32),
}

impl DropHandler for Handler {
    fn over(&self, hover: &Hover) -> Option<Mode> {
        let mut mode = None;
        with_app(|app| {
            let target = app.drop_target(hover);
            app.mark_drop(target.as_ref().map(|t| &t.0));
            mode = target.map(|t| t.2);
        });
        mode
    }

    fn leave(&self) {
        with_app(|app| app.mark_drop(None));
    }

    fn dropped(&self, hover: &Hover) {
        with_app(|app| {
            if let Some((_, dest, mode)) = app.drop_target(hover) {
                let sources = hover.files.to_vec();
                let job = if dest == Path::new(BIN) { Job::Recycle(sources) } else { Job::Paste { sources, dest, mode } };
                // Archive programs unpack to the temp folder and clean it up as soon as the drop returns.
                let temporary = !app.dragging.get() && hover.files.iter().any(|f| f.starts_with(std::env::temp_dir()));
                if temporary { app.run_now(job) } else { app.start(job) }
            }
        });
    }
}

impl App {
    pub fn drag_out(&self, side: usize) {
        let paths = self.panes[side].selected_paths();
        if paths.is_empty() || self.dragging.replace(true) {
            return;
        }
        if paths.iter().any(|p| crate::remote::is_away(p)) {
            self.dragging.set(false);
            return self.note("Use Ctrl+C and Ctrl+V for files on a phone or a server");
        }
        if cfg!(test) {
            return;
        }
        // Windows takes the mouse during a drag, so the window never sees the button come up by itself.
        Timer::single_shot(Duration::ZERO, move || {
            with_app(|app| {
                let window = app.ui.window();
                let position = LogicalPosition::new(-1.0, -1.0);
                window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                window.dispatch_event(WindowEvent::PointerExited);
                dragdrop::start(paths, || {
                    on_ui_thread(|app| {
                        app.dragging.set(false);
                        app.mark_drop(None);
                    })
                });
            });
        });
    }

    fn mark_drop(&self, spot: Option<&Spot>) {
        for pane in &self.panes {
            pane.ui.set_drop_row(match spot {
                Some(Spot::Row(side, row)) if *side == pane.side => *row,
                Some(Spot::Folder(side)) if *side == pane.side => -1,
                _ => -2,
            });
        }
        self.ui.set_drop_place(if let Some(Spot::Place(i)) = spot { *i } else { -1 });
    }

    fn drop_target(&self, hover: &Hover) -> Option<(Spot, PathBuf, Mode)> {
        if self.ui.get_bulk_open() || self.ui.get_preview_open() || self.ui.get_palette_open() || self.ui.get_map_open() || self.ui.get_report_open() {
            return None;
        }
        let scale = self.ui.window().scale_factor();
        let (x, y) = (hover.x as f32 / scale, hover.y as f32 / scale);
        let (spot, dest) = self.spot_at(x, y)?;
        if dest == Path::new(BIN) {
            return Some((spot, dest, Mode::Move));
        }
        let mode = drop_mode(hover.files, &dest, hover.ctrl, hover.shift)?;
        Some((spot, dest, mode))
    }

    fn spot_at(&self, x: f32, y: f32) -> Option<(Spot, PathBuf)> {
        for pane in self.panes.iter().filter(|p| p.visible()) {
            let row = pane.ui.row_at(x, y);
            if row == -2 {
                continue;
            }
            if row >= 0 && pane.rows.items().get(row as usize).is_some_and(|i| i.is_dir) {
                return Some((Spot::Row(pane.side, row), pane.rows.path(row as usize)?));
            }
            return (!pane.searching()).then(|| (Spot::Folder(pane.side), pane.path()));
        }
        let place = self.place_at(x, y).filter(|&i| self.ui.get_places().row_data(i).is_some_and(|p| !p.path.is_empty()))?;
        let path = self.places.borrow().get(place)?.clone();
        let takes_files = path == Path::new(BIN) || !self.ui.get_places().row_data(place)?.file;
        takes_files.then_some((Spot::Place(place as i32), path))
    }

    pub fn place_at(&self, x: f32, y: f32) -> Option<usize> {
        let top = self.ui.get_side_top();
        if x < 0.0 || x >= self.ui.get_side_width() || y < top {
            return None;
        }
        let mut at = top + self.ui.get_side_scroll() + 8.0;
        let zoom = self.ui.global::<crate::Theme>().get_zoom();
        for (i, place) in self.ui.get_places().iter().enumerate() {
            if place.first {
                at += 30.0 * zoom;
            }
            let height = if place.folded { 0.0 } else if place.detail.is_empty() { 32.0 } else { 52.0 } * zoom;
            if y >= at && y < at + height {
                return Some(i);
            }
            at += height + 1.0;
        }
        None
    }
}

/// Same rules as Windows: the same drive moves, another drive copies, Ctrl copies, Shift moves.
fn drop_mode(files: &[PathBuf], dest: &Path, ctrl: bool, shift: bool) -> Option<Mode> {
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let to = lower(dest);
    let same_drive = files.iter().all(|f| drive_letter(f).is_some() && drive_letter(f) == drive_letter(dest));
    let mode = if ctrl || (!shift && !same_drive) { Mode::Copy } else { Mode::Move };
    let pointless = files.iter().any(|f| to.starts_with(lower(f)))
        || (mode == Mode::Move && files.iter().all(|f| f.parent().is_some_and(|p| lower(p) == to)));
    (!pointless).then_some(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_rules_match_windows() {
        let mode = |file: &str, dest: &str, ctrl, shift| drop_mode(&[file.into()], Path::new(dest), ctrl, shift);
        assert!(mode("C:\\a\\f.txt", "c:\\b", false, false) == Some(Mode::Move));
        assert!(mode("C:\\a\\f.txt", "D:\\b", false, false) == Some(Mode::Copy));
        assert!(mode("C:\\a\\f.txt", "C:\\b", true, false) == Some(Mode::Copy));
        assert!(mode("C:\\a\\f.txt", "D:\\b", false, true) == Some(Mode::Move));
        assert!(mode("C:\\a\\f.txt", "C:\\A", false, false).is_none());
        assert!(mode("C:\\a\\f.txt", "C:\\a", true, false) == Some(Mode::Copy));
        assert!(mode("C:\\a", "C:\\a\\inner", true, false).is_none());
        assert!(mode("C:\\a", "C:\\ab", false, false) == Some(Mode::Move));
    }
}
