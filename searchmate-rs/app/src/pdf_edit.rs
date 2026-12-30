//! Adding to a PDF, changing it, and saving it, for the window in `pdf`.

use super::*;
use searchmate_core::face::Face;
use searchmate_core::pen::Picture;
use searchmate_core::work::{self, Job as Change};
use searchmate_core::{ink, photo};
use slint::{Model, Rgba8Pixel};

const INK_SIZE: (u32, u32) = (840, 280);
const INK_WIDTH: f32 = 2.6;
const SIGNATURE_WIDTH: f32 = 160.0;
const PHOTO_WIDTH: u32 = 1600;
const TEXT_SIZE: f32 = 12.0;
const MOST_STEPS: usize = 200;
const DOTS_PER_POINT: f32 = 96.0 / 72.0;
/// Files of a window that was stopped before it could remove them.
const LEFT_OVER: Duration = Duration::from_secs(2 * 24 * 60 * 60);

#[derive(Clone, PartialEq)]
pub(super) struct Placed {
    page: u32,
    /// Parts of the page.
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// In points.
    size: f32,
    text: String,
    color: slint::Color,
    picture: Option<(PathBuf, Image)>,
}

pub(super) struct Edits {
    /// The file that is shown. It is a working copy after the first change, so the user's file is never held or changed.
    pub(super) file: RefCell<PathBuf>,
    placed: RefCell<Vec<Placed>>,
    rows: Rc<VecModel<PdfItem>>,
    before: RefCell<Vec<(PathBuf, Vec<Placed>)>>,
    /// The step before the change that is being made right now is already kept.
    noted: Cell<bool>,
    changed: Cell<bool>,
    /// The file in the title is a copy that we made.
    ours: Cell<bool>,
    line: Cell<Option<(u32, usize, usize)>>,
    /// A line that was clicked before its page was read.
    waiting: Cell<Option<(f32, f32)>>,
    strokes: RefCell<Vec<Vec<(f32, f32)>>>,
    canvas: RefCell<SharedPixelBuffer<Rgba8Pixel>>,
    signature: RefCell<Option<Picture>>,
    ready: RefCell<Option<(PathBuf, Image)>>,
    files: Cell<u32>,
    busy: Cell<bool>,
    /// Everything on the pages counts as saved afterwards, so nothing may change until then.
    saving: Cell<bool>,
    leaving: Cell<bool>,
}

impl Default for Edits {
    fn default() -> Edits {
        Edits {
            file: RefCell::default(),
            placed: RefCell::default(),
            rows: Rc::default(),
            before: RefCell::default(),
            noted: Cell::new(false),
            changed: Cell::new(false),
            ours: Cell::new(false),
            line: Cell::new(None),
            waiting: Cell::new(None),
            strokes: RefCell::default(),
            canvas: RefCell::new(SharedPixelBuffer::new(INK_SIZE.0, INK_SIZE.1)),
            signature: RefCell::default(),
            ready: RefCell::default(),
            files: Cell::new(0),
            busy: Cell::new(false),
            saving: Cell::new(false),
            leaving: Cell::new(false),
        }
    }
}

fn folder() -> PathBuf {
    std::env::temp_dir().join("SearchMate PDF")
}

pub(super) fn clean_up() {
    let ours = format!("{}-", std::process::id());
    for file in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        let old = file.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > LEFT_OVER);
        if old || file.file_name().to_string_lossy().starts_with(&ours) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// `name (edited).pdf`, or with a number when that is taken.
fn free_name(path: &Path, what: &str, ext: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let names = std::iter::once(format!("{stem}{what}{ext}")).chain((2..).map(|i| format!("{stem}{what} {i}{ext}")));
    names.map(|name| path.with_file_name(name)).find(|p| !p.exists()).unwrap_or_else(|| path.to_owned())
}

fn picture_image(picture: &Picture) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&picture.pixels, picture.width, picture.height))
}

/// What a page item becomes for the program that writes it.
fn to_json(placed: &Placed) -> serde_json::Value {
    let color = [placed.color.red(), placed.color.green(), placed.color.blue()].map(|c| c as f32 / 255.0);
    match &placed.picture {
        Some((file, _)) => work::picture_item(placed.page, placed.x, placed.y, placed.w, placed.h, file),
        None => work::text_item(placed.page, placed.x, placed.y, placed.size, color, &placed.text),
    }
}

pub(super) fn connect(ui: &PdfWindow) {
    ui.on_tool_picked(|tool| with_reader(|r| r.pick_tool(tool)));
    ui.on_choose(|i| with_reader(|r| r.choose(i)));
    ui.on_item_moved(|i, x, y| with_reader(|r| r.move_item(i as usize, x, y)));
    ui.on_item_sized(|i, x| with_reader(|r| r.size_item(i as usize, x)));
    ui.on_item_typed(|i, text| with_reader(|r| r.type_item(i as usize, &text)));
    ui.on_item_color(|color| with_reader(|r| r.change_item(|item| item.color = color)));
    ui.on_line_done(|_| with_reader(|r| r.finish_line()));
    ui.on_ink_down(|x, y| with_reader(|r| r.ink(x, y, true)));
    ui.on_ink_move(|x, y| with_reader(|r| r.ink(x, y, false)));
    ui.on_ink_typed(|name| with_reader(|r| r.show_signature(ink::typed(&name))));
    ui.on_leave_answer(|answer| with_reader(|r| r.leave(answer)));
    ui.window().on_close_requested(|| {
        let mut stay = false;
        with_reader(|r| stay = r.asks_before_leaving());
        if stay { slint::CloseRequestResponse::KeepWindowShown } else { slint::CloseRequestResponse::HideWindow }
    });
}

impl Reader {
    pub(super) fn forget_edits(&self, file: &Path) {
        let e = &self.edits;
        e.file.replace(file.to_owned());
        e.placed.borrow_mut().clear();
        e.before.borrow_mut().clear();
        e.changed.set(false);
        e.ours.set(false);
        e.line.set(None);
        e.waiting.set(None);
        self.ui.set_items(e.rows.clone().into());
        self.ui.set_chosen(-1);
        self.ui.set_tool(0);
        self.ui.set_editing(false);
        self.tell_changed();
    }

    pub(super) fn has_changes(&self) -> bool {
        self.edits.changed.get()
    }

    fn tell_changed(&self) {
        self.ui.set_changed(self.edits.changed.get());
        self.ui.set_can_undo(!self.edits.before.borrow().is_empty());
        self.show_items();
    }

    fn new_file(&self, ext: &str) -> PathBuf {
        let number = self.edits.files.get() + 1;
        self.edits.files.set(number);
        let _ = std::fs::create_dir_all(folder());
        folder().join(format!("{}-{number}.{ext}", std::process::id()))
    }

    /// Keeps how it is now, for undo.
    fn remember(&self) {
        let mut before = self.edits.before.borrow_mut();
        if before.len() == MOST_STEPS {
            before.remove(0);
        }
        before.push((self.edits.file.borrow().clone(), self.edits.placed.borrow().clone()));
        self.edits.changed.set(true);
    }

    fn remember_once(&self) {
        if !self.edits.noted.replace(true) {
            self.remember();
        }
    }

    pub(super) fn show_items(&self) {
        let strip = self.strip.borrow();
        let placed = self.edits.placed.borrow();
        let rows: Vec<PdfItem> = if strip.tops.is_empty() {
            Vec::new()
        } else {
            let row = |p: &Placed| {
                let [x, y, w, h] = strip.page(p.page);
                PdfItem {
                    x: x + p.x * w,
                    y: y + p.y * h,
                    w: p.w * w,
                    h: p.h * h,
                    kind: p.picture.is_some() as i32,
                    text: p.text.as_str().into(),
                    size: p.size * DOTS_PER_POINT * strip.zoom,
                    color: p.color,
                    picture: p.picture.as_ref().map(|p| p.1.clone()).unwrap_or_default(),
                }
            };
            placed.iter().map(row).collect()
        };
        let model = &self.edits.rows;
        if model.row_count() == rows.len() {
            // Rows that stay the same are not made anew, so typing goes on.
            for (i, row) in rows.into_iter().enumerate() {
                if model.row_data(i).as_ref() != Some(&row) {
                    model.set_row_data(i, row);
                }
            }
        } else {
            model.set_vec(rows);
        }
        if let Some((page, from, to)) = self.edits.line.get() {
            let letters = self.letters.borrow();
            let text = letters.get(page as usize).and_then(|t| t.as_ref());
            if let Some([left, top, right, bottom]) = text.and_then(|t| letters::lines(t, from, to).first().copied()) {
                let [x, y, w, h] = strip.page(page);
                let part = |v: u16| v as f32 / FULL;
                self.ui.set_line_x(x + part(left) * w);
                self.ui.set_line_y(y + part(top) * h);
                self.ui.set_line_w(part(right - left) * w);
                self.ui.set_line_h(part(bottom - top) * h);
            }
        }
    }

    pub(super) fn pick_tool(&self, tool: i32) {
        if self.strip.borrow().tops.is_empty() {
            return;
        }
        self.finish_line();
        self.edits.waiting.set(None);
        self.ui.set_note(SharedString::new());
        self.choose(-1);
        let tool = if self.ui.get_tool() == tool { 0 } else { tool };
        self.ui.set_tool(tool);
        match tool {
            1 => self.note("Click where the text should go"),
            2 => self.note("Click the line you want to change"),
            3 => {
                self.ui.set_tool(0);
                self.edits.strokes.borrow_mut().clear();
                self.show_signature(ink::kept().and_then(|p| work::read_picture(&p)));
                self.ui.set_signing(true);
            }
            _ => {}
        }
    }

    fn show_signature(&self, picture: Option<Picture>) {
        self.edits.strokes.borrow_mut().clear();
        self.ui.set_ink(picture.as_ref().map(picture_image).unwrap_or_default());
        self.edits.signature.replace(picture);
    }

    fn ink(&self, x: f32, y: f32, first: bool) {
        let mut strokes = self.edits.strokes.borrow_mut();
        let mut canvas = self.edits.canvas.borrow_mut();
        if strokes.is_empty() {
            *canvas = SharedPixelBuffer::new(INK_SIZE.0, INK_SIZE.1);
            self.edits.signature.replace(None);
        }
        if first || strokes.is_empty() {
            strokes.push(Vec::new());
        }
        let point = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        let stroke = strokes.last_mut().unwrap();
        let from = stroke.last().copied().unwrap_or(point);
        stroke.push(point);
        let (w, h) = (INK_SIZE.0 as f32, INK_SIZE.1 as f32);
        let steps = ((point.0 - from.0) * w).hypot((point.1 - from.1) * h).ceil().max(1.0) as i32;
        let pixels = canvas.make_mut_slice();
        for step in 0..=steps {
            let part = step as f32 / steps as f32;
            let (cx, cy) = ((from.0 + (point.0 - from.0) * part) * w, (from.1 + (point.1 - from.1) * part) * h);
            for py in (cy - 4.0).max(0.0) as u32..((cy + 5.0) as u32).min(INK_SIZE.1) {
                for px in (cx - 4.0).max(0.0) as u32..((cx + 5.0) as u32).min(INK_SIZE.0) {
                    let far = (px as f32 - cx).hypot(py as f32 - cy);
                    let solid = ((INK_WIDTH + 0.5 - far).clamp(0.0, 1.0) * 255.0) as u8;
                    let pixel = &mut pixels[(py * INK_SIZE.0 + px) as usize];
                    let [r, g, b] = ink::COLOR;
                    *pixel = Rgba8Pixel { r, g, b, a: pixel.a.max(solid) };
                }
            }
        }
        self.ui.set_ink(Image::from_rgba8(canvas.clone()));
    }

    fn use_signature(&self) {
        let strokes = std::mem::take(&mut *self.edits.strokes.borrow_mut());
        let shape = INK_SIZE.0 as f32 / INK_SIZE.1 as f32;
        let picture = if strokes.is_empty() { self.edits.signature.take() } else { ink::drawn(&strokes, shape) };
        let Some(picture) = picture else { return self.note("Draw your signature or type your name first") };
        let file = self.new_file("png");
        if !ink::save(&picture, &file) {
            return self.note("The signature could not be saved. The disk may be full.");
        }
        if let Some(kept) = ink::kept() {
            let _ = ink::save(&picture, &kept);
        }
        self.edits.ready.replace(Some((file, picture_image(&picture))));
        self.ui.set_signing(false);
        self.ui.set_tool(3);
        self.note("Click where the signature should go");
    }

    fn photo_signature(&self) {
        let owner = self.window();
        std::thread::spawn(move || {
            let Some(file) = shell::pick_file(owner, ("Pictures", "*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.heic;*.tif;*.tiff"), None) else { return };
            let found = photo::load(&file, 0, |full| full.0.min(PHOTO_WIDTH)).ok().and_then(|photo| {
                let (width, height) = (photo.image.width, photo.image.height);
                let mut pixels = photo.image.pixels;
                for p in pixels.chunks_exact_mut(4).filter(|p| p[3] != 0 && p[3] != 255) {
                    let solid = p[3] as u32;
                    p[..3].iter_mut().for_each(|c| *c = (*c as u32 * 255 / solid).min(255) as u8);
                }
                ink::from_photo(&Picture { pixels, width, height })
            });
            on_ui_thread(move |r| match found {
                Some(picture) => r.show_signature(Some(picture)),
                None => r.note("No signature was found in that picture"),
            });
        });
    }

    /// Whether the click was for a tool.
    pub(super) fn use_tool(&self, x: f32, y: f32) -> bool {
        self.finish_line();
        self.choose(-1);
        let tool = self.ui.get_tool();
        if tool == 0 || self.edits.busy.get() || self.strip.borrow().tops.is_empty() {
            return false;
        }
        self.ui.set_note(SharedString::new());
        if tool == 2 {
            self.start_line(x, y);
            return true;
        }
        let page = self.strip.borrow().at(y);
        let ([left, top, wide, high], zoom) = (self.strip.borrow().page(page), self.strip.borrow().zoom);
        let picture = if tool == 3 { self.edits.ready.borrow().clone() } else { None };
        let dot = DOTS_PER_POINT * zoom;
        let (w, h) = match &picture {
            Some((_, image)) => {
                let size = image.size();
                let w = (SIGNATURE_WIDTH * dot).min(wide * 0.6);
                (w, w * size.height as f32 / size.width.max(1) as f32)
            }
            None => (0.0, TEXT_SIZE * dot),
        };
        let start = if picture.is_some() { x - w / 2.0 } else { x };
        self.remember();
        self.edits.noted.set(true);
        self.edits.placed.borrow_mut().push(Placed {
            page,
            x: ((start - left) / wide).clamp(0.0, 0.98),
            y: ((y - h / 2.0 - top) / high).clamp(0.0, 0.98),
            w: w / wide,
            h: if picture.is_some() { h / high } else { 0.0 },
            size: TEXT_SIZE,
            text: String::new(),
            color: slint::Color::from_rgb_u8(0, 0, 0),
            picture,
        });
        self.ui.set_chosen(self.edits.placed.borrow().len() as i32 - 1);
        self.ui.set_tool(0);
        self.tell_changed();
        true
    }

    pub(super) fn choose(&self, i: i32) {
        if self.edits.saving.get() && i >= 0 {
            return;
        }
        self.edits.noted.set(false);
        if self.ui.get_chosen() == i {
            return;
        }
        // Text that was never typed is not worth keeping.
        let empty = self.edits.placed.borrow().iter().position(|p| p.picture.is_none() && p.text.trim().is_empty());
        let mut i = i;
        if let Some(gone) = empty.filter(|e| *e as i32 != i) {
            self.edits.placed.borrow_mut().remove(gone);
            i -= (i > gone as i32) as i32;
            self.tell_changed();
        }
        self.ui.set_chosen(i);
    }

    fn change_item(&self, change: impl FnOnce(&mut Placed)) {
        let i = self.ui.get_chosen();
        if i < 0 || i as usize >= self.edits.placed.borrow().len() {
            return;
        }
        self.remember();
        change(&mut self.edits.placed.borrow_mut()[i as usize]);
        self.tell_changed();
    }

    fn type_item(&self, i: usize, text: &str) {
        if self.edits.saving.get() {
            return;
        }
        self.remember_once();
        if let Some(item) = self.edits.placed.borrow_mut().get_mut(i) {
            item.text = text.to_owned();
        }
        if !text.is_ascii() && text.lines().any(|line| Face::for_text("Arial", false, false, line).is_none()) {
            self.note("Some of these letters can't be put into a PDF. Take them out before you save.");
        }
        self.tell_changed();
    }

    fn move_item(&self, i: usize, by_x: f32, by_y: f32) {
        if (by_x == 0.0 && by_y == 0.0) || self.edits.saving.get() {
            return;
        }
        self.remember_once();
        {
            let strip = self.strip.borrow();
            let mut placed = self.edits.placed.borrow_mut();
            let Some(item) = placed.get_mut(i) else { return };
            let [left, top, wide, high] = strip.page(item.page);
            let (x, y) = (left + item.x * wide + by_x, top + item.y * high + by_y);
            let (pixels_w, pixels_h) = (item.w * wide, item.h * high);
            item.page = strip.at(y + pixels_h / 2.0);
            let [left, top, wide, high] = strip.page(item.page);
            (item.x, item.y) = (((x - left) / wide).clamp(-0.2, 0.98), ((y - top) / high).clamp(-0.1, 0.98));
            (item.w, item.h) = (pixels_w / wide, pixels_h / high);
        }
        self.tell_changed();
    }

    fn size_item(&self, i: usize, by: f32) {
        self.remember_once();
        {
            let strip = self.strip.borrow();
            let mut placed = self.edits.placed.borrow_mut();
            let Some(item) = placed.get_mut(i) else { return };
            let wide = strip.page(item.page)[2];
            if item.picture.is_some() {
                let new = (item.w + by / wide).clamp(0.02, 1.0);
                item.h *= new / item.w;
                item.w = new;
            } else {
                item.size = (item.size + by / (DOTS_PER_POINT * strip.zoom) * 0.2).clamp(4.0, 200.0);
            }
        }
        self.tell_changed();
    }

    pub(super) fn start_waiting_line(&self, read: u32) {
        let Some((x, y)) = self.edits.waiting.get() else { return };
        if self.ui.get_tool() == 2 && !self.strip.borrow().tops.is_empty() && self.strip.borrow().at(y) == read {
            self.start_line(x, y);
        }
    }

    fn start_line(&self, x: f32, y: f32) {
        self.edits.waiting.set(None);
        let page = self.strip.borrow().at(y);
        // After a change the letters from before it stay in place until the page is read again.
        if page >= self.read.get() || self.letters.borrow().get(page as usize).is_none_or(|l| l.is_none()) {
            self.edits.waiting.set(Some((x, y)));
            return self.note("Reading the text of this page");
        }
        let found = self.spot(x, y).and_then(|(page, at)| {
            let letters = self.letters.borrow();
            let text = letters[page as usize].as_ref()?;
            let (mut from, mut to) = letters::line(text, at);
            while from < to && text[from].c == ' ' {
                from += 1;
            }
            while from < to && text[to - 1].c == ' ' {
                to -= 1;
            }
            let [_, top, _, bottom] = *letters::lines(text, from, to).first()?;
            let [_, page_top, _, high] = self.strip.borrow().page(page);
            let at = (y - page_top) / high * FULL;
            let near = (bottom - top) as f32;
            (at > top as f32 - near && at < bottom as f32 + near).then(|| (page, from, to, letters::text(text, from, to)))
        });
        let Some((page, from, to, text)) = found else {
            return self.note("There is no text here that can be changed");
        };
        self.edits.line.set(Some((page, from, to)));
        self.ui.set_line_text(text.into());
        self.show_items();
        self.ui.set_editing(true);
    }

    pub(super) fn finish_line(&self) {
        self.ui.set_editing(false);
        let Some((page, from, to)) = self.edits.line.take() else { return };
        let text = self.ui.get_line_text().to_string();
        let same = self.letters.borrow().get(page as usize).and_then(|t| t.as_ref()).is_some_and(|t| letters::text(t, from, to) == text);
        if same || self.edits.busy.get() {
            return;
        }
        let (file, password, new) = (self.edits.file.borrow().clone(), self.password.borrow().clone(), self.new_file("pdf"));
        self.in_background("Changing the text", move || work::run(&file, &password, &new, Change::Retype { page, from, to, text }).map(|_| new), |r, done| match done {
            Ok(new) => {
                r.remember();
                r.edits.file.replace(new);
                r.tell_changed();
                r.show_again();
            }
            Err(wrong) => r.note(&wrong),
        });
    }

    fn cancel_line(&self) {
        self.edits.line.set(None);
        self.ui.set_editing(false);
    }

    fn undo(&self) {
        if self.edits.busy.get() {
            return;
        }
        self.cancel_line();
        let Some((file, placed)) = self.edits.before.borrow_mut().pop() else { return };
        self.edits.noted.set(false);
        self.ui.set_chosen(-1);
        self.edits.placed.replace(placed);
        self.edits.changed.set(!self.edits.before.borrow().is_empty());
        let other = self.edits.file.replace(file.clone()) != file;
        self.tell_changed();
        if other {
            self.show_again();
        }
    }

    fn window(&self) -> isize {
        self.ui.window().with_winit_window(|w| glass::hwnd(w)).unwrap_or(0)
    }

    pub(super) fn is_busy(&self) -> bool {
        self.edits.busy.get()
    }

    pub(super) fn in_background<T: Send + 'static>(&self, note: &str, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&Rc<Reader>, T) + Send + 'static) {
        self.edits.busy.set(true);
        self.note.stop();
        self.ui.set_note(note.into());
        std::thread::spawn(move || {
            let result = work();
            on_ui_thread(move |r| {
                r.edits.busy.set(false);
                r.edits.saving.set(false);
                r.ui.set_note(SharedString::new());
                done(r, result);
            });
        });
    }

    /// Gives a file with everything that is on the pages now, from another thread.
    pub(super) fn whole(&self) -> impl FnOnce() -> Result<PathBuf, String> + Send + 'static {
        self.choose(-1);
        let (file, password, new) = (self.edits.file.borrow().clone(), self.password.borrow().clone(), self.new_file("pdf"));
        let items: Vec<_> = self.edits.placed.borrow().iter().filter(|p| p.picture.is_some() || !p.text.trim().is_empty()).map(to_json).collect();
        move || if items.is_empty() { Ok(file) } else { work::run(&file, &password, &new, Change::Place(items)).map(|_| new) }
    }

    fn save(&self) {
        self.finish_line();
        if self.edits.busy.get() {
            self.note("One moment, the last change is still being made. Then save again.");
            return self.edits.leaving.set(false);
        }
        if !self.edits.changed.get() {
            return self.note("There is nothing to save");
        }
        let path = self.path.borrow().clone();
        let to = if self.edits.ours.get() { path } else { free_name(&path, " (edited)", "pdf") };
        self.save_to(to);
    }

    pub(super) fn save_to(&self, to: PathBuf) {
        let whole = self.whole();
        let work = move || -> Result<(PathBuf, PathBuf), String> {
            let whole = whole()?;
            let part = to.with_extension("pdf.part");
            let copied = std::fs::copy(&whole, &part).and_then(|_| std::fs::rename(&part, &to));
            copied.map_err(|_| {
                let _ = std::fs::remove_file(&part);
                "It can't be saved there. The folder may be protected, or the file is open in another program. Use More, Save a copy as PDF.".to_owned()
            })?;
            Ok((whole, to))
        };
        self.edits.saving.set(true);
        self.in_background("Saving", work, |r, done| match done {
            Ok((whole, to)) => {
                if r.edits.leaving.get() {
                    return drop(slint::quit_event_loop());
                }
                let name = crate::tab::title(&to);
                r.path.replace(to);
                r.forget_edits(&whole);
                r.edits.ours.set(true);
                r.ui.set_name(name.as_str().into());
                r.show_again();
                r.note(&format!("Saved as {name}"));
            }
            Err(wrong) => {
                r.edits.leaving.set(false);
                r.note(&wrong);
            }
        });
    }

    fn export(&self, kind: &'static str) {
        self.finish_line();
        if self.edits.busy.get() {
            return;
        }
        let path = self.path.borrow().clone();
        let owner = self.window();
        if kind == "as-pictures" {
            return self.export_to(kind, free_name(&path, " pictures", ""));
        }
        let (name, what, ext) = match kind {
            "as-word" => ("Word document", "", "docx"),
            "as-text" => ("Text", "", "txt"),
            "as-smaller" => ("PDF", " (smaller)", "pdf"),
            _ => ("PDF", " (copy)", "pdf"),
        };
        let offered = free_name(&path, what, ext);
        std::thread::spawn(move || {
            if let Some(to) = shell::pick_file(owner, (name, &format!("*.{ext}")), Some(&offered)) {
                on_ui_thread(move |r| r.export_to(kind, to));
            }
        });
    }

    pub(super) fn export_to(&self, kind: &str, to: PathBuf) {
        let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
        if same(&to, &self.path.borrow()) && !self.edits.ours.get() {
            return self.note("Pick another name, so that the original stays as it is");
        }
        let change = match kind {
            "as-word" => Change::Word,
            "as-text" => Change::Text,
            "as-pictures" => Change::Pictures,
            "as-smaller" => Change::Smaller,
            _ => return self.save_to(to),
        };
        let smaller = kind == "as-smaller";
        let (whole, password) = (self.whole(), self.password.borrow().clone());
        let name = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.in_background("Saving", move || work::run(&whole()?, &password, &to, change), move |r, done| match done {
            Ok((before, after)) if smaller => r.note(&format!("Saved as {name}: {} instead of {}", shell::format_size(after), shell::format_size(before))),
            Ok(_) => r.note(&format!("Saved as {name}")),
            Err(wrong) => r.note(&wrong),
        });
    }

    pub(super) fn asks_before_leaving(&self) -> bool {
        self.finish_line();
        self.choose(-1);
        let asks = self.has_changes() || self.is_busy();
        self.ui.set_leaving(asks);
        asks
    }

    fn leave(&self, answer: i32) {
        self.ui.set_leaving(false);
        match answer {
            1 => drop(slint::quit_event_loop()),
            2 => {
                self.edits.leaving.set(true);
                self.save();
            }
            _ => {}
        }
    }

    /// Whether the command was one for changing the file.
    pub(super) fn edit_command(&self, name: &str) -> bool {
        match name {
            "save" => self.save(),
            "undo" => self.undo(),
            "as-word" => self.export("as-word"),
            "as-text" => self.export("as-text"),
            "as-pictures" => self.export("as-pictures"),
            "as-pdf" => self.export("as-pdf"),
            "as-smaller" => self.export("as-smaller"),
            "sign-use" => self.use_signature(),
            "sign-clear" => self.show_signature(None),
            "sign-photo" => self.photo_signature(),
            "text-smaller" => self.change_item(|i| i.size = (i.size / 1.15).max(4.0)),
            "text-larger" => self.change_item(|i| i.size = (i.size * 1.15).min(200.0)),
            "delete-item" => {
                let i = self.ui.get_chosen();
                if i >= 0 && (i as usize) < self.edits.placed.borrow().len() {
                    self.remember();
                    self.edits.placed.borrow_mut().remove(i as usize);
                    self.ui.set_chosen(-1);
                    self.tell_changed();
                }
            }
            "escape" if self.ui.get_leaving() => self.ui.set_leaving(false),
            "escape" if self.ui.get_more() => self.ui.set_more(false),
            "escape" if self.ui.get_signing() => self.ui.set_signing(false),
            "escape" if self.ui.get_editing() => self.cancel_line(),
            "escape" if self.ui.get_chosen() >= 0 => self.choose(-1),
            "escape" if self.ui.get_tool() != 0 => self.ui.set_tool(0),
            _ => return false,
        }
        true
    }

    #[cfg(feature = "shots")]
    pub(super) fn edit_shot(&self, word: &str, rest: &str) -> bool {
        let mut parts = rest.splitn(2, ' ');
        let (first, second) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        match word {
            "tool" => self.pick_tool(rest.parse().unwrap_or(0)),
            "click" => {
                let (x, y) = (first.parse().unwrap_or(0.0), second.parse().unwrap_or(0.0));
                self.press(x + self.ui.get_scroll_x(), y + self.ui.get_scroll_y(), false);
            }
            "type" => self.type_item(self.ui.get_chosen().max(0) as usize, &rest.replace("|", "\n")),
            "line" => {
                self.ui.set_line_text(rest.into());
                self.finish_line();
            }
            "store" => self.save(),
            "menu" => self.ui.set_more(true),
            "size" => self.ui.window().set_size(slint::LogicalSize::new(first.parse().unwrap_or(1000.0), second.parse().unwrap_or(900.0))),
            "drag" => self.move_item(0, first.parse().unwrap_or(0.0), second.parse().unwrap_or(0.0)),
            "grow" => self.size_item(0, first.parse().unwrap_or(0.0)),
            "sign" => self.show_signature(ink::typed(rest)),
            "scribble" => (0..60).for_each(|i| self.ink(0.1 + i as f32 * 0.013, 0.5 + (i as f32 * 0.5).sin() * 0.3, i == 0)),
            "export" => self.export_to(first, second.into()),
            "edits" => println!(
                "items {} chosen {} changed {} undo {} busy {} note {:?} name {:?} editing {:?}",
                self.edits.placed.borrow().len(), self.ui.get_chosen(), self.has_changes(), self.edits.before.borrow().len(), self.edits.busy.get(), self.ui.get_note(), self.ui.get_name(), self.ui.get_line_text()
            ),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_get_names_that_are_free() {
        let folder = std::env::temp_dir().join(format!("searchmate-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("plan.v2.pdf");
        assert_eq!(free_name(&path, " (edited)", "pdf"), folder.join("plan.v2 (edited).pdf"));
        std::fs::write(folder.join("plan.v2 (edited).pdf"), "").unwrap();
        assert_eq!(free_name(&path, " (edited)", "pdf"), folder.join("plan.v2 (edited) 2.pdf"));
        assert_eq!(free_name(&path, " pictures", ""), folder.join("plan.v2 pictures"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
