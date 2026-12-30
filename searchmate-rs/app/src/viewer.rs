use crate::look::{self, Look};
use crate::preview::{self, Content, Newest};
use crate::smooth::Wheel;
use crate::rows::Rows;
use crate::{Theme, ViewerWindow, count, listing, rows};
use searchmate_core::inbox::{self, Ask, Start};
use searchmate_core::pages::Pdf;
use searchmate_core::photo::{self, Photo};
use searchmate_core::play::Player;
use searchmate_core::{actions, glass, shell, system};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const TICK: Duration = Duration::from_millis(250);
/// After the last step of zooming the photo is read again, to be sharp at that size.
const SHARPEN: Duration = Duration::from_millis(120);
const ICON: f32 = 56.0;
const ICON_THREADS: usize = 2;

thread_local! {
    static VIEWER: RefCell<Option<Rc<Viewer>>> = const { RefCell::new(None) };
}

pub struct Viewer {
    pub ui: ViewerWindow,
    path: RefCell<PathBuf>,
    beside: RefCell<Vec<PathBuf>>,
    player: RefCell<Option<Player>>,
    /// Goes up with every file and every new size, so that late answers can be dropped.
    id: Newest,
    page: Newest,
    turns: Cell<u8>,
    has: Cell<i32>,
    sharpen: Timer,
    inside: Rc<Rows>,
    icons_started: Cell<bool>,
    /// The folders to go back to.
    trail: RefCell<Vec<PathBuf>>,
}

fn with_viewer(f: impl FnOnce(&Rc<Viewer>)) {
    if let Some(viewer) = VIEWER.with_borrow(|v| v.clone()) {
        f(&viewer);
    }
}

fn on_ui_thread(f: impl FnOnce(&Rc<Viewer>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_viewer(f));
}

/// `only_one` hands the file to a window that is already open for this.
pub fn run(path: PathBuf, only_one: bool) -> Result<(), slint::PlatformError> {
    let start = only_one.then(|| {
        inbox::start(inbox::VIEWER, &Ask::from_path(Some(&path)), |ask| {
            if let Ask::File(path) | Ask::Folder(path) = ask {
                on_ui_thread(move |v| {
                    v.show_new(path);
                    v.ui.window().with_winit_window(|w| glass::bring_forward(glass::hwnd(w)));
                });
            }
        })
    });
    if matches!(start, Some(Start::Sent)) {
        return Ok(());
    }
    crate::pick_renderer()?;
    let viewer = build()?;
    look::place_for_testing(viewer.ui.window());
    let _watch = look::on_change(|| with_viewer(|v| v.paint()));
    let styled = Cell::new(false);
    let (wheel, weak) = (Wheel::default(), viewer.ui.as_weak());
    viewer.ui.window().on_winit_window_event(move |window, event| {
        if wheel.takes(window, event, &weak) {
            return EventResult::PreventDefault;
        }
        if !styled.replace(true) {
            glass::sharp_icon(&window.window_handle(), glass::EXPLORER_ICON);
            Look::now().dress(&window.window_handle());
        }
        if let WindowEvent::DroppedFile(file) = event {
            let file = file.clone();
            on_ui_thread(move |v| v.show_new(file));
        }
        EventResult::Propagate
    });
    viewer.show(path);
    #[cfg(feature = "shots")]
    crate::shots::follow(&viewer.ui, |word, rest| {
        with_viewer(|v| match word {
            "show" => v.show_new(rest.into()),
            "inside" => v.open_inside(rest.parse().unwrap()),
            "zoom" => v.ui.invoke_zoom_to(rest.parse().unwrap(), 0.0, 0.0),
            _ => v.command(word),
        })
    });
    let done = viewer.ui.run();
    viewer.stop();
    drop(start);
    done
}

pub fn build() -> Result<Rc<Viewer>, slint::PlatformError> {
    let viewer = Rc::new(Viewer {
        ui: ViewerWindow::new()?,
        path: RefCell::default(),
        beside: RefCell::default(),
        player: RefCell::default(),
        id: Newest::default(),
        page: Newest::default(),
        turns: Cell::new(0),
        has: Cell::new(0),
        sharpen: Timer::default(),
        inside: Rc::default(),
        icons_started: Cell::new(false),
        trail: RefCell::default(),
    });
    viewer.ui.set_rows(viewer.inside.clone().into());
    VIEWER.set(Some(viewer.clone()));
    viewer.ui.on_command(|name| with_viewer(|v| v.command(&name)));
    viewer.ui.on_open_inside(|row| with_viewer(|v| v.open_inside(row as usize)));
    viewer.ui.on_seek(|part| {
        with_viewer(|v| {
            if let Some(player) = &*v.player.borrow() {
                player.seek(player.times().1 * part.clamp(0.0, 1.0) as f64);
            }
        })
    });
    viewer.ui.on_size_changed(|| with_viewer(|v| v.sharpen_soon()));
    viewer.paint();
    Ok(viewer)
}

impl Viewer {
    fn paint(&self) {
        let look = Look::now();
        look.paint(self.ui.global::<Theme>());
        self.ui.window().with_winit_window(|w| look.dress(&w));
    }

    fn stop(&self) {
        *self.player.borrow_mut() = None;
    }

    fn next_id(&self) -> u64 {
        self.id.next()
    }

    /// Sharpening the old picture would take the number of the new one, which then never comes.
    fn next_picture(&self) -> u64 {
        self.sharpen.stop();
        self.has.set(0);
        self.next_id()
    }

    fn show_new(&self, path: PathBuf) {
        self.trail.borrow_mut().clear();
        self.show(path);
    }

    fn open_inside(&self, row: usize) {
        if let Some(path) = self.inside.path(row) {
            self.trail.borrow_mut().push(self.path.borrow().clone());
            self.show(path);
        }
    }

    fn back(&self) {
        let last = self.trail.borrow_mut().pop();
        if let Some(folder) = last {
            self.show(folder);
        }
    }

    pub fn show(&self, path: PathBuf) {
        self.stop();
        self.turns.set(0);
        self.ui.set_name(crate::tab::title(&path).into());
        self.ui.set_problem(SharedString::new());
        self.ui.set_can_go_back(!self.trail.borrow().is_empty());
        let known = self.beside.borrow().contains(&path);
        *self.path.borrow_mut() = path.clone();
        self.show_place();
        let id = self.next_picture();
        if photo::is_photo(&path) {
            if !known {
                let path = path.clone();
                std::thread::spawn(move || {
                    let beside = photo::beside(&path);
                    on_ui_thread(move |v| {
                        if *v.path.borrow() == path {
                            *v.beside.borrow_mut() = beside;
                            v.show_place();
                        }
                    });
                });
            }
            return self.load(id, path, true);
        }
        let newest = self.id.clone();
        std::thread::spawn(move || {
            let Some(_turn) = newest.turn(id) else { return };
            shell::init_thread();
            if path.is_dir() {
                let items = listing::read(&path, false).map(|mut items| {
                    listing::sort(&mut items, listing::SortBy::Name, true);
                    items
                });
                return on_ui_thread(move |v| v.show_folder(id, path, items));
            }
            let (info, content, media) = (preview::describe(&path), preview::read(&path), preview::plays(&path));
            on_ui_thread(move |v| v.show_content(id, info, content, media.then_some(path)));
        });
    }

    /// Reads the photo as large as it is on the screen, which keeps it sharp and saves memory.
    fn load(&self, id: u64, path: PathBuf, new: bool) {
        let scale = self.ui.window().scale_factor();
        let room = (self.ui.get_area_w() * scale, self.ui.get_area_h() * scale);
        let (turns, wanted) = (self.turns.get(), self.ui.get_wanted());
        let newest = self.id.clone();
        std::thread::spawn(move || {
            let Some(_turn) = newest.turn(id) else { return };
            shell::init_thread();
            let fit = |(w, h): (u32, u32)| {
                if new { (w as f32 * (room.0 / w as f32).min(room.1 / h as f32).min(1.0)).round() as u32 } else { wanted as u32 }
            };
            let loaded = photo::load(&path, turns, fit);
            let info = preview::describe(&path);
            on_ui_thread(move |v| {
                if v.id.get() != id {
                    return;
                }
                match loaded {
                    Ok(photo) => v.show_photo(photo, info, new),
                    Err(_) if new => {
                        v.clear();
                        v.ui.set_info(info.into());
                        v.ui.set_problem("SearchMate can't show this picture. It may be damaged, or Windows has no support for this kind.".into());
                    }
                    Err(_) => {}
                }
            });
        });
    }

    fn show_photo(&self, photo: Photo, info: String, new: bool) {
        let (w, h) = photo.full;
        self.has.set(photo.image.width as i32);
        if new {
            self.clear();
            self.ui.set_info(format!("{w} x {h}   {info}").into());
        }
        self.ui.set_picture(rows::to_thumbnail(&photo.image));
        self.ui.set_photo_w(w as i32);
        self.ui.set_photo_h(h as i32);
    }

    fn sharpen_soon(&self) {
        if self.has.get() == 0 {
            return;
        }
        self.sharpen.start(TimerMode::SingleShot, SHARPEN, || {
            with_viewer(|v| {
                if v.ui.get_photo_w() > 0 && v.ui.get_wanted() != v.has.get() {
                    let path = v.path.borrow().clone();
                    v.load(v.next_id(), path, false);
                }
            })
        });
    }

    fn clear(&self) {
        self.ui.set_folder(false);
        self.ui.set_current(-1);
        self.inside.set(PathBuf::new(), Rc::default());
        self.ui.set_photo_w(0);
        self.ui.set_photo_h(0);
        self.ui.set_zoom(1.0);
        self.ui.set_off_x(0.0);
        self.ui.set_off_y(0.0);
        self.ui.set_media(false);
        self.ui.set_pages(0);
        self.ui.set_picture(Image::default());
        self.ui.set_text(SharedString::new());
        self.ui.set_code(ModelRc::default());
    }

    fn show_folder(&self, id: u64, path: PathBuf, items: std::io::Result<Vec<listing::Item>>) {
        if self.id.get() != id {
            return;
        }
        self.clear();
        self.ui.set_folder(true);
        let Ok(items) = items else {
            return self.ui.set_problem("SearchMate can't look inside this folder.".into());
        };
        self.ui.set_info(count(items.len(), "item").into());
        if items.is_empty() {
            return self.ui.set_problem("This folder is empty".into());
        }
        self.start_icons();
        self.inside.set_icon_px((ICON * self.ui.window().scale_factor()).round() as u32);
        self.inside.set(path, Rc::new(items));
    }

    fn start_icons(&self) {
        if self.icons_started.replace(true) {
            return;
        }
        for _ in 0..ICON_THREADS {
            let queue = self.inside.queue();
            std::thread::spawn(move || {
                shell::init_thread();
                loop {
                    let key = queue.next();
                    let icon = shell::thumbnail(&key.path, key.px);
                    on_ui_thread(move |v| v.inside.icon_ready(key, icon));
                }
            });
        }
    }

    fn show_content(&self, id: u64, info: String, content: Content, media: Option<PathBuf>) {
        if self.id.get() != id {
            return;
        }
        self.clear();
        self.ui.set_info(info.into());
        match content {
            Content::Text(text) => self.ui.set_text(text.into()),
            Content::Code(lines) => {
                let (widest, code) = preview::code_model(lines);
                self.ui.set_widest(widest);
                self.ui.set_code(code);
            }
            Content::Pages(count, first) => {
                self.ui.set_pages(count as i32);
                self.ui.set_page(0);
                self.ui.set_picture(first.map(|i| rows::to_image(&i)).unwrap_or_default());
            }
            Content::Picture(image) => self.ui.set_picture(image.map(|i| rows::to_thumbnail(&i)).unwrap_or_default()),
        }
        if let Some(path) = media.filter(|_| !cfg!(test)) {
            self.ui.set_media(true);
            // The controls have to be laid out before the free space for the picture is known.
            Timer::single_shot(Duration::from_millis(30), move || {
                with_viewer(|v| {
                    if v.id.get() == id {
                        let window = v.ui.window().with_winit_window(|w| glass::hwnd(w)).unwrap_or(0);
                        *v.player.borrow_mut() = Player::start(window, &path, [0, 0, 0, 0]);
                        v.ui.set_media(v.player.borrow().is_some());
                        v.follow_player(id);
                    }
                })
            });
        }
    }

    fn follow_player(&self, id: u64) {
        let player = self.player.borrow();
        let Some(player) = player.as_ref().filter(|_| self.id.get() == id) else { return };
        let (at, total) = player.times();
        self.ui.set_time(preview::clock(at, total).into());
        self.ui.set_progress(if total > 0.0 { (at / total) as f32 } else { 0.0 });
        self.ui.set_playing(player.playing());
        let area = [self.ui.get_area_x(), self.ui.get_area_y(), self.ui.get_area_w(), self.ui.get_area_h()];
        preview::place(player, area.map(|v| v * self.ui.window().scale_factor()));
        Timer::single_shot(TICK, move || with_viewer(|v| v.follow_player(id)));
    }

    fn show_place(&self) {
        let beside = self.beside.borrow();
        let at = beside.iter().position(|p| *p == *self.path.borrow());
        self.ui.set_place(at.map(|i| format!("{} of {}", i + 1, beside.len())).unwrap_or_default().into());
    }

    fn step(&self, by: isize) {
        let next = {
            let beside = self.beside.borrow();
            let at = beside.iter().position(|p| *p == *self.path.borrow());
            at.and_then(|i| beside.get(i.checked_add_signed(by)?)).cloned()
        };
        if let Some(next) = next {
            self.show(next);
        }
    }

    fn turn_page(&self, by: i32) {
        let page = self.ui.get_page() + by;
        if page < 0 || page >= self.ui.get_pages() {
            return;
        }
        self.ui.set_page(page);
        let (id, path) = (self.id.get(), self.path.borrow().clone());
        let (newest, turn) = (self.page.clone(), self.page.next());
        std::thread::spawn(move || {
            let Some(_turn) = newest.turn(turn) else { return };
            shell::init_thread();
            let image = Pdf::open(&path).ok().and_then(|pdf| pdf.page(page as u32, preview::PAGE_PX));
            on_ui_thread(move |v| {
                if v.id.get() == id && v.ui.get_page() == page {
                    v.ui.set_picture(image.map(|i| rows::to_image(&i)).unwrap_or_default());
                }
            });
        });
    }

    pub fn command(&self, name: &str) {
        let path = self.path.borrow().clone();
        match name {
            "close" => {
                self.stop();
                let _ = slint::quit_event_loop();
            }
            "back" => self.back(),
            "previous" => self.step(-1),
            "next" => self.step(1),
            "previous-page" => self.turn_page(-1),
            "next-page" => self.turn_page(1),
            "play" => {
                if let Some(player) = &*self.player.borrow() {
                    player.toggle();
                }
            }
            "turn" if self.ui.get_photo_w() > 0 => {
                self.turns.set((self.turns.get() + 1) % 4);
                self.load(self.next_picture(), path, true);
            }
            "full-screen" => {
                let window = self.ui.window();
                window.set_fullscreen(!window.is_fullscreen());
            }
            "folder" => show_in_folder(&path),
            "open" if self.ui.get_photo_w() <= 0 => {
                actions::open(&path.to_string_lossy());
                self.command("close");
            }
            _ => {}
        }
    }
}

fn show_in_folder(path: &Path) {
    if system::open_explorer(Some(path)).is_err() {
        actions::show_in_explorer(&path.to_string_lossy());
    }
}
