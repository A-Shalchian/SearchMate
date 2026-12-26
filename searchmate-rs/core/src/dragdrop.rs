use crate::fileops::{Mode, ODD_NAME, misread};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use windows::Win32::Foundation::{E_INVALIDARG, HWND, POINT, POINTL};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropSource, IDropTarget,
    IDropTarget_Impl, OleInitialize, OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, CLSID_DragDropHelper, DragQueryFileW, HDROP, IDropTargetHelper, ILFree,
    SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SHParseDisplayName,
};
use windows::core::{Error, HSTRING, Ref, Result, implement};

pub fn data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    shell_items(paths, |items| unsafe { items.BindToHandler(None, &BHID_DataObject) })
}

pub(crate) fn shell_items<T>(
    paths: &[PathBuf], f: impl FnOnce(windows::Win32::UI::Shell::IShellItemArray) -> Result<T>,
) -> Result<T> {
    if paths.iter().any(|path| misread(path)) {
        return Err(Error::new(E_INVALIDARG, ODD_NAME));
    }
    let mut ids: Vec<*const ITEMIDLIST> = Vec::new();
    for path in paths {
        let mut id = std::ptr::null_mut();
        if unsafe { SHParseDisplayName(&HSTRING::from(path.as_path()), None, &mut id, 0, None) }.is_ok() {
            ids.push(id);
        }
    }
    let result = unsafe { SHCreateShellItemArrayFromIDLists(&ids) }.and_then(f);
    ids.into_iter().for_each(|id| unsafe { ILFree(Some(id)) });
    result
}

/// Dragging blocks its thread until the mouse is released, so it gets its own and the window keeps drawing.
/// The two threads share mouse input for that time. Call from the thread that owns the window.
pub fn start(paths: Vec<PathBuf>, on_done: impl FnOnce() + Send + 'static) {
    let ui_thread = unsafe { GetCurrentThreadId() };
    let _ = unsafe { ReleaseCapture() };
    std::thread::spawn(move || {
        unsafe {
            if OleInitialize(None).is_ok() {
                let me = GetCurrentThreadId();
                let _ = AttachThreadInput(me, ui_thread, true);
                if let Ok(data) = data_object(&paths) {
                    // The result is ignored on purpose. Whoever takes the files moves them, and
                    // deleting the originals here on a "moved" answer could lose them.
                    let _ = SHDoDragDrop(
                        None, &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                    );
                }
                let _ = AttachThreadInput(me, ui_thread, false);
                OleUninitialize();
            }
        }
        on_done();
    });
}

pub struct Hover<'a> {
    pub x: i32,
    pub y: i32,
    pub files: &'a [PathBuf],
    pub ctrl: bool,
    pub shift: bool,
}

pub trait DropHandler {
    /// What dropping here would do, or None if this spot takes no files.
    fn over(&self, hover: &Hover) -> Option<Mode>;
    fn leave(&self);
    fn dropped(&self, hover: &Hover);
}

#[implement(IDropTarget)]
struct Target {
    window: HWND,
    handler: Box<dyn DropHandler>,
    files: RefCell<Vec<PathBuf>>,
    allowed: Cell<DROPEFFECT>,
    picture: Option<IDropTargetHelper>,
}

impl Target_Impl {
    fn hover<T>(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL, f: impl FnOnce(&Hover) -> T) -> T {
        let mut point = POINT { x: at.x, y: at.y };
        let _ = unsafe { ScreenToClient(self.window, &mut point) };
        let files = self.files.borrow().clone();
        f(&Hover { x: point.x, y: point.y, files: &files, ctrl: keys.contains(MK_CONTROL), shift: keys.contains(MK_SHIFT) })
    }

    fn effect(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL) -> DROPEFFECT {
        if self.files.borrow().is_empty() {
            return DROPEFFECT_NONE;
        }
        let allowed = self.allowed.get();
        match self.hover(keys, at, |h| self.handler.over(h)) {
            Some(Mode::Move) if allowed.contains(DROPEFFECT_MOVE) => DROPEFFECT_MOVE,
            Some(_) if allowed.contains(DROPEFFECT_COPY) => DROPEFFECT_COPY,
            _ => DROPEFFECT_NONE,
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        *self.files.borrow_mut() = data.as_ref().map(files_in).unwrap_or_default();
        unsafe {
            self.allowed.set(*effect);
            *effect = self.effect(keys, at);
            if let Some(p) = &self.picture {
                let _ = p.DragEnter(self.window, data.as_ref(), &POINT { x: at.x, y: at.y }, *effect);
            }
        }
        Ok(())
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            self.allowed.set(*effect);
            *effect = self.effect(keys, at);
            if let Some(p) = &self.picture {
                let _ = p.DragOver(&POINT { x: at.x, y: at.y }, *effect);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.files.borrow_mut().clear();
        self.handler.leave();
        if let Some(p) = &self.picture {
            let _ = unsafe { p.DragLeave() };
        }
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            self.allowed.set(*effect);
            let wanted = self.effect(keys, at);
            if let Some(p) = &self.picture {
                let _ = p.Drop(data.as_ref(), &POINT { x: at.x, y: at.y }, wanted);
            }
            if wanted != DROPEFFECT_NONE {
                // A source that only offers a copy must get a copy, even if a move was asked for.
                let keys = if wanted == DROPEFFECT_COPY { MK_CONTROL } else { MK_SHIFT };
                self.hover(keys, at, |h| self.handler.dropped(h));
            }
            // Answering "moved" tells the source to delete its files, and ours may still be copying them.
            *effect = if wanted == DROPEFFECT_COPY { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
        }
        self.files.borrow_mut().clear();
        self.handler.leave();
        Ok(())
    }
}

fn files_in(data: &IDataObject) -> Vec<PathBuf> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe {
        let Ok(mut medium) = data.GetData(&format) else { return Vec::new() };
        let drop = HDROP(medium.u.hGlobal.0);
        let files = (0..DragQueryFileW(drop, u32::MAX, None))
            .map(|i| {
                let mut name = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let len = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&name[..len]))
            })
            .collect();
        ReleaseStgMedium(&mut medium);
        files
    }
}

fn target(window: isize, handler: Box<dyn DropHandler>) -> IDropTarget {
    let picture = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok();
    Target {
        window: HWND(window as _),
        handler,
        files: RefCell::default(),
        allowed: Cell::new(DROPEFFECT_NONE),
        picture,
    }
    .into()
}

/// Replaces the window library's own drop target, which only reports files after they are dropped.
pub fn accept(window: isize, handler: Box<dyn DropHandler>) -> bool {
    unsafe {
        let _ = OleInitialize(None);
        let _ = RevokeDragDrop(HWND(window as _));
        RegisterDragDrop(HWND(window as _), &target(window, handler)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    use windows::core::Interface;

    #[derive(Default)]
    struct Log(RefCell<Vec<String>>);

    impl DropHandler for Rc<Log> {
        fn over(&self, h: &Hover) -> Option<Mode> {
            (h.x >= 0).then_some(if h.ctrl { Mode::Copy } else { Mode::Move })
        }
        fn leave(&self) {
            self.0.borrow_mut().push("leave".into());
        }
        fn dropped(&self, h: &Hover) {
            self.0.borrow_mut().push(format!("{:?} ctrl {}", h.files, h.ctrl));
        }
    }

    #[test]
    fn a_drop_reports_files_and_never_tells_the_source_to_delete() {
        unsafe { OleInitialize(None).unwrap() };
        let file = std::env::temp_dir().join(format!("searchmate-drag-{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let data = data_object(&[file.clone()]).unwrap();
        let log = Rc::new(Log::default());
        let target = target(0, Box::new(log.clone()));
        let both = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        let at = |x| POINTL { x, y: 5 };
        unsafe {
            let mut effect = both;
            target.DragEnter(&data, MODIFIERKEYS_FLAGS(0), at(5), &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_MOVE);
            effect = both;
            target.DragOver(MK_CONTROL, at(5), &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_COPY);
            effect = both;
            target.DragOver(MK_CONTROL, at(-5), &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
            effect = both;
            target.Drop(&data, MODIFIERKEYS_FLAGS(0), at(5), &mut effect).unwrap();
            assert_ne!(effect, DROPEFFECT_MOVE);
            effect = DROPEFFECT_COPY;
            target.DragEnter(&data, MODIFIERKEYS_FLAGS(0), at(5), &mut effect).unwrap();
            effect = DROPEFFECT_COPY;
            target.Drop(&data, MODIFIERKEYS_FLAGS(0), at(5), &mut effect).unwrap();
        }
        let files = format!("{:?}", [&file]);
        assert_eq!(*log.0.borrow(), [format!("{files} ctrl false"), "leave".into(), format!("{files} ctrl true"), "leave".into()]);
        assert!(target.cast::<IDropTarget>().is_ok());
        std::fs::remove_file(file).unwrap();
    }
}
