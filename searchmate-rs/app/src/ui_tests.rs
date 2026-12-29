use super::*;
use searchmate_core::Index;
use searchmate_core::dragdrop::{DropHandler, Hover};
use searchmate_core::fileops::Mode;
use searchmate_core::index::Filter;
use searchmate_core::places::BIN;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use slint::Model;
use slint::platform::{PointerEventButton, WindowEvent as Input};

fn press(app: &App, held: &[Key], key: impl Into<SharedString>) {
    let window = app.ui.window();
    let key = key.into();
    for k in held {
        window.dispatch_event(Input::KeyPressed { text: (*k).into() });
    }
    window.dispatch_event(Input::KeyPressed { text: key.clone() });
    window.dispatch_event(Input::KeyReleased { text: key });
    for k in held.iter().rev() {
        window.dispatch_event(Input::KeyReleased { text: (*k).into() });
    }
}

fn point(app: &App, x: f32, y: f32) {
    app.ui.window().dispatch_event(Input::PointerMoved { position: slint::LogicalPosition::new(x, y) });
}

fn button(app: &App, x: f32, y: f32, down: bool) {
    let (position, button) = (slint::LogicalPosition::new(x, y), PointerEventButton::Left);
    point(app, x, y);
    app.ui.window().dispatch_event(if down {
        Input::PointerPressed { position, button }
    } else {
        Input::PointerReleased { position, button }
    });
}

fn click(app: &App, x: f32, y: f32, button: PointerEventButton) {
    let position = slint::LogicalPosition::new(x, y);
    let window = app.ui.window();
    window.dispatch_event(Input::PointerMoved { position });
    window.dispatch_event(Input::PointerPressed { position, button });
    window.dispatch_event(Input::PointerReleased { position, button });
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        if started.elapsed() > Duration::from_secs(60) {
            with_app(|a| {
                panic!("timed out: {what}. path {:?} rows {:?} status {:?} message {:?}", a.pane().path(), names(a), a.ui.get_status(), a.ui.get_left_message())
            });
        }
        let (send, receive) = std::sync::mpsc::channel::<()>();
        Timer::single_shot(Duration::from_millis(10), move || drop(send));
        std::future::poll_fn(|cx| match receive.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Disconnected) => std::task::Poll::Ready(()),
            _ => {
                let waker = cx.waker().clone();
                Timer::single_shot(Duration::from_millis(10), move || waker.wake());
                std::task::Poll::Pending
            }
        })
        .await;
    }
}

/// Git makes its files read-only, and Windows does not delete those.
fn remove_git(dir: &std::path::Path) {
    fn writable(dir: &std::path::Path) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.path().is_dir() {
                writable(&entry.path());
            } else {
                let mut rights = entry.metadata().unwrap().permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                rights.set_readonly(false);
                std::fs::set_permissions(entry.path(), rights).unwrap();
            }
        }
    }
    writable(&dir.join(".git"));
    std::fs::remove_dir_all(dir.join(".git")).unwrap();
}

async fn pause() {
    let started = Instant::now();
    let mut first = true;
    until("pause", || !std::mem::take(&mut first) && started.elapsed() > Duration::from_millis(40)).await;
}

fn name(app: &App) -> Option<String> {
    app.pane().selected().map(|i| app.pane().rows.items()[i].name.clone())
}

fn picked(app: &App) -> Vec<String> {
    app.pane().rows.selected().into_iter().map(|i| app.pane().rows.items()[i].name.clone()).collect()
}

fn names(app: &App) -> Vec<String> {
    app.pane().rows.items().iter().map(|i| i.name.clone()).collect()
}

fn bitmap(path: &std::path::Path, w: u32, h: u32) {
    let line = (w * 3).div_ceil(4) * 4;
    let mut file = b"BM".to_vec();
    for n in [54 + line * h, 0, 54, 40, w, h, 1 | 24 << 16, 0, line * h, 0, 0, 0, 0] {
        file.extend(n.to_le_bytes());
    }
    file.resize((54 + line * h) as usize, 90);
    std::fs::write(path, file).unwrap();
}

async fn the_viewer(folder: std::path::PathBuf) {
    std::fs::create_dir_all(&folder).unwrap();
    bitmap(&folder.join("photo 2.bmp"), 2400, 1200);
    bitmap(&folder.join("photo 10.bmp"), 60, 40);
    std::fs::write(folder.join("words.txt"), "some words").unwrap();
    std::fs::write(folder.join("photo 20.png"), "not a picture").unwrap();

    let v = viewer::build().unwrap();
    v.ui.show().unwrap();
    let key = |key: &str| {
        v.ui.window().dispatch_event(Input::KeyPressed { text: key.into() });
        v.ui.window().dispatch_event(Input::KeyReleased { text: key.into() });
    };
    let right: SharedString = Key::RightArrow.into();
    let left: SharedString = Key::LeftArrow.into();
    let size = || (v.ui.get_photo_w(), v.ui.get_photo_h());

    v.show(folder.join("photo 2.bmp"));
    until("a photo", || size() == (2400, 1200) && v.ui.get_place() == "1 of 3").await;
    let wide = v.ui.get_picture().size().width;
    assert!(wide < 2400 && (wide as f32 - v.ui.get_area_w() * v.ui.window().scale_factor()).abs() < 2.0, "{wide}");
    key("+");
    key("+");
    until("a sharper picture after zooming", || v.ui.get_picture().size().width as i32 == v.ui.get_wanted() && v.ui.get_zoom() > 1.5).await;
    key("r");
    until("turned", || size() == (1200, 2400) && v.ui.get_zoom() == 1.0).await;

    key(&left);
    assert_eq!(v.ui.get_name(), "photo 2.bmp", "nothing comes before the first");
    key(&right);
    key(&left);
    until("back", || size() == (2400, 1200)).await;
    key("+");
    key(&right);
    until("the next one is 10, not 20", || v.ui.get_name() == "photo 10.bmp" && size() == (60, 40)).await;
    assert_eq!((v.ui.get_fit(), v.ui.get_place().as_str()), (1.0, "2 of 3"), "a small picture is not blown up");
    key(&right);
    until("a damaged picture gets a message", || !v.ui.get_problem().is_empty() && size() == (0, 0)).await;
    key(&left);
    until("and the next one works again", || v.ui.get_problem().is_empty() && size() == (60, 40)).await;
    v.show(folder.join("words.txt"));
    until("other files are shown too", || v.ui.get_text().contains("some words") && size() == (0, 0)).await;

    std::fs::create_dir(folder.join("empty")).unwrap();
    let inside = || v.ui.get_rows().iter().map(|r| r.name.to_string()).collect::<Vec<_>>();
    v.show(folder.clone());
    let all = ["empty", "photo 2.bmp", "photo 10.bmp", "photo 20.png", "words.txt"];
    until("a folder shows what is inside", || v.ui.get_folder() && inside() == all && v.ui.get_info() == "5 items").await;
    for _ in 0..3 {
        key(&right);
    }
    let (enter, back): (SharedString, SharedString) = (Key::Return.into(), Key::Backspace.into());
    key(&enter);
    until("a photo in the folder", || size() == (60, 40) && v.ui.get_can_go_back() && !v.ui.get_folder()).await;
    key(&back);
    until("back in the folder", || inside() == all && !v.ui.get_can_go_back() && size() == (0, 0)).await;
    key(&right);
    key(&enter);
    until("an empty folder says so", || v.ui.get_folder() && v.ui.get_problem().contains("empty") && inside().is_empty()).await;
    v.ui.hide().unwrap();
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn browse_tabs_search_and_sleep() {
    // Each window station has its own clipboard, so copying here leaves the real one alone.
    unsafe {
        use windows_sys::Win32::System::StationsAndDesktops::{CreateWindowStationW, SetProcessWindowStation};
        let station = CreateWindowStationW(std::ptr::null(), 0, 0x37f, std::ptr::null());
        assert!(!station.is_null() && SetProcessWindowStation(station) != 0);
    }
    i_slint_backend_testing::init_integration_test_with_system_time();
    let root = std::env::temp_dir().join(format!("sm-ui-{}", std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    std::fs::create_dir_all(root.join("alpha").join("deep")).unwrap();
    std::fs::create_dir_all(root.join("beta")).unwrap();
    std::fs::write(root.join("notes.txt"), "hello").unwrap();
    std::fs::write(root.join("alpha").join("deep").join("report.exe"), "x").unwrap();

    let bin = root.with_extension("bin").join("$Recycle.Bin").join("S-1");
    std::fs::create_dir_all(&bin).unwrap();
    // Nothing else runs yet that could read it.
    unsafe { std::env::set_var("SEARCHMATE_BIN", &bin) };
    for (id, name, time) in [("A1.txt", "old.txt", 1u64), ("B2.txt", "newer.txt", 2)] {
        std::fs::write(bin.join(format!("$R{id}")), name).unwrap();
        let home = root.with_extension("back").join(name).to_string_lossy().into_owned();
        let mut note: Vec<u8> = [2, name.len() as u64, time].iter().flat_map(|n| n.to_le_bytes()).collect();
        note.extend((home.len() as u32 + 1).to_le_bytes());
        note.extend(home.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        std::fs::write(bin.join(format!("$I{id}")), note).unwrap();
    }

    let app = build(Settings::default(), Some(root.clone())).unwrap();
    app.pane().open_location(Reveal::Top);
    app.ui.show().unwrap();

    let r = root.clone();
    let a = app.clone();
    slint::spawn_local(async move {
        until("first listing", || names(&a) == ["alpha", "beta", "notes.txt"]).await;

        press(&a, &[], Key::DownArrow);
        press(&a, &[], Key::DownArrow);
        assert_eq!(name(&a).as_deref(), Some("beta"));
        press(&a, &[], "n");
        assert_eq!(name(&a).as_deref(), Some("notes.txt"));

        press(&a, &[], Key::Home);
        press(&a, &[], Key::Return);
        until("enter folder", || names(&a) == ["deep"]).await;
        press(&a, &[Key::Alt], Key::UpArrow);
        until("up selects the folder we left", || name(&a).as_deref() == Some("alpha")).await;
        press(&a, &[Key::Alt], Key::LeftArrow);
        until("back", || names(&a) == ["deep"]).await;
        press(&a, &[Key::Alt], Key::RightArrow);
        until("forward", || names(&a).len() == 3).await;

        let (first_row, back_button) = ((400.0, 133.0), (24.0, 62.0));
        click(&a, first_row.0, first_row.1, PointerEventButton::Left);
        assert_eq!(name(&a).as_deref(), Some("alpha"));
        click(&a, first_row.0, first_row.1, PointerEventButton::Left);
        until("double-click opens a folder", || names(&a) == ["deep"]).await;
        click(&a, back_button.0, back_button.1, PointerEventButton::Left);
        until("back button", || names(&a).len() == 3).await;
        click(&a, first_row.0, first_row.1, PointerEventButton::Middle);
        until("middle-click opens a tab", || a.pane().tabs.borrow().len() == 2 && names(&a) == ["deep"]).await;
        press(&a, &[Key::Control], "w");
        until("tab closed", || a.pane().tabs.borrow().len() == 1 && names(&a).len() == 3).await;

        a.arrive(Ask::Folder(r.join("alpha")));
        until("a folder from another app opens in a new tab", || a.pane().tabs.borrow().len() == 2 && names(&a) == ["deep"]).await;
        a.arrive(Ask::File(r.join("notes.txt")));
        until("its folder is open already, so that tab shows the file", || picked(&a) == ["notes.txt"]).await;
        assert_eq!((a.pane().tabs.borrow().len(), a.pane().active.get()), (2, 0));
        a.arrive(Ask::Folder(r.join("ALPHA")));
        until("the tab that has the folder is shown", || names(&a) == ["deep"]).await;
        assert_eq!(a.pane().tabs.borrow().len(), 2);
        press(&a, &[Key::Control], "w");
        until("tab closed again", || a.pane().tabs.borrow().len() == 1 && names(&a).len() == 3).await;

        click(&a, first_row.0, first_row.1, PointerEventButton::Left);
        click(&a, first_row.0, first_row.1 + 60.0, PointerEventButton::Right);
        assert_eq!(picked(&a), ["notes.txt"], "right-click acts on the row under the pointer");
        press(&a, &[], Key::Escape);
        press(&a, &[Key::Control], "a");
        assert_eq!(picked(&a).len(), 3);
        click(&a, first_row.0, first_row.1 + 300.0, PointerEventButton::Left);
        assert!(picked(&a).is_empty(), "clicking empty space clears the selection");
        press(&a, &[], Key::Home);
        press(&a, &[Key::Shift], Key::DownArrow);
        assert_eq!(picked(&a), ["alpha", "beta"]);

        press(&a, &[Key::Control, Key::Shift], "n");
        until("new folder opens its name box", || a.pane().ui.get_renaming() >= 0).await;
        pause().await;
        for c in ["b", "o", "x", "2"] {
            press(&a, &[], c);
        }
        press(&a, &[], Key::Return);
        until("folder renamed", || r.join("box2").is_dir() && picked(&a) == ["box2"]).await;
        assert!(!r.join("New folder").exists());

        press(&a, &[], "n");
        press(&a, &[], "n");
        assert_eq!(picked(&a), ["notes.txt"], "repeating a letter keeps looking for that letter");
        press(&a, &[], Key::F2);
        pause().await;
        assert!(a.pane().ui.get_renaming() >= 0);
        press(&a, &[], Key::Delete);
        press(&a, &[], Key::Escape);
        assert!(a.pane().ui.get_renaming() < 0 && r.join("notes.txt").exists(), "Delete edits text while renaming");
        press(&a, &[], Key::F2);
        pause().await;
        press(&a, &[], "x");
        press(&a, &[], Key::Return);
        until("the extension is kept", || r.join("x.txt").exists() && picked(&a) == ["x.txt"]).await;
        press(&a, &[Key::Control], "z");
        until("undo rename", || r.join("notes.txt").exists() && picked(&a) == ["notes.txt"]).await;

        press(&a, &[], Key::Delete);
        until("deleted", || !a.busy() && names(&a).len() == 3 && !r.join("notes.txt").exists()).await;
        press(&a, &[Key::Control], "z");
        until("undo brings it back", || r.join("notes.txt").exists() && picked(&a) == ["notes.txt"]).await;

        press(&a, &[Key::Control], "c");
        press(&a, &[Key::Control], "v");
        until("copy in the same folder", || picked(&a) == ["notes - Copy.txt"]).await;
        assert_eq!(std::fs::read_to_string(r.join("notes - Copy.txt")).unwrap(), "hello");
        press(&a, &[Key::Control], "x");
        a.pane().go_to(&r.join("box2").to_string_lossy());
        until("open box2", || a.pane().path() == r.join("box2") && names(&a).is_empty()).await;
        press(&a, &[Key::Control], "v");
        until("cut and paste", || names(&a) == ["notes - Copy.txt"]).await;
        assert!(!r.join("notes - Copy.txt").exists());
        press(&a, &[Key::Control], "z");
        until("undo move", || names(&a).is_empty() && r.join("notes - Copy.txt").exists()).await;
        a.pane().go_to(&r.to_string_lossy());
        until("back to cut a folder", || a.pane().path() == r && names(&a).contains(&"box2".to_owned())).await;
        a.pane().select(names(&a).iter().position(|n| n == "box2").unwrap());
        press(&a, &[Key::Control], "x");
        a.pane().go_to(&r.join("box2").to_string_lossy());
        until("inside the cut folder", || a.pane().path() == r.join("box2")).await;
        press(&a, &[Key::Control], "v");
        until("a refused move", || !a.busy() && a.ui.get_status().contains("inside itself")).await;
        assert_eq!(searchmate_core::clipboard::files(), Some((vec![r.join("box2")], true)), "it is still cut");
        std::fs::create_dir(r.join("box3")).unwrap();
        a.pane().go_to(&r.join("box3").to_string_lossy());
        until("another place", || a.pane().path() == r.join("box3")).await;
        press(&a, &[Key::Control], "v");
        until("pasted after all", || !a.busy() && names(&a) == ["box2"]).await;
        assert!(searchmate_core::clipboard::files().is_none(), "nothing is left to paste");
        press(&a, &[Key::Control], "z");
        until("the folder is back", || r.join("box2").is_dir() && names(&a).is_empty()).await;
        std::fs::remove_dir(r.join("box3")).unwrap();
        std::fs::remove_file(r.join("notes - Copy.txt")).unwrap();
        std::fs::remove_dir(r.join("box2")).unwrap();
        a.pane().go_to(&r.to_string_lossy());
        until("home again", || names(&a) == ["alpha", "beta", "notes.txt"]).await;

        press(&a, &[Key::Control], "5");
        assert_eq!(a.pane().ui.get_view(), 4);
        assert!(a.pane().ui.get_columns() >= 3);
        press(&a, &[], Key::Home);
        press(&a, &[], Key::RightArrow);
        assert_eq!(picked(&a), ["beta"]);
        click(&a, 300.0, 180.0, PointerEventButton::Left);
        assert_eq!(picked(&a), ["alpha"], "icons can be clicked");
        press(&a, &[Key::Control], "1");
        assert_eq!(a.pane().ui.get_columns(), 1);

        press(&a, &[Key::Control], "t");
        assert_eq!((a.pane().tabs.borrow().len(), a.pane().active.get()), (2, 1));
        a.pane().go_to(&r.join("alpha").to_string_lossy());
        until("address bar", || names(&a) == ["deep"]).await;
        press(&a, &[Key::Control], Key::Tab);
        until("tab one kept its folder", || a.pane().active.get() == 0 && names(&a).len() == 3).await;

        press(&a, &[Key::Control], "f");
        for c in ["r", "e", "p"] {
            press(&a, &[], c);
        }
        assert_eq!(a.ui.get_query(), "rep");
        until("search subfolders", || names(&a) == ["report.exe"]).await;
        assert_eq!(a.pane().rows.path(0).unwrap(), r.join("alpha").join("deep").join("report.exe"));

        a.sleep();
        assert!(names(&a).is_empty() && a.pane().index.borrow().is_none());
        a.wake();
        until("search restored after sleep", || names(&a) == ["report.exe"]).await;

        press(&a, &[], Key::Escape);
        until("search cleared", || names(&a).len() == 3).await;
        assert!(a.pane().index.borrow().is_none());

        a.pane().select(1);
        a.sleep();
        a.wake();
        until("selection restored after sleep", || name(&a).as_deref() == Some("beta")).await;

        std::fs::write(r.join("new.txt"), "x").unwrap();
        a.pane().refresh(true);
        until("new file appears", || names(&a).contains(&"new.txt".to_owned())).await;
        assert_eq!(name(&a).as_deref(), Some("beta"));

        a.pane().go_to(&r.join("missing").to_string_lossy());
        until("missing folder explains itself", || a.ui.get_left_message().starts_with("Can't open")).await;

        a.pane().go_to(&r.to_string_lossy());
        until("start of the new features", || names(&a) == ["alpha", "beta", "new.txt", "notes.txt"]).await;
        let row = |i: usize| 133.0 + 30.0 * i as f32;

        a.pane().select(3);
        std::fs::write(r.join("live.txt"), "x").unwrap();
        until("a new file shows up by itself", || names(&a).len() == 5).await;
        assert_eq!(picked(&a), ["notes.txt"], "a live update keeps the selection");
        std::fs::remove_file(r.join("live.txt")).unwrap();
        until("a deleted file goes away by itself", || names(&a).len() == 4).await;

        button(&a, 500.0, row(6), true);
        point(&a, 480.0, row(3));
        point(&a, 400.0, row(2));
        assert_eq!(picked(&a), ["new.txt", "notes.txt"], "dragging over rows selects them");
        point(&a, 400.0, row(1));
        assert_eq!(picked(&a).len(), 3);
        button(&a, 400.0, row(2), false);
        assert_eq!(picked(&a), ["new.txt", "notes.txt"]);
        button(&a, 300.0, row(2), true);
        assert_eq!(picked(&a).len(), 2, "pressing a selected row keeps the others for a drag");
        point(&a, 330.0, row(2) + 20.0);
        assert!(a.dragging.replace(false), "moving starts the drag");
        button(&a, 330.0, row(2) + 20.0, false);
        assert_eq!(picked(&a).len(), 2);
        button(&a, 300.0, row(2), true);
        button(&a, 300.0, row(2), false);
        assert_eq!(picked(&a), ["new.txt"], "a plain click picks one");
        assert!(!a.dragging.get());

        a.pane().select(3);
        pause().await;
        std::thread::sleep(Duration::from_millis(850));
        press(&a, &[], " ");
        assert!(a.ui.get_preview_open());
        until("text preview", || a.ui.get_preview_text() == "hello").await;
        press(&a, &[], Key::UpArrow);
        until("preview follows the arrows", || a.ui.get_preview_text() == "x" && a.ui.get_preview_title() == "new.txt").await;
        press(&a, &[], Key::Delete);
        press(&a, &[], " ");
        assert!(!a.ui.get_preview_open() && r.join("new.txt").exists());

        thread_local!(static SHOWN: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) });
        a.large_preview.set(|| true);
        a.show_large.set(|file| {
            SHOWN.with_borrow_mut(|s| s.push(file.into()));
            Ok(())
        });
        press(&a, &[], " ");
        assert_eq!(SHOWN.take(), [r.join("new.txt")]);
        assert!(!a.ui.get_preview_open(), "the large preview comes instead of the one beside the list");
        a.large_preview.set(|| false);

        a.pane().rows.select([2, 3]);
        a.pane().selection_changed();
        press(&a, &[], Key::F2);
        assert!(a.ui.get_bulk_open());
        a.ui.set_bulk_numbered(true);
        a.ui.set_bulk_base("Doc".into());
        a.bulk_changed();
        assert_eq!(a.ui.get_bulk_problem(), "");
        a.command("bulk-apply");
        until("bulk rename", || picked(&a) == ["Doc 1.txt", "Doc 2.txt"]).await;
        press(&a, &[Key::Control], "z");
        until("undo bulk rename", || picked(&a) == ["new.txt", "notes.txt"]).await;

        a.command("new-file");
        until("new file", || a.ui.get_left_renaming() >= 0 && r.join("New file.txt").exists()).await;
        press(&a, &[], Key::Escape);
        press(&a, &[Key::Control], "z");
        until("undo new file", || !r.join("New file.txt").exists() && names(&a).len() == 4).await;
        let keep = names(&a);
        a.pane().select(keep.iter().position(|n| n == "notes.txt").unwrap());
        a.command("duplicate");
        until("duplicate", || picked(&a) == ["notes - Copy.txt"]).await;
        press(&a, &[Key::Control], "z");
        until("undo duplicate", || names(&a) == keep).await;
        a.pane().select(keep.iter().position(|n| n == "notes.txt").unwrap());
        a.command("shortcut");
        until("shortcut", || picked(&a) == ["notes.txt - Shortcut.lnk"] && a.ui.get_left_program_selected()).await;
        press(&a, &[Key::Control], "z");
        until("undo shortcut", || names(&a) == keep).await;
        a.pane().rows.select([2, 3]);
        a.pane().selection_changed();

        a.command("zip");
        until("zip", || picked(&a) == ["new.zip"]).await;
        assert!(a.ui.get_left_zip_folder() == "new");
        a.command("unzip");
        until("unzip", || picked(&a) == ["new"]).await;
        assert_eq!(std::fs::read_to_string(r.join("new").join("notes.txt")).unwrap(), "hello");
        std::fs::remove_file(r.join("new.zip")).unwrap();
        std::fs::remove_dir_all(r.join("new")).unwrap();
        until("cleaned up", || names(&a).len() == 4).await;

        let before = names(&a);
        std::fs::write(r.join("zz.txt"), "").unwrap();
        a.command("sort-added");
        until("latest added first", || names(&a)[0] == "zz.txt").await;
        assert_eq!(a.ui.get_left_sort_column(), 3);
        std::fs::remove_file(r.join("zz.txt")).unwrap();
        a.pane().sort_by(0);
        until("names again", || names(&a) == before).await;

        a.command("folder-sizes");
        until("folder sizes", || a.pane().rows.items()[0].size == 1).await;
        a.command("folder-sizes");
        until("folder sizes off", || a.pane().rows.items()[0].size == 0).await;

        let places = || a.ui.get_places().iter().collect::<Vec<_>>();
        assert!(places()[0].group == "Pinned" && places()[0].path.is_empty(), "an empty Pinned group says how to fill it");
        let spot = |group: &str| places().iter().position(|p| p.group == group);
        assert!(spot("Folders") < spot("Recent"), "folders stay in place while Recent changes");
        until("this folder is the first in Recent", || places()[spot("Recent").unwrap()].path == r.to_string_lossy().as_ref()).await;
        let documents = places().iter().position(|p| p.label == "Documents").unwrap();
        a.settings.borrow_mut().moved.push(("Documents".into(), r.join("beta")));
        a.load_places();
        until("another folder for Documents", || a.places.borrow().get(documents) == Some(&r.join("beta"))).await;
        a.move_place(documents, false);
        until("the usual folder again", || a.places.borrow().get(documents).is_some_and(|p| *p != r.join("beta"))).await;

        let tip = a.ui.global::<Tip>();
        point(&a, 104.0, 62.0);
        assert!(!tip.get_shown());
        until("resting on a button names it", || tip.get_shown() && tip.get_title() == "Up one folder").await;
        point(&a, 400.0, 500.0);
        assert!(!tip.get_shown() && tip.get_title().is_empty());

        a.pane().select(1);
        a.command("pin");
        until("pinned", || a.places.borrow().contains(&r.join("beta"))).await;
        let i = a.places.borrow().iter().position(|p| *p == r.join("beta")).unwrap();
        assert_eq!(i, 0, "pins come first");
        let top = a.ui.get_side_top() + 8.0;
        assert_eq!([a.place_at(20.0, top + 10.0), a.place_at(20.0, top + 45.0)], [None, Some(0)], "the group name is not a folder");
        a.fold("Pinned");
        assert!(a.ui.get_places().row_data(0).unwrap().folded);
        assert_eq!(a.place_at(20.0, top + 75.0), Some(2), "folded items take no room");
        a.fold("Pinned");
        let bin = a.places.borrow().iter().position(|p| *p == std::path::Path::new(BIN)).unwrap();
        assert_eq!((bin, places()[bin].label.as_str()), (1, "Recycle Bin"));
        let file = [r.join("notes.txt")];
        let on_bin = Hover { x: 20, y: (top + 78.0) as i32, files: &file, ctrl: false, shift: false };
        assert!(drop::Handler.over(&on_bin) == Some(Mode::Move) && a.ui.get_drop_place() == bin as i32);
        drop::Handler.leave();
        a.unpin(bin);
        until("bin unpinned", || !a.places.borrow().contains(&BIN.into())).await;
        a.command("pin-bin");
        until("bin pinned again", || a.places.borrow().contains(&BIN.into())).await;
        a.unpin(i);
        until("unpinned", || !a.places.borrow().contains(&r.join("beta"))).await;

        press(&a, &[Key::Control], "d");
        assert!(a.ui.get_split());
        until("second pane loads", || a.panes[1].rows.items().len() == 4).await;
        press(&a, &[], Key::Tab);
        assert_eq!(a.ui.get_active_pane(), 1);
        press(&a, &[], Key::Home);
        press(&a, &[], Key::Return);
        until("panes browse separately", || names(&a) == ["deep"] && a.panes[0].rows.items().len() == 4).await;
        assert!(a.ui.get_address().ends_with("alpha"));

        let file = [r.join("notes.txt")];
        let hover = |x: i32, y: i32, ctrl| Hover { x, y, files: &file, ctrl, shift: false };
        let handler = drop::Handler;
        let right = a.ui.window().size().width as i32 - 60;
        assert!(handler.over(&hover(300, 400, false)).is_none(), "already in that folder");
        assert!(handler.over(&hover(300, 137, false)) == Some(Mode::Move));
        assert_eq!((a.ui.get_left_drop_row(), a.ui.get_right_drop_row()), (0, -2));
        assert!(handler.over(&hover(right, 400, true)) == Some(Mode::Copy));
        assert_eq!((a.ui.get_left_drop_row(), a.ui.get_right_drop_row()), (-2, -1));
        handler.dropped(&hover(right, 400, false));
        handler.leave();
        assert_eq!(a.ui.get_right_drop_row(), -2);
        until("drop moves the file", || names(&a) == ["deep", "notes.txt"] && a.panes[0].rows.items().len() == 3).await;
        press(&a, &[Key::Control], "z");
        until("undo drop", || names(&a) == ["deep"] && a.panes[0].rows.items().len() == 4).await;

        a.sleep();
        a.wake();
        until("both panes wake", || names(&a) == ["deep"] && a.panes[0].rows.items().len() == 4).await;
        click(&a, 300.0, row(1), PointerEventButton::Left);
        assert_eq!((a.ui.get_active_pane(), name(&a).as_deref()), (0, Some("beta")));
        press(&a, &[Key::Control], "d");
        assert!(!a.ui.get_split() && a.panes[1].rows.items().is_empty());

        let letter = pane::drive_letter(&r).unwrap();
        let index = Index::build_filtered(&[r.join("alpha")], Filter::AllFiles, &AtomicBool::new(false));
        let ready = drives::Ready { index: Arc::new(index), read_at: Instant::now(), fast: true };
        a.drives.ready.borrow_mut().insert(letter, ready);
        a.pane().go_to(&r.join("beta").to_string_lossy());
        until("open beta", || names(&a).is_empty() && a.pane().path() == r.join("beta")).await;
        a.command("scope");
        assert_eq!(a.ui.get_scope(), format!("Drive {letter}:"));
        for c in ["r", "e", "p"] {
            press(&a, &[], c);
        }
        assert_eq!(names(&a), ["report.exe"], "drive search finds files outside this folder");
        unsafe { std::env::set_var("SEARCHMATE_ROOTS", r.join("alpha")) };
        a.command("scope-mine");
        assert!(a.drives.ready.borrow().is_empty());
        assert_eq!(a.ui.get_scope(), "My files");
        until("search in my files", || a.pane().status.borrow().contains(" in ") && names(&a).is_empty()).await;
        a.command("scope-folder");
        until("folder search again", || names(&a).is_empty()).await;
        press(&a, &[], Key::Escape);


        a.pane().go_to(&r.to_string_lossy());
        until("root for filters", || names(&a) == ["alpha", "beta", "new.txt", "notes.txt"]).await;
        std::fs::write(r.join("alpha").join("big.txt"), format!("{}\nThe Secret line", "x".repeat(3000))).unwrap();
        a.pane().query_changed("type:exe");
        until("type filter", || names(&a) == ["report.exe"]).await;
        a.pane().query_changed("size:>2k type:file");
        until("size filter", || names(&a) == ["big.txt"]).await;
        a.pane().query_changed("text:\"secret line\"");
        until("text inside files", || names(&a) == ["big.txt"]).await;
        assert_eq!(a.pane().rows.items()[0].note.as_deref(), Some("2: The Secret line"));
        until("the full path is shown", || a.ui.get_status().ends_with("alpha\\big.txt")).await;
        a.pane().query_changed("text:");
        until("half a filter finds nothing", || names(&a).is_empty()).await;
        std::fs::remove_file(r.join("alpha").join("big.txt")).unwrap();
        press(&a, &[], Key::Escape);
        until("filters cleared", || names(&a).len() == 4).await;

        a.pane().select(0);
        a.command("tag-1");
        a.pane().select(3);
        a.command("tag-1");
        let row_of = |a: &App, i: usize| a.pane().rows.row_data(i).unwrap();
        assert_eq!((row_of(&a, 0).tag, row_of(&a, 1).tag, row_of(&a, 3).tag), (1, 0, 1));
        std::fs::rename(r.join("notes.txt"), r.join("n2.txt")).unwrap();
        std::fs::rename(r.join("n2.txt"), r.join("notes.txt")).unwrap();
        a.command("rename");
        pause().await;
        press(&a, &[], "z");
        press(&a, &[], Key::Return);
        until("a tag follows a rename", || picked(&a) == ["z.txt"] && row_of(&a, 3).tag == 1).await;
        a.command("tag-show-1");
        assert_eq!(names(&a), ["alpha", "z.txt"]);
        press(&a, &[], Key::Escape);
        until("tags closed", || names(&a).len() == 4 && !a.pane().searching()).await;
        press(&a, &[Key::Control], "z");
        until("undo keeps the tag", || picked(&a) == ["notes.txt"] && row_of(&a, 3).tag == 1).await;
        a.command("tag-0");
        assert_eq!(row_of(&a, 3).tag, 0);

        let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&r).output().unwrap();
        git(&["init", "-b", "main"]);
        git(&["add", "new.txt"]);
        a.pane().refresh(false);
        until("git marks", || a.ui.get_branch() == "main" && row_of(&a, 3).mark == 1).await;
        remove_git(&r);
        a.pane().refresh(false);
        until("git marks gone", || a.ui.get_branch().is_empty() && row_of(&a, 3).mark == 0).await;

        std::fs::write(r.join("alpha").join("map.bin"), vec![1u8; 600 << 10]).unwrap();
        a.command("map");
        until("space map", || a.ui.get_map_blocks().row_count() == 2).await;
        let block = a.ui.get_map_blocks().row_data(1).unwrap();
        assert!(block.name == "map.bin" && block.inner && a.ui.get_map_blocks().row_data(0).unwrap().folder);
        a.open_block(0);
        assert!(a.ui.get_map_title().ends_with("alpha") && a.ui.get_map_up());
        press(&a, &[], Key::Backspace);
        assert!(!a.ui.get_map_up());
        a.open_block(1);
        until("a file in the map is shown in the list", || !a.ui.get_map_open() && picked(&a) == ["map.bin"]).await;
        std::fs::remove_file(r.join("alpha").join("map.bin")).unwrap();
        a.pane().go_to(&r.to_string_lossy());
        until("back from the map", || names(&a).len() == 4).await;

        std::fs::write(r.join("code.rs"), "let x = 1;\n// note").unwrap();
        until("code file", || names(&a).len() == 5).await;
        a.pane().select(2);
        a.command("preview");
        until("colored code", || a.ui.get_preview_code().row_count() == 2).await;
        assert_eq!(a.ui.get_preview_code().row_data(0).unwrap().row_data(0).unwrap().text, "let");
        a.command("preview");
        assert_eq!(a.ui.get_preview_code().row_count(), 0);
        std::fs::remove_file(r.join("code.rs")).unwrap();

        std::fs::copy(r.join("notes.txt"), r.join("beta").join("twin.txt")).unwrap();
        a.command("duplicates");
        until("duplicates", || a.ui.get_report_rows().row_count() == 6).await;
        assert!(!a.ui.get_report_ready());
        a.pick_report(1);
        assert!(a.ui.get_report_ready());
        a.pick_report(2);
        assert!(!a.ui.get_report_ready(), "one file of each group has to stay");
        a.keep_one();
        assert!(a.ui.get_report_ready());
        assert_eq!(a.ui.get_report_rows().iter().map(|x| x.picked).collect::<Vec<_>>(), [false, false, true, false, false, true]);
        press(&a, &[], Key::Escape);
        assert!(!a.ui.get_report_open() && r.join("notes.txt").exists() && r.join("beta").join("twin.txt").exists());

        press(&a, &[Key::Control], "d");
        assert!(a.ui.get_split());
        a.panes[1].go(r.join("beta"));
        until("right shows beta", || a.panes[1].rows.items().len() == 1).await;
        a.panes[0].go(r.join("alpha"));
        until("left shows alpha", || a.panes[0].path() == r.join("alpha") && a.panes[0].rows.items().len() == 1).await;
        a.command("compare");
        until("differences", || a.ui.get_report_rows().row_count() == 4).await;
        assert!(a.ui.get_report_ready());
        a.apply_report();
        until("missing items copied both ways", || {
            r.join("alpha").join("twin.txt").exists() && r.join("beta").join("deep").join("report.exe").exists() && !a.busy()
        }).await;
        std::fs::remove_file(r.join("alpha").join("twin.txt")).unwrap();
        std::fs::remove_file(r.join("beta").join("twin.txt")).unwrap();
        std::fs::remove_dir_all(r.join("beta").join("deep")).unwrap();
        press(&a, &[Key::Control], "d");
        a.panes[0].go(r.clone());
        until("one pane again", || !a.ui.get_split() && names(&a) == ["alpha", "beta", "new.txt", "notes.txt"]).await;

        if std::path::Path::new(remote::TEST_SERVER).is_file() {
            let text = r.to_string_lossy().replace('\\', "/");
            let there = format!("sftp://test/{}{}", text[..1].to_lowercase(), &text[2..]);
            a.pane().go_to(&there);
            until("server folder", || a.pane().path() == std::path::Path::new(&there) && names(&a) == ["alpha", "beta", "new.txt", "notes.txt"]).await;
            assert_eq!(a.ui.get_address(), there.as_str());
            a.pane().query_changed("note");
            assert_eq!(names(&a), ["notes.txt"]);
            press(&a, &[], Key::Escape);
            until("server search closed", || names(&a).len() == 4).await;
            a.pane().select(3);
            a.command("recycle");
            assert!(!a.busy() && a.ui.get_status().contains("Deleting is off"));
            let server = PathBuf::from(&there);
            a.start(files::Job::Paste { sources: vec![server.join("alpha")], dest: r.join("beta"), mode: Mode::Move });
            until("downloaded a folder", || !a.busy()).await;
            assert!(r.join("alpha").is_dir(), "a move from a server leaves the files there");
            assert_eq!(std::fs::read_to_string(r.join("beta").join("alpha").join("deep").join("report.exe")).unwrap(), "x");
            a.start(files::Job::Paste { sources: vec![r.join("notes.txt")], dest: server.clone(), mode: Mode::Copy });
            until("uploaded next to the old one", || !a.busy() && picked(&a) == ["notes (2).txt"]).await;
            assert_eq!(std::fs::read_to_string(r.join("notes (2).txt")).unwrap(), "hello");
            a.start(files::Job::Paste { sources: vec![server.join("notes (2).txt")], dest: server.join("beta"), mode: Mode::Move });
            until("moved on the server", || !a.busy() && r.join("beta").join("notes (2).txt").exists()).await;
            assert!(!r.join("notes (2).txt").exists());
            std::fs::remove_file(r.join("beta").join("notes (2).txt")).unwrap();
            std::fs::remove_dir_all(r.join("beta").join("alpha")).unwrap();
            a.pane().go(r.clone());
            until("back from the server", || a.pane().path() == r && names(&a).len() == 4).await;
        }

        let spot = a.places.borrow().iter().position(|p| *p == std::path::Path::new(BIN)).unwrap_or_else(|| {
            a.command("pin-bin");
            usize::MAX
        });
        if spot == usize::MAX { a.pane().go_to("Recycle Bin") } else { a.open_place(spot, false) }
        until("bin opens here, newest first", || names(&a) == ["newer.txt", "old.txt"]).await;
        assert!(a.ui.get_left_bin() && a.ui.get_address() == "Recycle Bin" && !a.ui.get_can_up());
        a.pane().select(0);
        for blocked in ["open", "cut", "copy", "paste", "rename", "recycle", "zip", "new-folder", "tag-1", "windows-menu"] {
            a.command(blocked);
            assert!(!a.busy() && a.ui.get_status().contains("in the Recycle Bin"), "{blocked}");
        }
        a.pane().query_changed("old");
        until("search in the bin", || names(&a) == ["old.txt"]).await;
        a.pane().query_changed("");
        until("search closed", || names(&a).len() == 2).await;
        a.pane().select(1);
        a.command("restore");
        until("restored", || !a.busy() && names(&a) == ["newer.txt"]).await;
        let back = r.with_extension("back");
        assert_eq!(std::fs::read_to_string(back.join("old.txt")).unwrap(), "old.txt");
        std::fs::remove_dir_all(back).unwrap();
        a.pane().go(r.clone());
        until("out of the bin", || !a.ui.get_left_bin() && names(&a).len() == 4).await;
        std::fs::remove_dir_all(r.with_extension("bin")).unwrap();

        a.pane().select(names(&a).iter().position(|n| n == "notes.txt").unwrap());
        a.command("open-with");
        assert!(a.ui.get_palette_open(), "it does not wait for the programs");
        until("programs for a text file", || a.ui.get_palette_items().row_count() > 1).await;
        assert!(a.ui.get_palette_items().row_data(0).unwrap().program);
        until("icons", || a.ui.get_palette_items().row_data(0).unwrap().icon.size().width > 0).await;
        for c in ["q", "q", "q"] {
            press(&a, &[], c);
        }
        assert_eq!(a.ui.get_palette_items().row_count(), 1, "the way to the list of Windows is always there");
        press(&a, &[], Key::Escape);
        assert!(!a.ui.get_palette_open());

        press(&a, &[Key::Control], "k");
        assert!(a.ui.get_palette_open() && a.ui.get_palette_items().row_count() > 20);
        for c in ["a", "l", "p", "h", "a"] {
            press(&a, &[], c);
        }
        let first = a.ui.get_palette_items().row_data(0).unwrap();
        assert!(first.folder && first.title == "alpha", "recent folders are found: {first:?}");
        press(&a, &[], Key::Return);
        assert!(!a.ui.get_palette_open());
        until("palette opens a folder", || a.pane().path() == r.join("alpha") && names(&a) == ["deep"]).await;
        press(&a, &[Key::Control], "k");
        for c in ["t", "w", "o", " ", "p"] {
            press(&a, &[], c);
        }
        press(&a, &[], Key::Return);
        assert!(a.ui.get_split(), "palette runs a command");
        press(&a, &[Key::Control], "k");
        press(&a, &[], Key::Escape);
        assert!(!a.ui.get_palette_open());
        press(&a, &[Key::Control], "d");
        assert!(!a.ui.get_split());

        press(&a, &[Key::Control], "w");
        assert_eq!(a.pane().tabs.borrow().len(), 1);
        the_viewer(r.with_extension("photos")).await;
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
