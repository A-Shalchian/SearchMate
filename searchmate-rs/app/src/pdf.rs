//! A window that shows a whole PDF as one long strip of pages.

use crate::look::{self, Look};
use crate::smooth::Wheel;
use crate::{PdfItem, PdfMark, PdfPage, PdfWindow, Theme};
use searchmate_core::letters::{self, Letter};
use searchmate_core::pages::{Pdf, Refused, Sheet};
use searchmate_core::print::{self, Printed};
use searchmate_core::{actions, glass, metrics, shell, system};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{ComponentHandle, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, Timer, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

#[path = "pdf_edit.rs"]
mod edit;

const GAP: f32 = 12.0;
const LEAST_ZOOM: f32 = 0.1;
const MOST_ZOOM: f32 = 8.0;
/// Fitting the width stops here, so a small page does not fill a wide screen.
const MOST_FIT: f32 = 1.6;
/// A page with more pixels than this is drawn smaller and stretched, to keep memory low.
const MOST_PIXELS: f32 = 16_000_000.0;
/// Pages kept above and below the ones on the screen.
const SPARE: u32 = 1;
const SIZES_AT_ONCE: u32 = 50;
const NOTE_TIME: Duration = Duration::from_secs(4);
const FULL: f32 = u16::MAX as f32;

type Spot = (u32, usize);

thread_local! {
    static READER: RefCell<Option<Rc<Reader>>> = const { RefCell::new(None) };
}

fn with_reader(f: impl FnOnce(&Rc<Reader>)) {
    if let Some(reader) = READER.with_borrow(|r| r.clone()) {
        f(&reader);
    }
}

fn on_ui_thread(f: impl FnOnce(&Rc<Reader>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_reader(f));
}

pub fn is_pdf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

enum Job {
    Open { id: u64, path: PathBuf, password: String },
    /// Pages with the width in pixels, most wanted first. Takes the place of what was asked before.
    Draw(Vec<(u32, u32)>),
}

/// Where the pages are, one under the other.
#[derive(Default)]
struct Strip {
    /// At 96 dots per inch.
    sizes: Vec<(f32, f32)>,
    tops: Vec<f32>,
    zoom: f32,
    wide: f32,
    high: f32,
}

impl Strip {
    fn lay_out(&mut self, zoom: f32, room: f32) {
        self.zoom = zoom;
        let mut y = GAP;
        self.tops.clear();
        for (_, h) in &self.sizes {
            self.tops.push(y);
            y += h * zoom + GAP;
        }
        self.high = y;
        self.wide = (self.widest() * zoom + 2.0 * GAP).max(room);
    }

    fn widest(&self) -> f32 {
        self.sizes.iter().map(|s| s.0).fold(0.0, f32::max)
    }

    /// Left, top, width and height.
    fn page(&self, i: u32) -> [f32; 4] {
        let (w, h) = self.sizes[i as usize];
        [(self.wide - w * self.zoom) / 2.0, self.tops[i as usize], w * self.zoom, h * self.zoom]
    }

    fn at(&self, y: f32) -> u32 {
        self.tops.partition_point(|top| *top <= y).saturating_sub(1) as u32
    }

    fn fit(&self, room: f32) -> f32 {
        ((room - 2.0 * GAP - 14.0) / self.widest().max(1.0)).clamp(LEAST_ZOOM, MOST_FIT)
    }
}

/// How many pixels wide a page is drawn.
fn pixels((w, h): (f32, f32), scale: f32) -> u32 {
    let most = (MOST_PIXELS * w / h).sqrt();
    (w * scale).min(most).round().max(1.0) as u32
}

struct Reader {
    ui: PdfWindow,
    path: RefCell<PathBuf>,
    password: RefCell<String>,
    /// Goes up with every file, so that late answers can be dropped.
    id: Cell<u64>,
    strip: RefCell<Strip>,
    /// True until the user picks a size.
    fits: Cell<bool>,
    drawn: RefCell<HashMap<u32, (u32, Image)>>,
    asked: RefCell<Vec<(u32, u32)>>,
    letters: RefCell<Vec<Option<Vec<Letter>>>>,
    read: Cell<u32>,
    selected: Cell<Option<(Spot, Spot)>>,
    words: RefCell<String>,
    finds: RefCell<Vec<(u32, usize, usize)>>,
    looked_at: Cell<usize>,
    jobs: Sender<Job>,
    note: Timer,
    shown: Cell<bool>,
    /// The next file is the same one after a change, so the view stays.
    again: Cell<bool>,
    edits: edit::Edits,
}

pub fn run(path: PathBuf) -> Result<(), slint::PlatformError> {
    // The PDF reader of Windows does not take / in a path.
    let path = std::path::absolute(&path).unwrap_or(path);
    // The file opens while the window is still being made.
    let ((jobs, todo), (ready, wait)) = (channel(), channel());
    std::thread::spawn(move || work(todo, wait));
    let _ = jobs.send(Job::Open { id: 1, path: path.clone(), password: String::new() });
    crate::pick_renderer()?;
    let reader = build(jobs)?;
    let _ = ready.send(());
    look::place_for_testing(reader.ui.window());
    let _watch = look::on_change(|| with_reader(|r| r.paint()));
    let styled = Cell::new(false);
    let (wheel, weak) = (Wheel::default(), reader.ui.as_weak());
    reader.ui.window().on_winit_window_event(move |window, event| {
        if wheel.takes(window, event, &weak) {
            return EventResult::PreventDefault;
        }
        if !styled.replace(true) {
            glass::sharp_icon(&window.window_handle(), glass::EXPLORER_ICON);
            Look::now().dress(&window.window_handle());
            glass::fit_on_screen(glass::hwnd(&window.window_handle()));
        }
        match event {
            WindowEvent::DroppedFile(file) if is_pdf(file) => {
                let file = file.clone();
                on_ui_thread(move |r| if r.has_changes() || r.is_busy() { system::open_view(&file) } else { r.open(file, String::new()) });
            }
            WindowEvent::ScaleFactorChanged { .. } => on_ui_thread(|r| r.show_view()),
            _ => {}
        }
        EventResult::Propagate
    });
    reader.open(path, String::new());
    #[cfg(feature = "shots")]
    crate::shots::follow(&reader.ui, |word, rest| {
        with_reader(|r| match word {
            _ if r.edit_shot(word, rest) => {}
            "find" => {
                r.ui.invoke_open_find();
                r.find(rest);
            }
            "go" => r.go_to(rest),
            "unlock" => r.unlock(rest),
            "memory" => println!("{:?} pages kept {}", searchmate_core::idle::process_memory_mb(), r.drawn.borrow().len()),
            "state" => println!(
                "page {} of {} zoom {} read {} finds {} found {:?} problem {:?} locked {}",
                r.ui.get_page(), r.ui.get_count(), r.ui.get_zoom(), r.read.get(), r.finds.borrow().len(), r.ui.get_found(), r.ui.get_problem(), r.ui.get_locked()
            ),
            "selection" => println!("{:?}", r.selection().chars().take(200).collect::<String>()),
            _ => r.command(word),
        })
    });
    let done = reader.ui.run();
    edit::clean_up();
    done
}

fn build(jobs: Sender<Job>) -> Result<Rc<Reader>, slint::PlatformError> {
    let reader = Rc::new(Reader {
        ui: PdfWindow::new()?,
        path: RefCell::default(),
        password: RefCell::default(),
        id: Cell::new(0),
        strip: RefCell::default(),
        fits: Cell::new(true),
        drawn: RefCell::default(),
        asked: RefCell::default(),
        letters: RefCell::default(),
        read: Cell::new(0),
        selected: Cell::new(None),
        words: RefCell::default(),
        finds: RefCell::default(),
        looked_at: Cell::new(0),
        jobs,
        note: Timer::default(),
        shown: Cell::new(false),
        again: Cell::new(false),
        edits: edit::Edits::default(),
    });
    READER.set(Some(reader.clone()));
    let ui = &reader.ui;
    ui.on_command(|name| with_reader(|r| r.command(&name)));
    ui.on_zoom_at(|by, x, y| with_reader(|r| r.zoom_to(r.ui.get_zoom() * by, x, y)));
    ui.on_view_changed(|| with_reader(|r| r.show_view()));
    // The new size is not in place yet while Slint tells about it.
    ui.on_area_changed(|| Timer::single_shot(Duration::ZERO, || with_reader(|r| r.area_changed())));
    ui.on_press(|x, y, longer| with_reader(|r| r.press(x, y, longer)));
    ui.on_drag(|x, y| with_reader(|r| r.drag(x, y)));
    ui.on_double_press(|x, y| with_reader(|r| r.select_word(x, y)));
    ui.on_find(|words| with_reader(|r| r.find(&words)));
    ui.on_go_to(|page| with_reader(|r| r.go_to(&page)));
    ui.on_unlock(|word| with_reader(|r| r.unlock(&word)));
    edit::connect(ui);
    reader.paint();
    Ok(reader)
}

/// Opens and draws, away from the window's thread.
fn work(jobs: Receiver<Job>, ready: Receiver<()>) {
    shell::init_thread();
    let mut open: Option<(u64, Pdf)> = None;
    let mut sizes: Vec<(f32, f32)> = Vec::new();
    let mut pages = 0;
    let mut todo: Vec<(u32, u32)> = Vec::new();
    loop {
        let idle = todo.is_empty() && sizes.len() as u32 >= pages;
        let job = if idle { jobs.recv().map_err(|_| TryRecvError::Disconnected) } else { jobs.try_recv() };
        match job {
            Ok(Job::Draw(wanted)) => {
                todo = wanted;
                continue;
            }
            Ok(Job::Open { id, path, password }) => {
                (open, pages) = (None, 0);
                todo.clear();
                sizes.clear();
                let opened = Pdf::unlock(&path, &password).and_then(|pdf| {
                    let first = pdf.size(0).ok_or(Refused::Damaged)?;
                    Ok((pdf, first))
                });
                if id == 1 {
                    let _ = ready.recv();
                }
                match opened {
                    Ok((pdf, first)) => {
                        pages = pdf.pages();
                        sizes.push(first);
                        open = Some((id, pdf));
                        on_ui_thread(move |r| r.opened(id, pages, first));
                    }
                    Err(why) => on_ui_thread(move |r| r.refused(id, why, !password.is_empty())),
                }
                continue;
            }
            Err(TryRecvError::Disconnected) => return,
            Err(TryRecvError::Empty) => {}
        }
        let Some((id, pdf)) = &open else { continue };
        let id = *id;
        if !todo.is_empty() {
            let (page, width) = todo.remove(0);
            let sheet = pdf.sheet(page, width);
            on_ui_thread(move |r| r.page_drawn(id, page, width, sheet));
        } else {
            let until = (sizes.len() as u32 + SIZES_AT_ONCE).min(pages);
            for i in sizes.len() as u32..until {
                sizes.push(pdf.size(i).unwrap_or(sizes[0]));
            }
            if until == pages {
                let sizes = sizes.clone();
                on_ui_thread(move |r| r.sizes_known(id, sizes));
            }
        }
    }
}

impl Reader {
    fn paint(&self) {
        let look = Look::now();
        look.paint(self.ui.global::<Theme>());
        self.ui.window().with_winit_window(|w| look.dress(&w));
    }

    fn open(&self, path: PathBuf, password: String) {
        let id = self.id.get() + 1;
        self.id.set(id);
        self.ui.set_name(crate::tab::title(&path).into());
        self.ui.set_problem(SharedString::new());
        self.ui.set_locked(false);
        self.ui.set_count(0);
        self.ui.set_found(SharedString::new());
        *self.strip.borrow_mut() = Strip::default();
        self.fits.set(true);
        self.drawn.borrow_mut().clear();
        self.asked.borrow_mut().clear();
        self.letters.borrow_mut().clear();
        self.finds.borrow_mut().clear();
        self.read.set(0);
        self.selected.set(None);
        self.shown.set(false);
        self.again.set(false);
        self.forget_edits(&path);
        self.show_view();
        *self.path.borrow_mut() = path.clone();
        *self.password.borrow_mut() = password.clone();
        if id > 1 {
            let _ = self.jobs.send(Job::Open { id, path, password });
        }
    }

    /// Shows the changed file in the place of the one before it.
    fn show_again(&self) {
        let id = self.id.get() + 1;
        self.id.set(id);
        self.again.set(true);
        self.shown.set(false);
        self.selected.set(None);
        self.finds.borrow_mut().clear();
        self.read.set(0);
        self.asked.borrow_mut().clear();
        self.drawn.borrow_mut().values_mut().for_each(|d| d.0 = 0);
        let (path, password) = (self.edits.file.borrow().clone(), self.password.borrow().clone());
        let _ = self.jobs.send(Job::Open { id, path, password });
    }

    fn unlock(&self, word: &str) {
        let path = self.path.borrow().clone();
        self.open(path, word.to_owned());
    }

    fn refused(&self, id: u64, why: Refused, tried: bool) {
        if self.id.get() != id {
            return;
        }
        match why {
            Refused::NeedsPassword => {
                self.ui.set_wrong_password(tried);
                self.ui.set_locked(true);
            }
            Refused::Damaged => self.ui.set_problem("SearchMate can't open this PDF. It may be damaged, or it was moved.".into()),
        }
    }

    /// Until all sizes are known, every page counts as large as the first.
    fn opened(&self, id: u64, pages: u32, first: (f32, f32)) {
        if self.id.get() != id {
            return;
        }
        if self.again.replace(false) && self.strip.borrow().sizes.len() == pages as usize {
            return self.show_view();
        }
        self.strip.borrow_mut().sizes = vec![first; pages as usize];
        *self.letters.borrow_mut() = (0..pages).map(|_| None).collect();
        self.ui.set_count(pages as i32);
        self.area_changed();
        self.ui.invoke_scroll_to(0.0, 0.0);
    }

    fn sizes_known(&self, id: u64, sizes: Vec<(f32, f32)>) {
        if self.id.get() != id || self.strip.borrow().sizes == sizes {
            return;
        }
        let (page, part) = self.place();
        self.strip.borrow_mut().sizes = sizes;
        self.lay_out(if self.fits.get() { None } else { Some(self.strip.borrow().zoom) });
        self.return_to(page, part);
    }

    /// The page at the top, and how much of it is above the window.
    fn place(&self) -> (u32, f32) {
        let strip = self.strip.borrow();
        if strip.sizes.is_empty() {
            return (0, 0.0);
        }
        let y = self.ui.get_scroll_y();
        let page = strip.at(y);
        let [_, top, _, h] = strip.page(page);
        (page, (y - top) / h)
    }

    fn return_to(&self, page: u32, part: f32) {
        let y = {
            let strip = self.strip.borrow();
            if page as usize >= strip.sizes.len() {
                return;
            }
            let [_, top, _, h] = strip.page(page);
            top + h * part
        };
        self.ui.invoke_scroll_to(self.ui.get_scroll_x(), y);
    }

    /// Without a zoom the pages fit the width.
    fn lay_out(&self, zoom: Option<f32>) {
        let room = self.ui.get_area_w();
        let mut strip = self.strip.borrow_mut();
        let zoom = zoom.unwrap_or_else(|| strip.fit(room));
        strip.lay_out(zoom, room);
        self.ui.set_zoom(zoom);
        self.ui.set_content_w(strip.wide);
        self.ui.set_content_h(strip.high);
    }

    fn area_changed(&self) {
        if self.strip.borrow().sizes.is_empty() {
            return;
        }
        let new = self.strip.borrow().tops.is_empty();
        let (page, part) = if new { (0, 0.0) } else { self.place() };
        self.lay_out(if self.fits.get() { None } else { Some(self.strip.borrow().zoom) });
        if new { self.ui.invoke_scroll_to(0.0, 0.0) } else { self.return_to(page, part) }
    }

    /// The spot under `x` and `y` in the window stays where it is.
    fn zoom_to(&self, zoom: f32, x: f32, y: f32) {
        if self.strip.borrow().sizes.is_empty() {
            return;
        }
        self.fits.set(false);
        let zoom = zoom.clamp(LEAST_ZOOM, MOST_ZOOM);
        let (page, part_x, part_y) = {
            let strip = self.strip.borrow();
            let at = self.ui.get_scroll_y() + y;
            let page = strip.at(at);
            let [left, top, w, h] = strip.page(page);
            (page, (self.ui.get_scroll_x() + x - left) / w, (at - top) / h)
        };
        self.lay_out(Some(zoom));
        let [left, top, w, h] = self.strip.borrow().page(page);
        self.ui.invoke_scroll_to(left + w * part_x - x, top + h * part_y - y);
    }

    /// Hands the window the pages it can see, and asks for the ones that are not drawn at this size.
    fn show_view(&self) {
        let strip = self.strip.borrow();
        if strip.tops.is_empty() {
            self.ui.set_pages(ModelRc::default());
            self.ui.set_marks(ModelRc::default());
            return;
        }
        let (y, room) = (self.ui.get_scroll_y(), self.ui.get_area_h());
        let (first, last) = (strip.at(y), strip.at(y + room));
        self.ui.set_page(strip.at(y + room / 3.0) as i32 + 1);
        let scale = self.ui.window().scale_factor();
        let count = strip.sizes.len() as u32;
        let kept = first.saturating_sub(SPARE)..(last + 1 + SPARE).min(count);
        let mut drawn = self.drawn.borrow_mut();
        drawn.retain(|page, _| kept.contains(page));
        let pages: Vec<PdfPage> = (first..=last)
            .map(|i| {
                let [x, y, w, h] = strip.page(i);
                PdfPage { x, y, w, h, picture: drawn.get(&i).map(|d| d.1.clone()).unwrap_or_default() }
            })
            .collect();
        let wanted: Vec<(u32, u32)> = (first..=last)
            .chain(last + 1..kept.end)
            .chain(kept.start..first)
            .map(|i| (i, pixels(strip.sizes[i as usize], strip.zoom * scale)))
            .filter(|(i, width)| drawn.get(i).is_none_or(|d| d.0 != *width))
            .collect();
        drop((strip, drawn));
        self.ui.set_pages(ModelRc::new(VecModel::from(pages)));
        self.show_marks(first, last);
        self.show_items();
        if *self.asked.borrow() != wanted {
            *self.asked.borrow_mut() = wanted.clone();
            let _ = self.jobs.send(Job::Draw(wanted));
        }
    }

    fn page_drawn(&self, id: u64, page: u32, width: u32, sheet: Option<Sheet>) {
        if self.id.get() != id {
            return;
        }
        self.asked.borrow_mut().retain(|a| *a != (page, width));
        let image = sheet.map(|s| Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(&s.pixels, s.width, s.height)));
        self.drawn.borrow_mut().insert(page, (width, image.unwrap_or_default()));
        self.show_view();
        if !self.shown.replace(true) {
            metrics::report("first_page_ms", format!("{:.1}", metrics::ms_since_process_start()));
            self.read_letters();
        }
    }

    fn read_letters(&self) {
        let (id, pages) = (self.id.get(), self.ui.get_count() as u32);
        let (path, password) = (self.edits.file.borrow().clone(), self.password.borrow().clone());
        std::thread::spawn(move || {
            letters::read(&path, &password, pages, |page, letters| {
                let (tell, still) = channel();
                on_ui_thread(move |r| {
                    let _ = tell.send(r.letters_read(id, page, letters));
                });
                still.recv().unwrap_or(false)
            });
            on_ui_thread(move |r| {
                if r.id.get() == id {
                    r.read.set(pages);
                    r.show_found();
                }
            });
        });
    }

    fn letters_read(&self, id: u64, page: u32, letters: Vec<Letter>) -> bool {
        if self.id.get() != id {
            return false;
        }
        let words = self.words.borrow().clone();
        let more = letters::find(&letters, &words);
        self.letters.borrow_mut()[page as usize] = Some(letters);
        self.read.set(page + 1);
        if !words.is_empty() {
            let first = self.finds.borrow().is_empty() && !more.is_empty();
            self.finds.borrow_mut().extend(more.into_iter().map(|(from, to)| (page, from, to)));
            if first { self.look_at(0) } else { self.show_found() }
        }
        self.start_waiting_line(page);
        true
    }

    fn show_marks(&self, first: u32, last: u32) {
        let (strip, letters) = (self.strip.borrow(), self.letters.borrow());
        let mut marks = Vec::new();
        let mut mark = |page: u32, from: usize, to: usize, kind: i32| {
            let Some(Some(text)) = letters.get(page as usize) else { return };
            let [x, y, w, h] = strip.page(page);
            for [left, top, right, bottom] in letters::lines(text, from, to) {
                let part = |v: u16| v as f32 / FULL;
                marks.push(PdfMark {
                    x: x + part(left) * w,
                    y: y + part(top) * h,
                    w: part(right - left) * w,
                    h: part(bottom - top) * h,
                    kind,
                });
            }
        };
        let finds = self.finds.borrow();
        let from = finds.partition_point(|f| f.0 < first);
        for (i, (page, from, to)) in finds.iter().enumerate().skip(from).take_while(|(_, f)| f.0 <= last) {
            mark(*page, *from, *to, 1 + (i == self.looked_at.get()) as i32);
        }
        if let Some((from, to)) = self.selection_ends() {
            for page in first.max(from.0)..=last.min(to.0) {
                mark(page, if page == from.0 { from.1 } else { 0 }, if page == to.0 { to.1 } else { usize::MAX }, 0);
            }
        }
        self.ui.set_marks(ModelRc::new(VecModel::from(marks)));
    }

    fn refresh_marks(&self) {
        let (y, room) = (self.ui.get_scroll_y(), self.ui.get_area_h());
        let ends = {
            let strip = self.strip.borrow();
            (!strip.tops.is_empty()).then(|| (strip.at(y), strip.at(y + room)))
        };
        if let Some((first, last)) = ends {
            self.show_marks(first, last);
        }
    }

    fn spot(&self, x: f32, y: f32) -> Option<Spot> {
        let strip = self.strip.borrow();
        if strip.tops.is_empty() {
            return None;
        }
        let page = strip.at(y);
        let [left, top, w, h] = strip.page(page);
        let letters = self.letters.borrow();
        let text = letters.get(page as usize)?.as_ref()?;
        Some((page, letters::nearest(text, (x - left) / w * FULL, (y - top) / h * FULL)))
    }

    fn press(&self, x: f32, y: f32, longer: bool) {
        if self.use_tool(x, y) {
            return self.selected.set(None);
        }
        let to = self.spot(x, y);
        let from = self.selected.get().filter(|_| longer).map(|s| s.0).or(to);
        self.selected.set(from.zip(to));
        self.refresh_marks();
    }

    fn drag(&self, x: f32, y: f32) {
        if let Some((from, to)) = self.selected.get().zip(self.spot(x, y)).map(|(s, to)| (s.0, to)) {
            self.selected.set(Some((from, to)));
            self.refresh_marks();
        }
    }

    fn select_word(&self, x: f32, y: f32) {
        if let Some((page, at)) = self.spot(x, y) {
            let word = self.letters.borrow()[page as usize].as_ref().map(|text| letters::word(text, at));
            self.selected.set(word.map(|(from, to)| ((page, from), (page, to))));
            self.refresh_marks();
        }
    }

    fn selection_ends(&self) -> Option<(Spot, Spot)> {
        self.selected.get().filter(|(a, b)| a != b).map(|(a, b)| (a.min(b), a.max(b)))
    }

    fn selection(&self) -> String {
        let Some((from, to)) = self.selection_ends() else { return String::new() };
        let letters = self.letters.borrow();
        let part = |page: u32| {
            let text = letters.get(page as usize)?.as_ref()?;
            Some(letters::text(text, if page == from.0 { from.1 } else { 0 }, if page == to.0 { to.1 } else { text.len() }))
        };
        (from.0..=to.0).filter_map(part).collect::<Vec<_>>().join("\r\n")
    }

    fn copy(&self) {
        let text = self.selection();
        if !text.is_empty() {
            self.note(if actions::copy_text(&text) { "Copied" } else { "Another program is using the clipboard. Try again." });
        }
    }

    fn note(&self, text: &str) {
        self.ui.set_note(text.into());
        self.note.start(slint::TimerMode::SingleShot, NOTE_TIME, || with_reader(|r| r.ui.set_note(SharedString::new())));
    }

    fn find(&self, words: &str) {
        *self.words.borrow_mut() = words.to_owned();
        let finds: Vec<_> = {
            let letters = self.letters.borrow();
            let on = |(page, text): (usize, &Option<Vec<Letter>>)| {
                let finds = text.as_ref().map(|t| letters::find(t, words)).unwrap_or_default();
                finds.into_iter().map(move |(from, to)| (page as u32, from, to))
            };
            letters.iter().enumerate().flat_map(on).collect()
        };
        let here = self.ui.get_page() as u32 - (self.ui.get_page() > 0) as u32;
        let next = finds.partition_point(|f| f.0 < here);
        let next = if next < finds.len() { next } else { 0 };
        let any = !finds.is_empty();
        *self.finds.borrow_mut() = finds;
        self.looked_at.set(next);
        if any {
            self.look_at(next);
        } else {
            self.refresh_marks();
            self.show_found();
        }
    }

    fn show_found(&self) {
        let (count, reading) = (self.finds.borrow().len(), self.read.get() < self.ui.get_count() as u32);
        let empty = || self.letters.borrow().iter().flatten().all(|t| t.is_empty());
        let text = match count {
            _ if self.words.borrow().trim().is_empty() => String::new(),
            0 if reading => "Searching".into(),
            0 if empty() => "No text in this PDF".into(),
            0 => "Not found".into(),
            _ => format!("{} of {count}{}", self.looked_at.get() + 1, if reading { "+" } else { "" }),
        };
        self.ui.set_found(text.into());
    }

    fn look_at(&self, i: usize) {
        self.looked_at.set(i);
        self.show_found();
        let Some((page, from, to)) = self.finds.borrow().get(i).copied() else { return };
        let boxes = self.letters.borrow()[page as usize].as_ref().map(|t| letters::lines(t, from, to)).unwrap_or_default();
        let Some([left, top, right, bottom]) = boxes.first().copied() else { return };
        let [x, y, w, h] = self.strip.borrow().page(page);
        let place = |v: u16, start: f32, long: f32| start + v as f32 / FULL * long;
        let (left, right) = (place(left, x, w), place(right, x, w));
        let (top, bottom) = (place(top, y, h), place(bottom, y, h));
        let (now_x, now_y, room_w, room_h) = (self.ui.get_scroll_x(), self.ui.get_scroll_y(), self.ui.get_area_w(), self.ui.get_area_h());
        let to_x = if left < now_x || right > now_x + room_w { left - room_w / 3.0 } else { now_x };
        // The search box covers the first part of the window.
        let to_y = if top < now_y + 60.0 || bottom > now_y + room_h { top - room_h / 3.0 } else { now_y };
        self.ui.invoke_scroll_to(to_x, to_y);
    }

    fn step_find(&self, back: bool) {
        let count = self.finds.borrow().len();
        if count > 0 {
            self.look_at((self.looked_at.get() + if back { count - 1 } else { 1 }) % count);
        }
    }

    fn go_to(&self, page: &str) {
        let count = self.ui.get_count();
        if let Some(page) = page.trim().parse::<i32>().ok().filter(|_| count > 0) {
            let top = self.strip.borrow().tops[(page.clamp(1, count) - 1) as usize];
            self.ui.invoke_scroll_to(self.ui.get_scroll_x(), top - GAP / 2.0);
        }
    }

    fn print(&self) {
        self.finish_line();
        if self.is_busy() {
            return self.note("One moment, the last change is still being made. Then print again.");
        }
        let window = self.ui.window().with_winit_window(|w| glass::hwnd(w)).unwrap_or(0);
        let (whole, password) = (self.whole(), self.password.borrow().clone());
        let work = move || {
            shell::init_thread();
            whole().map(|path| print::ask(window, &path, &password))
        };
        self.in_background("Printing", work, |r, printed| match printed {
            Ok(Printed::Done) => r.note("Sent to the printer"),
            Ok(Printed::Failed) => r.note("Printing did not work. Check the printer and try again."),
            Ok(Printed::Cancelled) => {}
            Err(wrong) => r.note(&wrong),
        });
    }

    fn command(&self, name: &str) {
        if self.edit_command(name) {
            return;
        }
        let zoom = self.strip.borrow().zoom;
        let middle = (self.ui.get_area_w() / 2.0, self.ui.get_area_h() / 2.0);
        match name {
            "close" if self.asks_before_leaving() => {}
            "close" => drop(slint::quit_event_loop()),
            "larger" => self.zoom_to(zoom * 1.2, middle.0, middle.1),
            "smaller" => self.zoom_to(zoom / 1.2, middle.0, middle.1),
            "fit" => {
                self.fits.set(true);
                self.area_changed();
            }
            "next-page" => self.go_to(&(self.ui.get_page() + 1).to_string()),
            "previous-page" => self.go_to(&(self.ui.get_page() - 1).to_string()),
            "find-next" => self.step_find(false),
            "find-previous" => self.step_find(true),
            "copy" => self.copy(),
            "select-all" => {
                let last = self.letters.borrow().len().saturating_sub(1) as u32;
                self.selected.set(Some(((0, 0), (last, usize::MAX))));
                self.refresh_marks();
            }
            "print" if self.ui.get_count() > 0 => self.print(),
            "escape" => {
                if self.ui.window().is_fullscreen() && !self.ui.get_finding() {
                    self.ui.window().set_fullscreen(false);
                } else {
                    self.ui.invoke_close_find();
                    self.selected.set(None);
                    self.find("");
                }
            }
            "full-screen" => {
                let window = self.ui.window();
                window.set_fullscreen(!window.is_fullscreen());
            }
            "folder" => {
                let path = self.path.borrow();
                if system::open_explorer(Some(&path)).is_err() {
                    actions::show_in_explorer(&path.to_string_lossy());
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_lie_under_each_other() {
        let mut strip = Strip { sizes: vec![(100.0, 200.0), (300.0, 100.0), (100.0, 200.0)], ..Default::default() };
        strip.lay_out(2.0, 400.0);
        assert_eq!(strip.tops, [12.0, 424.0, 636.0]);
        assert_eq!((strip.wide, strip.high), (624.0, 1048.0));
        assert_eq!(strip.page(0), [212.0, 12.0, 200.0, 400.0]);
        assert_eq!([0.0, 12.0, 420.0, 424.0, 9999.0].map(|y| strip.at(y)), [0, 0, 0, 1, 2]);
        strip.lay_out(1.0, 1000.0);
        assert_eq!(strip.wide, 1000.0);
    }

    #[test]
    fn huge_pages_are_drawn_smaller() {
        assert_eq!(pixels((100.0, 200.0), 2.0), 200);
        let w = pixels((1000.0, 1000.0), 8.0);
        assert_eq!(w, 4000);
        assert_eq!(pixels((0.1, 100.0), 1.0), 1);
    }

    #[test]
    fn knows_a_pdf_by_its_name() {
        assert!(is_pdf(Path::new("a.PDF")) && !is_pdf(Path::new("pdf")) && !is_pdf(Path::new("a.pdf.txt")));
    }
}
