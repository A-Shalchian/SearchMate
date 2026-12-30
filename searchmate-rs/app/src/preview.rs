use crate::{App, Span, highlight, on_ui_thread, rows, with_app};
use searchmate_core::fileops::{misread, real};
use searchmate_core::play::Player;
use searchmate_core::{pages::Pdf, shell};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, VecModel};
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Numbers for work of which only the last one matters, such as reading files while an arrow key is held.
#[derive(Clone, Default)]
pub struct Newest(Arc<(AtomicU64, Mutex<()>)>);

impl Newest {
    pub fn get(&self) -> u64 {
        self.0.0.load(Relaxed)
    }

    pub fn next(&self) -> u64 {
        self.0.0.fetch_add(1, Relaxed) + 1
    }

    /// Waits for the work before it. None when there is newer work by then.
    pub fn turn(&self, id: u64) -> Option<MutexGuard<'_, ()>> {
        let turn = self.0.1.lock().unwrap_or_else(|e| e.into_inner());
        (self.get() == id).then_some(turn)
    }
}

const TEXT_BYTES: u64 = 256 << 10;
const MAX_PX: u32 = 1024;
pub const PAGE_PX: u32 = 1100;
const TICK: Duration = Duration::from_millis(250);
/// Offline, or stored online only: reading the file would start a download.
const NOT_ON_DISK: u32 = 0x1000 | 0x40_0000;

pub enum Content {
    Text(String),
    Code(Vec<highlight::Spans>),
    Pages(u32, Option<searchmate_core::icon::Rgba>),
    Picture(Option<searchmate_core::icon::Rgba>),
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn is_media(path: &Path) -> bool {
    matches!(extension(path).as_str(), "mp4" | "mov" | "mkv" | "avi" | "webm" | "wmv" | "m4v" | "mp3" | "wav" | "flac" | "m4a" | "aac" | "wma" | "ogg")
}

pub fn plays(path: &Path) -> bool {
    is_media(path) && on_disk(path)
}

pub fn clock(at: f64, total: f64) -> String {
    let clock = |s: f64| format!("{}:{:02}", s as u64 / 60, s as u64 % 60);
    format!("{} / {}", clock(at), clock(total))
}

/// Puts the picture in the middle of `area`, as large as fits. `area` is in real pixels.
pub fn place(player: &Player, area: [f32; 4]) {
    let Some((w, h)) = player.picture() else { return };
    let fit = (area[2] / w as f32).min(area[3] / h as f32);
    let (w, h) = (w as f32 * fit, h as f32 * fit);
    player.place([area[0] + (area[2] - w) / 2.0, area[1] + (area[3] - h) / 2.0, w, h].map(|v| v.round() as i32));
}

fn on_disk(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file() && m.file_attributes() & NOT_ON_DISK == 0)
}

impl App {
    pub fn toggle_preview(&self) {
        if self.ui.get_preview_open() {
            self.ui.set_preview_open(false);
            self.preview_id.next();
            self.clear_preview();
        } else if self.pane().selected().is_some() {
            self.ui.set_preview_open(true);
            self.show_preview();
        }
    }

    fn clear_preview(&self) {
        *self.player.borrow_mut() = None;
        self.ui.set_preview_media(false);
        self.ui.set_preview_pages(0);
        self.ui.set_preview_image(Image::default());
        self.ui.set_preview_text(SharedString::new());
        self.ui.set_preview_code(ModelRc::default());
    }

    pub fn show_preview(&self) {
        let pane = self.pane();
        let Some(path) = pane.selected().and_then(|row| pane.rows.path(row)) else { return };
        let id = self.preview_id.next();
        *self.player.borrow_mut() = None;
        self.ui.set_preview_media(false);
        self.ui.set_preview_title(crate::tab::title(&path).into());
        if crate::remote::is_away(&path) {
            self.clear_preview();
            return self.ui.set_preview_info("Open the file to see it. Previews work only for files on this computer.".into());
        }
        let newest = self.preview_id.clone();
        std::thread::spawn(move || {
            let Some(_turn) = newest.turn(id) else { return };
            shell::init_thread();
            let info = describe(&path);
            let media = plays(&path);
            let content = read(&path);
            on_ui_thread(move |app| {
                if app.preview_id.get() != id {
                    return;
                }
                app.clear_preview();
                app.ui.set_preview_info(info.into());
                match content {
                    Content::Text(text) => app.ui.set_preview_text(text.into()),
                    Content::Code(lines) => app.show_code(lines),
                    Content::Pages(count, first) => {
                        app.ui.set_preview_pages(count as i32);
                        app.ui.set_preview_page(0);
                        app.ui.set_preview_image(first.map(|i| rows::to_image(&i)).unwrap_or_default());
                    }
                    Content::Picture(image) => app.ui.set_preview_image(image.map(|i| rows::to_thumbnail(&i)).unwrap_or_default()),
                }
                if media {
                    app.play(path, id);
                }
            });
        });
    }

    fn show_code(&self, lines: Vec<highlight::Spans>) {
        let (widest, code) = code_model(lines);
        self.ui.set_preview_widest(widest);
        self.ui.set_preview_code(code);
    }

    pub fn turn_page(&self, by: i32) {
        let page = self.ui.get_preview_page() + by;
        if page < 0 || page >= self.ui.get_preview_pages() {
            return;
        }
        let pane = self.pane();
        let Some(path) = pane.selected().and_then(|row| pane.rows.path(row)) else { return };
        self.ui.set_preview_page(page);
        let id = self.preview_id.get();
        let (newest, turn) = (self.preview_turn.clone(), self.preview_turn.next());
        std::thread::spawn(move || {
            let Some(_turn) = newest.turn(turn) else { return };
            shell::init_thread();
            let image = Pdf::open(&path).ok().and_then(|pdf| pdf.page(page as u32, PAGE_PX));
            on_ui_thread(move |app| {
                if app.preview_id.get() == id && app.ui.get_preview_page() == page {
                    app.ui.set_preview_image(image.map(|i| rows::to_image(&i)).unwrap_or_default());
                }
            });
        });
    }

    fn play(&self, path: PathBuf, id: u64) {
        if cfg!(test) {
            return;
        }
        self.ui.set_preview_media(true);
        self.ui.set_preview_time(SharedString::new());
        // The controls have to be laid out before the free space for the picture is known.
        Timer::single_shot(Duration::from_millis(30), move || {
            with_app(|app| {
                if app.preview_id.get() == id && app.ui.get_preview_open() {
                    *app.player.borrow_mut() = Player::start(app.window_handle(), &path, [0, 0, 0, 0]);
                    if app.player.borrow().is_none() {
                        app.ui.set_preview_media(false);
                    }
                    app.follow_player(id);
                }
            })
        });
    }

    fn follow_player(&self, id: u64) {
        let player = self.player.borrow();
        let Some(player) = player.as_ref().filter(|_| self.preview_id.get() == id) else { return };
        let (at, total) = player.times();
        self.ui.set_preview_time(clock(at, total).into());
        self.ui.set_preview_progress(if total > 0.0 { (at / total) as f32 } else { 0.0 });
        self.ui.set_preview_playing(player.playing());
        self.place_player();
        Timer::single_shot(TICK, move || with_app(|app| app.follow_player(id)));
    }

    fn place_player(&self) {
        let area = [self.ui.get_preview_x(), self.ui.get_preview_y(), self.ui.get_preview_w(), self.ui.get_preview_h()];
        if let Some(player) = &*self.player.borrow() {
            place(player, area.map(|v| v * self.ui.window().scale_factor()));
        }
    }

    pub fn play_or_pause(&self) {
        if let Some(player) = &*self.player.borrow() {
            player.toggle();
        }
    }

    pub fn seek(&self, part: f32) {
        if let Some(player) = &*self.player.borrow() {
            player.seek(player.times().1 * part.clamp(0.0, 1.0) as f64);
        }
    }
}

pub fn code_model(lines: Vec<highlight::Spans>) -> (i32, ModelRc<ModelRc<Span>>) {
    let widest = lines.iter().map(|l| l.iter().map(|s| s.0.chars().count()).sum::<usize>()).max().unwrap_or(0);
    let model = |line: highlight::Spans| {
        let spans: Vec<Span> = line.into_iter().map(|(text, color)| Span { text: text.into(), color }).collect();
        ModelRc::new(VecModel::from(spans))
    };
    (widest as i32, ModelRc::new(VecModel::from(lines.into_iter().map(model).collect::<Vec<_>>())))
}

pub fn read(path: &Path) -> Content {
    if extension(path) == "pdf" && on_disk(path) {
        if let Ok(pdf) = Pdf::open(path) {
            return Content::Pages(pdf.pages(), pdf.page(0, PAGE_PX));
        }
    }
    match read_text(path) {
        Some(text) => match highlight::lines(&text, &extension(path)) {
            Some(lines) => Content::Code(lines),
            None => Content::Text(text),
        },
        None if misread(path) => Content::Picture(None),
        None => Content::Picture(shell::thumbnail(&path.to_string_lossy(), MAX_PX)),
    }
}

pub fn describe(path: &Path) -> String {
    let path = &real(path);
    let Ok(meta) = path.metadata() else { return String::new() };
    let what = if meta.is_dir() {
        std::fs::read_dir(path).map(|d| crate::count(d.count(), "item")).unwrap_or_default()
    } else {
        shell::format_size(meta.len())
    };
    format!("{what}   {}", shell::format_time(meta.last_write_time()))
}

pub fn read_text(path: &Path) -> Option<String> {
    if !on_disk(path) {
        return None;
    }
    let mut data = Vec::new();
    std::fs::File::open(real(path)).ok()?.take(TEXT_BYTES).read_to_end(&mut data).ok()?;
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
