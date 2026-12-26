use searchmate_core::fileops::{Mode, Progress, check_name, move_back, new_file, new_folder, paste, plan, recycle, rename, restore, transfer};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

struct Temp(PathBuf);

impl Temp {
    fn new(base: &Path, name: &str) -> Temp {
        let dir = base.join(format!("searchmate-test-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tree(at: &Path) {
    fs::create_dir_all(at.join("a").join("empty")).unwrap();
    for i in 0..300 {
        fs::write(at.join("a").join(format!("{i}.txt")), format!("file {i}")).unwrap();
    }
    fs::write(at.join("big.bin"), vec![7u8; 3_000_000]).unwrap();
}

fn check_tree(at: &Path) {
    assert!(at.join("a").join("empty").is_dir());
    for i in 0..300 {
        assert_eq!(fs::read_to_string(at.join("a").join(format!("{i}.txt"))).unwrap(), format!("file {i}"));
    }
    assert_eq!(fs::read(at.join("big.bin")).unwrap(), vec![7u8; 3_000_000]);
}

fn other_drive() -> Option<PathBuf> {
    let temp = std::env::temp_dir();
    ["D:\\", "E:\\"].iter().map(PathBuf::from).find(|d| d.is_dir() && !temp.starts_with(d))
}

#[test]
fn copy_keeps_source_and_never_overwrites() {
    let t = Temp::new(&std::env::temp_dir(), "copy");
    let (src, dest) = (t.0.join("src"), t.0.join("dest"));
    fs::create_dir(&dest).unwrap();
    tree(&src);
    let progress = Progress::default();
    let r = paste(&[src.clone()], &dest, Mode::Copy, 0, &progress);
    assert!(r.failed.is_empty() && !r.used_windows, "{r:?}");
    check_tree(&src);
    check_tree(&dest.join("src"));
    assert_eq!(progress.done_bytes.load(Relaxed), progress.total_bytes.load(Relaxed));

    let again = paste(&[src.join("big.bin")], &src, Mode::Copy, 0, &Progress::default());
    assert_eq!(again.finished[0].1, src.join("big - Copy.bin"));
    assert_eq!(plan(&[src.join("big.bin")], &src, Mode::Copy)[0].1, src.join("big - Copy (2).bin"));
    assert!(plan(&[src.join("big.bin")], &src, Mode::Move).is_empty());
}

#[test]
fn move_on_one_drive_and_undo() {
    let t = Temp::new(&std::env::temp_dir(), "move");
    let (src, dest) = (t.0.join("src"), t.0.join("dest"));
    fs::create_dir(&dest).unwrap();
    tree(&src);
    let r = paste(&[src.clone()], &dest, Mode::Move, 0, &Progress::default());
    assert!(!src.exists());
    check_tree(&dest.join("src"));
    let back = r.finished.into_iter().map(|(from, to)| (to, from)).collect();
    transfer(back, Mode::Move, 0, &Progress::default());
    check_tree(&src);
}

#[test]
fn move_across_drives_removes_only_what_was_copied() {
    let Some(other) = other_drive() else { return eprintln!("skipped: no second drive") };
    let (t, o) = (Temp::new(&std::env::temp_dir(), "cross"), Temp::new(&other, "cross"));
    let src = t.0.join("src");
    tree(&src);
    let r = paste(&[src.clone()], &o.0, Mode::Move, 0, &Progress::default());
    assert!(r.failed.is_empty() && !r.used_windows, "{r:?}");
    assert!(!src.exists());
    check_tree(&o.0.join("src"));

    tree(&src);
    let locked = fs::OpenOptions::new().read(true).open(src.join("a").join("5.txt")).unwrap();
    let hold = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().read(true).share_mode(1).open(src.join("a").join("6.txt")).unwrap()
    };
    let to = o.0.join("second");
    let r = transfer(vec![(src.clone(), to.clone())], Mode::Move, 0, &Progress::default());
    drop((locked, hold));
    assert!(r.finished.is_empty());
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert!(src.join("a").join("6.txt").exists());
    assert_eq!(fs::read_to_string(to.join("a").join("6.txt")).unwrap(), "file 6");
    assert_eq!((r.parts.files.len(), &r.parts.tops), (300, &vec![to.clone()]));

    fs::remove_file(to.join("a").join("6.txt")).unwrap();
    let back = move_back(&[], &r.parts, 0, &Progress::default());
    assert!(back.failed.is_empty() && !back.used_windows, "{back:?}");
    check_tree(&src);
    assert!(!to.exists(), "no empty folders stay behind");
}

#[test]
fn a_stopped_copy_or_move_says_what_arrived_and_can_go_back() {
    let Some(other) = other_drive() else { return eprintln!("skipped: no second drive") };
    let (t, o) = (Temp::new(&std::env::temp_dir(), "stop"), Temp::new(&other, "stop"));
    let src = t.0.join("src");
    fs::create_dir_all(src.join("in").join("empty")).unwrap();
    for i in 0..200 {
        fs::write(src.join("in").join(format!("{i}.bin")), vec![i as u8; 1_000_000]).unwrap();
    }
    let count = |dir: &Path| fs::read_dir(dir).map_or(0, |d| d.flatten().filter(|e| e.path().is_file()).count());
    for mode in [Mode::Copy, Mode::Move] {
        let to = o.0.join("to");
        let progress = Progress::default();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                while progress.done_files.load(Relaxed) < 5 {
                    std::hint::spin_loop();
                }
                progress.cancel.store(true, Relaxed);
            });
            transfer(vec![(src.clone(), to.clone())], mode, 0, &progress)
        });
        let came = count(&to.join("in"));
        assert!(r.cancelled && r.finished.is_empty() && (5..200).contains(&came), "{came}");
        assert_eq!((r.parts.files.len(), &r.parts.tops), (came, &vec![to.clone()]));
        if mode == Mode::Copy {
            assert_eq!(count(&src.join("in")), 200);
            fs::remove_dir_all(&to).unwrap();
        } else {
            assert_eq!(count(&src.join("in")), 200 - came);
            let back = move_back(&[], &r.parts, 0, &Progress::default());
            assert_eq!(back.finished.len(), came, "{:?}", back.failed);
            assert!(count(&src.join("in")) == 200 && src.join("in").join("empty").is_dir() && !to.exists());
        }
    }
}

#[test]
fn refuses_a_folder_inside_itself_and_cancels_cleanly() {
    let t = Temp::new(&std::env::temp_dir(), "self");
    let src = t.0.join("src");
    tree(&src);
    let r = paste(&[src.clone()], &src.join("a"), Mode::Copy, 0, &Progress::default());
    assert_eq!(r.failed.len(), 1);
    let r = paste(&[src.clone()], &src.join("a"), Mode::Move, 0, &Progress::default());
    assert_eq!(r.failed.len(), 1);
    check_tree(&src);

    let progress = Progress::default();
    progress.cancel.store(true, Relaxed);
    let r = transfer(vec![(src.clone(), t.0.join("copy"))], Mode::Copy, 0, &progress);
    assert!(r.cancelled && r.finished.is_empty() && !t.0.join("copy").exists());
    check_tree(&src);
}

#[test]
fn very_long_paths() {
    let t = Temp::new(&std::env::temp_dir(), "long");
    let deep = (0..8).fold(t.0.join("src"), |p, _| p.join("x".repeat(40)));
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("end.txt"), "end").unwrap();
    let dest = t.0.join("dest");
    fs::create_dir(&dest).unwrap();
    let r = paste(&[t.0.join("src")], &dest, Mode::Copy, 0, &Progress::default());
    assert!(r.failed.is_empty(), "{r:?}");
    let copied = dest.join("src").join(deep.strip_prefix(t.0.join("src")).unwrap()).join("end.txt");
    assert_eq!(fs::read_to_string(copied).unwrap(), "end");
}

#[test]
fn names_and_rename() {
    for bad in ["", "a/b", "a:b", "x.", "x ", "NUL", "com1.txt", ".."] {
        assert!(check_name(bad).is_err(), "{bad}");
    }
    for good in ["a.txt", ".gitignore", "console", "com10"] {
        assert!(check_name(good).is_ok(), "{good}");
    }
    let t = Temp::new(&std::env::temp_dir(), "names");
    let first = new_folder(&t.0).unwrap();
    let second = new_folder(&t.0).unwrap();
    assert!(second.ends_with("New folder (2)"));
    let files = [new_file(&t.0).unwrap(), new_file(&t.0).unwrap()];
    assert!(files[0].ends_with("New file.txt") && files[1].ends_with("New file (2).txt"));
    assert!(files.iter().all(|f| f.metadata().unwrap().len() == 0));
    assert!(rename(&first, &second).is_err());
    rename(&first, &t.0.join("NEW FOLDER")).unwrap();
    assert!(first.exists() && second.exists());
}

#[test]
fn deleted_items_come_back_from_the_recycle_bin() {
    let t = Temp::new(&std::env::temp_dir(), "bin");
    let file = t.0.join("searchmate recycle test.txt");
    fs::write(&file, "safe to delete").unwrap();
    let r = recycle(&[file.clone()], 0);
    assert!(r.failed.is_empty() && !file.exists(), "{r:?}");
    let bin = r.finished[0].1.clone();
    assert!(bin.is_file(), "{bin:?}");

    fs::write(&file, "a new one").unwrap();
    let back = [(bin.clone(), file.clone())];
    assert_eq!(restore(&back).failed.len(), 1);
    assert_eq!(fs::read_to_string(&file).unwrap(), "a new one", "nothing is overwritten");
    fs::remove_file(&file).unwrap();
    let r = restore(&back);
    assert!(r.failed.is_empty() && !bin.exists(), "{r:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "safe to delete");
    assert!(!bin.with_file_name(bin.file_name().unwrap().to_string_lossy().replacen("$R", "$I", 1)).exists());

    let folder = t.0.join("folder").join("inner");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("deep.txt"), "x").unwrap();
    let r = recycle(&[folder.clone()], 0);
    fs::remove_dir(t.0.join("folder")).unwrap();
    assert!(restore(&[(r.finished[0].1.clone(), folder.clone())]).failed.is_empty());
    assert!(folder.join("deep.txt").exists(), "the folder around it is made again");
    assert_eq!(restore(&[(file, folder)]).failed.len(), 1, "only items in the bin are moved");
}

#[test]
#[ignore = "shows the Windows replace prompt for a moment, then closes it"]
fn name_clash_asks_and_closing_the_prompt_changes_nothing() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
    };
    unsafe extern "system" fn close_ours(window: HWND, closed: LPARAM) -> i32 {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            if pid == std::process::id() && IsWindowVisible(window) != 0 {
                PostMessageW(window, WM_CLOSE, 0, 0);
                *(closed as *mut u32) += 1;
            }
        }
        1
    }
    let t = Temp::new(&std::env::temp_dir(), "clash");
    let (src, dest) = (t.0.join("src"), t.0.join("dest"));
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(src.join("same.txt"), "new").unwrap();
    fs::write(dest.join("same.txt"), "old").unwrap();
    let (from, to) = (src.join("same.txt"), dest.clone());
    let job = std::thread::spawn(move || paste(&[from], &to, Mode::Move, 0, &Progress::default()));
    let mut prompts = 0u32;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(150));
        if job.is_finished() {
            break;
        }
        unsafe { EnumWindows(Some(close_ours), &mut prompts as *mut u32 as LPARAM) };
    }
    assert!(job.is_finished(), "the prompt never closed");
    let r = job.join().unwrap();
    assert!(prompts > 0 && r.used_windows && r.cancelled, "{prompts} {r:?}");
    assert_eq!(fs::read_to_string(src.join("same.txt")).unwrap(), "new");
    assert_eq!(fs::read_to_string(dest.join("same.txt")).unwrap(), "old");
}
