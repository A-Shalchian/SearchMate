use searchmate_core::archive::{compress, extract};
use searchmate_core::bulk::{Rule, new_names, problem, rename_all};
use searchmate_core::fileops::Progress;
use searchmate_core::sizes::folder_size;
use searchmate_core::watch::Watch;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::channel;
use std::time::Duration;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("searchmate-{name}-{}", std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap();
    dir
}

#[test]
fn zip_round_trip() {
    let t = temp("zip");
    let src = t.join("My Files");
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::create_dir_all(src.join("sub")).unwrap();
    for i in 0..200 {
        fs::write(src.join("sub").join(format!("{i} \u{fc}.txt")), format!("line {i}\n").repeat(500)).unwrap();
    }
    let big: Vec<u8> = (0..40_000_000u32).map(|i| (i / 7) as u8).collect();
    fs::write(src.join("big.bin"), &big).unwrap();

    let r = compress(&[src.clone()], &Progress::default());
    assert!(r.failed.is_empty(), "{r:?}");
    let zip = t.join("My Files.zip");
    assert_eq!(r.finished[0].1, zip);
    fs::write(format!("{}:Zone.Identifier", zip.display()), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();

    let r = extract(&zip, &Progress::default());
    assert!(r.failed.is_empty(), "{r:?}");
    let out = t.join("My Files (2)");
    assert_eq!(r.finished[0].1, out);
    let out = out.join("My Files");
    assert!(out.join("empty").is_dir());
    assert_eq!(fs::read(out.join("big.bin")).unwrap(), big);
    let one = out.join("sub").join("7 \u{fc}.txt");
    assert_eq!(fs::read_to_string(&one).unwrap(), "line 7\n".repeat(500));
    assert!(fs::read_to_string(format!("{}:Zone.Identifier", one.display())).unwrap().contains("ZoneId=3"));
    let age = |p: PathBuf| fs::metadata(p).unwrap().modified().unwrap();
    let (a, b) = (age(src.join("big.bin")), age(out.join("big.bin")));
    assert!(a.duration_since(b).unwrap_or_else(|e| e.duration()) <= Duration::from_secs(2));

    let progress = Progress::default();
    progress.cancel.store(true, Relaxed);
    let r = compress(&[src.clone()], &progress);
    assert!(r.cancelled && !t.join("My Files (2).zip").exists());
    fs::remove_dir_all(t).unwrap();
}

#[test]
fn a_hostile_zip_cannot_escape() {
    let t = temp("slip");
    let inner = t.join("inner");
    fs::create_dir(&inner).unwrap();
    let path = inner.join("bad.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for name in ["../escaped.txt", "..\\escaped.txt", "C:\\Windows\\Temp\\escaped.txt", "NUL", "ok.txt:hidden", "ok.txt"] {
        zip.start_file(name, options).unwrap();
        zip.write_all(b"x").unwrap();
    }
    zip.finish().unwrap();
    let r = extract(&path, &Progress::default());
    assert!(!t.join("escaped.txt").exists() && !inner.join("escaped.txt").exists());
    assert!(!PathBuf::from("C:\\Windows\\Temp\\escaped.txt").exists());
    assert!(inner.join("bad").join("ok.txt").is_file());
    assert!(!r.failed.is_empty());
    fs::remove_dir_all(t).unwrap();
}

#[test]
fn bulk_rename() {
    let items: Vec<(String, bool)> = [("IMG_1.jpg", false), ("IMG_2.jpg", false), ("IMG_dir.x", true)].map(|(n, d)| (n.to_owned(), d)).into();
    let replace = Rule::Replace { find: "IMG_".into(), with: "Trip ".into() };
    assert_eq!(new_names(&items, &replace), ["Trip 1.jpg", "Trip 2.jpg", "Trip dir.x"]);
    let number = Rule::Number { base: "Photo".into(), start: 9 };
    assert_eq!(new_names(&items, &number), ["Photo 09.jpg", "Photo 10.jpg", "Photo 11"]);

    let t = temp("bulk");
    for n in ["a", "b", "c", "other"] {
        fs::write(t.join(n), n).unwrap();
    }
    let pair = |a: &str, b: &str| (t.join(a), t.join(b));
    assert!(problem(&[pair("a", "x"), pair("b", "X")]).is_some());
    assert!(problem(&[pair("a", "other")]).is_some());
    let r = rename_all(&[pair("a", "b"), pair("b", "c"), pair("c", "a")]);
    assert!(r.failed.is_empty(), "{r:?}");
    let read = |n: &str| fs::read_to_string(t.join(n)).unwrap();
    assert_eq!((read("a"), read("b"), read("c")), ("c".into(), "a".into(), "b".into()));
    assert_eq!(fs::read_dir(&t).unwrap().count(), 4);
    fs::remove_dir_all(t).unwrap();
}

#[test]
fn sizes_and_live_changes() {
    let t = temp("watch");
    fs::create_dir(t.join("sub")).unwrap();
    fs::write(t.join("a"), vec![0; 1000]).unwrap();
    fs::write(t.join("sub").join("b"), vec![0; 234]).unwrap();
    assert_eq!(folder_size(&t, &AtomicBool::new(false)), 1234);

    let (send, changes) = channel();
    let watch = Watch::new(&t, move || {
        let _ = send.send(());
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(changes.try_recv().is_err());
    fs::write(t.join("new"), "x").unwrap();
    changes.recv_timeout(Duration::from_secs(3)).expect("change not noticed");
    drop(watch);
    assert!(changes.recv_timeout(Duration::from_secs(3)).is_err());
    fs::remove_dir_all(t).unwrap();
}
