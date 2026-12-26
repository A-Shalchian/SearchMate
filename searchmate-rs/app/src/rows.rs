use crate::Row;
use crate::listing::Item;
use searchmate_core::{icon::Rgba, shell, tags::Tags};
use slint::{Image, Model, ModelNotify, ModelTracker, Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

const OWN_ICON: &[&str] = &["exe", "lnk", "ico", "url"];
const MAX_ICON_BYTES: usize = 32 << 20;
const MAX_WAITING: usize = 256;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct IconKey {
    pub path: String,
    /// 0 asks for the small list icon.
    pub px: u32,
    modified: u64,
}

#[derive(Default)]
pub struct IconQueue {
    waiting: Mutex<Vec<IconKey>>,
    added: Condvar,
}

impl IconQueue {
    /// Newest first, so the rows on screen load before the ones already scrolled past.
    pub fn next(&self) -> IconKey {
        let mut waiting = self.waiting.lock().unwrap();
        loop {
            match waiting.pop() {
                Some(key) => return key,
                None => waiting = self.added.wait(waiting).unwrap(),
            }
        }
    }
}

struct Cached {
    image: Image,
    bytes: usize,
    used: Cell<u64>,
}

/// The list only asks for the rows on screen, so text is formatted and icons are loaded
/// for those rows alone, however large the folder is.
#[derive(Default)]
pub struct Rows {
    items: RefCell<Rc<Vec<Item>>>,
    pub show_added: Cell<bool>,
    base: RefCell<PathBuf>,
    selected: RefCell<BTreeSet<usize>>,
    cut: RefCell<HashSet<PathBuf>>,
    icon_px: Cell<u32>,
    types: RefCell<HashMap<String, Image>>,
    icons: RefCell<HashMap<IconKey, Cached>>,
    icon_bytes: Cell<usize>,
    clock: Cell<u64>,
    waiting: RefCell<HashMap<IconKey, usize>>,
    queue: Arc<IconQueue>,
    /// What git says about each name in this folder.
    marks: RefCell<HashMap<String, i32>>,
    pub tags: Rc<RefCell<Tags>>,
    notify: ModelNotify,
}

impl Rows {
    pub fn queue(&self) -> Arc<IconQueue> {
        self.queue.clone()
    }

    pub fn set(&self, base: PathBuf, items: Rc<Vec<Item>>) {
        *self.base.borrow_mut() = base;
        *self.items.borrow_mut() = items;
        self.selected.borrow_mut().clear();
        self.forget_requests();
        self.notify.reset();
    }

    /// Same rows in the same order, with some details changed.
    pub fn update(&self, items: Rc<Vec<Item>>) {
        let old = self.items.replace(items.clone());
        for (row, _) in old.iter().zip(items.iter()).enumerate().filter(|(_, (a, b))| a != b) {
            self.notify.row_changed(row);
        }
    }

    pub fn new(tags: Rc<RefCell<Tags>>) -> Rows {
        Rows { tags, ..Rows::default() }
    }

    pub fn set_marks(&self, marks: HashMap<String, i32>) {
        if *self.marks.borrow() != marks {
            *self.marks.borrow_mut() = marks;
            self.redraw();
        }
    }

    pub fn redraw(&self) {
        for row in 0..self.row_count() {
            self.notify.row_changed(row);
        }
    }

    pub fn set_icon_px(&self, px: u32) {
        if self.icon_px.replace(px) != px {
            self.forget_requests();
            self.notify.reset();
        }
    }

    fn forget_requests(&self) {
        self.waiting.borrow_mut().clear();
        self.queue.waiting.lock().unwrap().clear();
    }

    pub fn release(&self) {
        self.set(PathBuf::new(), Rc::default());
        *self.types.borrow_mut() = HashMap::new();
        *self.icons.borrow_mut() = HashMap::new();
        self.icon_bytes.set(0);
    }

    pub fn items(&self) -> Rc<Vec<Item>> {
        self.items.borrow().clone()
    }

    pub fn path(&self, row: usize) -> Option<PathBuf> {
        let items = self.items.borrow();
        let item = items.get(row)?;
        Some(match &item.folder {
            Some(folder) => PathBuf::from(folder).join(&item.name),
            None => self.base.borrow().join(&item.name),
        })
    }

    pub fn selected(&self) -> Vec<usize> {
        self.selected.borrow().iter().copied().collect()
    }

    pub fn is_selected(&self, row: usize) -> bool {
        self.selected.borrow().contains(&row)
    }

    pub fn select(&self, rows: impl IntoIterator<Item = usize>) {
        let new: BTreeSet<usize> = rows.into_iter().collect();
        let old = self.selected.replace(new.clone());
        for &row in old.symmetric_difference(&new) {
            self.notify.row_changed(row);
        }
    }

    pub fn set_cut(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let new: HashSet<PathBuf> = paths.into_iter().collect();
        if new.is_empty() && self.cut.borrow().is_empty() {
            return;
        }
        *self.cut.borrow_mut() = new;
        self.redraw();
    }

    pub fn icon_ready(&self, key: IconKey, icon: Option<Rgba>) {
        let Some(row) = self.waiting.borrow_mut().remove(&key) else { return };
        let image = match &icon {
            Some(icon) if key.px == 0 => to_image(icon),
            Some(icon) => to_thumbnail(icon),
            None => match self.items().get(row) {
                Some(item) => self.type_icon(item),
                None => return,
            },
        };
        let bytes = icon.map_or(0, |i| i.pixels.len());
        self.icon_bytes.set(self.icon_bytes.get() + bytes);
        self.icons.borrow_mut().insert(key, Cached { image, bytes, used: Cell::new(self.tick()) });
        if self.icon_bytes.get() > MAX_ICON_BYTES {
            self.drop_oldest_icons();
        }
        self.notify.row_changed(row);
    }

    fn tick(&self) -> u64 {
        self.clock.set(self.clock.get() + 1);
        self.clock.get()
    }

    fn drop_oldest_icons(&self) {
        let mut icons = self.icons.borrow_mut();
        let mut ages: Vec<(u64, usize)> = icons.values().map(|c| (c.used.get(), c.bytes)).collect();
        ages.sort_unstable_by(|a, b| b.cmp(a));
        let mut kept = 0;
        let oldest = ages.iter().find(|(_, bytes)| {
            kept += bytes;
            kept > MAX_ICON_BYTES / 2
        });
        if let Some(&(oldest, _)) = oldest {
            icons.retain(|_, c| c.used.get() > oldest);
        }
        self.icon_bytes.set(icons.values().map(|c| c.bytes).sum());
    }

    fn icon(&self, row: usize, item: &Item) -> Image {
        let px = self.icon_px.get();
        if px == 0 && (item.is_dir || !OWN_ICON.contains(&extension(&item.name).as_str())) {
            return self.type_icon(item);
        }
        let Some(path) = item.bin.clone().or_else(|| self.path(row)) else { return Image::default() };
        let key = IconKey { path: path.to_string_lossy().into_owned(), px, modified: item.modified };
        if let Some(cached) = self.icons.borrow().get(&key) {
            cached.used.set(self.tick());
            return cached.image.clone();
        }
        if self.waiting.borrow_mut().insert(key.clone(), row).is_none() {
            let mut queue = self.queue.waiting.lock().unwrap();
            queue.push(key);
            if queue.len() > MAX_WAITING {
                self.waiting.borrow_mut().remove(&queue.remove(0));
            }
            self.queue.added.notify_one();
        }
        self.type_icon(item)
    }

    fn type_icon(&self, item: &Item) -> Image {
        let key = if item.is_dir { "\\".to_owned() } else { extension(&item.name) };
        if let Some(icon) = self.types.borrow().get(&key) {
            return icon.clone();
        }
        let icon = if item.is_dir { shell::folder_icon() } else { shell::type_icon(&key) };
        let icon = icon.map(|i| to_image(&i)).unwrap_or_default();
        self.types.borrow_mut().insert(key, icon.clone());
        icon
    }
}

fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

impl Model for Rows {
    type Data = Row;

    fn row_count(&self) -> usize {
        self.items.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<Row> {
        let items = self.items();
        let item = items.get(row)?;
        let cut = !self.cut.borrow().is_empty() && self.path(row).is_some_and(|p| self.cut.borrow().contains(&p));
        Some(Row {
            name: item.name.as_str().into(),
            icon: self.icon(row, item),
            modified: match item.note.as_ref().or(item.folder.as_ref().filter(|_| item.bin.is_none())) {
                Some(folder) => folder.as_str().into(),
                None => shell::format_time(if self.show_added.get() { item.added } else { item.modified }).into(),
            },
            size: if (item.folder.is_some() && item.bin.is_none()) || (item.is_dir && item.size == 0) { "".into() } else { shell::format_size(item.size).into() },
            place: item.folder.as_deref().filter(|_| item.bin.is_some()).unwrap_or_default().into(),
            selected: self.is_selected(row),
            cut,
            mark: if item.folder.is_none() { self.marks.borrow().get(&item.name).copied().unwrap_or(0) } else { 0 },
            tag: if self.tags.borrow().is_empty() { 0 } else { self.path(row).map_or(0, |p| self.tags.borrow().get(&p) as i32) },
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

pub fn to_image(icon: &Rgba) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&icon.pixels, icon.width, icon.height))
}

pub fn to_thumbnail(icon: &Rgba) -> Image {
    let pixels = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&icon.pixels, icon.width, icon.height);
    Image::from_rgba8_premultiplied(pixels)
}
