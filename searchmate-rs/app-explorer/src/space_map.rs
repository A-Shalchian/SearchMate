use crate::pane::Reveal;
use crate::{App, MapBlock, on_ui_thread, tab, with_app};
use searchmate_core::shell;
use searchmate_core::space::{self, Block, Node};
use slint::{ModelRc, Timer, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

const HEADER: f32 = 22.0;
const TICK: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct Map {
    root: RefCell<Option<Node>>,
    base: RefCell<PathBuf>,
    /// Which child was opened at each level below the root.
    way: RefCell<Vec<usize>>,
    /// For each block on screen, the steps from the shown folder to it.
    shown: RefCell<Vec<Vec<usize>>>,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
}

impl App {
    pub fn open_map(&self) {
        let path = self.pane().path();
        if searchmate_core::sftp::is_remote(&path) {
            return self.note("The disk space map works only on this computer's drives");
        }
        self.close_map();
        *self.map.base.borrow_mut() = path.clone();
        self.ui.set_map_open(true);
        self.ui.set_map_title(path.to_string_lossy().as_ref().into());
        let cancel = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(AtomicU64::new(0));
        *self.map.cancel.borrow_mut() = Some(cancel.clone());
        self.count_up(seen.clone(), cancel.clone());
        std::thread::spawn(move || {
            let root = space::scan(&path, tab::title(&path), &cancel, &seen);
            on_ui_thread(move |app| {
                if !cancel.swap(true, Relaxed) {
                    *app.map.root.borrow_mut() = Some(root);
                    app.draw_map();
                }
            });
        });
    }

    fn count_up(&self, seen: Arc<AtomicU64>, cancel: Arc<AtomicBool>) {
        if !cancel.load(Relaxed) {
            self.ui.set_map_info(format!("Measuring, {} so far", shell::format_size(seen.load(Relaxed))).into());
            Timer::single_shot(TICK, move || with_app(|app| app.count_up(seen, cancel)));
        }
    }

    pub fn close_map(&self) {
        if let Some(cancel) = self.map.cancel.borrow_mut().take() {
            cancel.store(true, Relaxed);
        }
        *self.map.root.borrow_mut() = None;
        self.map.way.borrow_mut().clear();
        self.map.shown.borrow_mut().clear();
        self.ui.set_map_blocks(ModelRc::default());
        self.ui.set_map_up(false);
        if self.ui.get_map_open() {
            self.ui.set_map_open(false);
            self.pane().ui.focus_list();
        }
    }

    pub fn draw_map(&self) {
        let root = self.map.root.borrow();
        let Some(mut node) = root.as_ref() else { return };
        let mut path = self.map.base.borrow().clone();
        for &i in self.map.way.borrow().iter() {
            node = &node.children[i];
            path.push(&node.name);
        }
        let area = Block { x: 0.0, y: 0.0, w: self.ui.get_map_width(), h: self.ui.get_map_height() };
        let (mut blocks, mut ways) = (Vec::new(), Vec::new());
        let sizes = |n: &Node| n.children.iter().map(|c| c.size).collect::<Vec<_>>();
        for (i, block) in space::layout(&sizes(node), node.size, area).into_iter().enumerate() {
            let child = &node.children[i];
            blocks.push(to_block(child, block, i, false));
            ways.push(vec![i]);
            let inside = Block { x: block.x + 3.0, y: block.y + HEADER, w: block.w - 6.0, h: block.h - HEADER - 3.0 };
            if child.is_dir && inside.w > 40.0 && inside.h > 24.0 {
                for (j, inner) in space::layout(&sizes(child), child.size, inside).into_iter().enumerate() {
                    if inner.w >= 4.0 && inner.h >= 4.0 {
                        blocks.push(to_block(&child.children[j], inner, i, true));
                        ways.push(vec![i, j]);
                    }
                }
            }
        }
        *self.map.shown.borrow_mut() = ways;
        self.ui.set_map_blocks(ModelRc::new(VecModel::from(blocks)));
        self.ui.set_map_up(!self.map.way.borrow().is_empty());
        self.ui.set_map_title(path.to_string_lossy().as_ref().into());
        self.ui.set_map_info(shell::format_size(node.size).into());
    }

    /// Opens a folder in the map. A file closes the map and is shown in the list.
    pub fn open_block(&self, i: usize) {
        let Some(way) = self.map.shown.borrow().get(i).cloned() else { return };
        let (mut path, mut folders, mut file) = (self.map.base.borrow().clone(), self.map.way.borrow().clone(), None);
        {
            let root = self.map.root.borrow();
            let Some(mut node) = root.as_ref() else { return };
            for &i in &folders {
                node = &node.children[i];
                path.push(&node.name);
            }
            for i in way {
                node = &node.children[i];
                if node.is_dir {
                    folders.push(i);
                    path.push(&node.name);
                } else {
                    file = Some(node.name.clone());
                }
            }
        }
        match file {
            Some(name) => {
                self.close_map();
                let pane = self.pane();
                pane.tabs.borrow_mut()[pane.active.get()].go(path);
                pane.open_location(Reveal::Names(vec![name]));
            }
            None => {
                *self.map.way.borrow_mut() = folders;
                self.draw_map();
            }
        }
    }

    pub fn map_up(&self) {
        if self.map.way.borrow_mut().pop().is_some() {
            self.draw_map();
        }
    }

    pub fn map_to_list(&self) {
        let path = PathBuf::from(self.ui.get_map_title().as_str());
        self.close_map();
        self.pane().go(path);
    }
}

fn to_block(node: &Node, block: Block, hue: usize, inner: bool) -> MapBlock {
    MapBlock {
        x: block.x,
        y: block.y,
        w: block.w,
        h: block.h,
        name: node.name.as_str().into(),
        size: shell::format_size(node.size).into(),
        hue: ((hue * 47 + 150) % 360) as f32,
        inner,
        folder: node.is_dir,
    }
}
