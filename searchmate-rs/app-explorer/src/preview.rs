use crate::{App, on_ui_thread, rows};
use searchmate_core::shell;
use slint::{Image, SharedString};
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::Path;

const TEXT_BYTES: u64 = 64 << 10;
const MAX_PX: u32 = 1024;
/// Offline, or stored online only: reading the file would start a download.
const NOT_ON_DISK: u32 = 0x1000 | 0x40_0000;

impl App {
    pub fn toggle_preview(&self) {
        if self.ui.get_preview_open() {
            self.ui.set_preview_open(false);
            self.preview_id.set(self.preview_id.get() + 1);
            self.ui.set_preview_image(Image::default());
            self.ui.set_preview_text(SharedString::new());
        } else if self.pane().selected().is_some() {
            self.ui.set_preview_open(true);
            self.show_preview();
        }
    }

    pub fn show_preview(&self) {
        let pane = self.pane();
        let Some(path) = pane.selected().and_then(|row| pane.rows.path(row)) else { return };
        let id = self.preview_id.get() + 1;
        self.preview_id.set(id);
        self.ui.set_preview_title(crate::tab::title(&path).into());
        std::thread::spawn(move || {
            shell::init_thread();
            let info = describe(&path);
            let text = read_text(&path);
            let image = if text.is_none() { shell::thumbnail(&path.to_string_lossy(), MAX_PX) } else { None };
            on_ui_thread(move |app| {
                if app.preview_id.get() == id {
                    app.ui.set_preview_info(info.into());
                    app.ui.set_preview_text(text.unwrap_or_default().into());
                    app.ui.set_preview_image(image.map(|i| rows::to_thumbnail(&i)).unwrap_or_default());
                }
            });
        });
    }
}

fn describe(path: &Path) -> String {
    let Ok(meta) = path.metadata() else { return String::new() };
    let what = if meta.is_dir() {
        std::fs::read_dir(path).map(|d| crate::count(d.count(), "item")).unwrap_or_default()
    } else {
        shell::format_size(meta.len())
    };
    format!("{what}   {}", shell::format_time(meta.last_write_time()))
}

pub fn read_text(path: &Path) -> Option<String> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.file_attributes() & NOT_ON_DISK != 0 {
        return None;
    }
    let mut data = Vec::new();
    std::fs::File::open(path).ok()?.take(TEXT_BYTES).read_to_end(&mut data).ok()?;
    let text = match &data[..] {
        [] => return None,
        [0xFF, 0xFE, rest @ ..] => {
            let units: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        }
        data if data.contains(&0) || data.starts_with(b"%PDF") => return None,
        data => match std::str::from_utf8(data) {
            Ok(text) => text.to_owned(),
            // The size limit can cut the last character in half.
            Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&data[..e.valid_up_to()]).into_owned(),
            Err(_) => return None,
        },
    };
    Some(text.trim_start_matches('\u{feff}').replace('\t', "    "))
}
