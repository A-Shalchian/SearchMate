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

mod finding {
    use searchmate_core::compare::{self, Kind};
    use searchmate_core::{dupes, git, space};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64};

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sm-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn duplicates_need_equal_contents() {
        let dir = folder("dupes");
        fs::create_dir_all(dir.join("in")).unwrap();
        let mut big = vec![7u8; 200_000];
        fs::write(dir.join("a.bin"), &big).unwrap();
        fs::write(dir.join("in").join("b.bin"), &big).unwrap();
        big[150_000] = 8;
        fs::write(dir.join("almost.bin"), &big).unwrap();
        fs::write(dir.join("s1.txt"), "same").unwrap();
        fs::write(dir.join("s2.txt"), "same").unwrap();
        fs::write(dir.join("s3.txt"), "diff").unwrap();
        fs::write(dir.join("empty1"), "").unwrap();
        fs::write(dir.join("empty2"), "").unwrap();
        fs::hard_link(dir.join("almost.bin"), dir.join("linked.bin")).unwrap();
        let groups = dupes::find(&dir, 0, &Default::default());
        assert_eq!(groups.len(), 2, "{groups:?}");
        assert_eq!(groups[0].files, [dir.join("a.bin"), dir.join("in").join("b.bin")]);
        assert_eq!(groups[1].files, [dir.join("s1.txt"), dir.join("s2.txt")]);
        assert_eq!(dupes::find(&dir, 1000, &Default::default()).len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compares_two_folders() {
        let dir = folder("compare");
        let (a, b) = (dir.join("a"), dir.join("b"));
        fs::create_dir_all(a.join("both")).unwrap();
        fs::create_dir_all(b.join("BOTH")).unwrap();
        fs::create_dir_all(a.join("new").join("deep")).unwrap();
        fs::write(a.join("both").join("same.txt"), "same").unwrap();
        fs::write(b.join("BOTH").join("same.txt"), "same").unwrap();
        fs::write(b.join("BOTH").join("extra.txt"), "x").unwrap();
        fs::write(b.join("old.txt"), "old").unwrap();
        fs::write(a.join("old.txt"), "newer").unwrap();
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for old in [b.join("old.txt"), b.join("BOTH").join("same.txt")] {
            fs::File::options().write(true).open(old).unwrap().set_modified(hour_ago).unwrap();
        }
        let mut found = compare::folders(&a, &b, &AtomicBool::new(false)).unwrap();
        found.sort_by(|x, y| x.path.cmp(&y.path));
        let found: Vec<_> = found.iter().map(|d| (d.path.as_path(), d.kind)).collect();
        let both = Path::new("both").join("extra.txt");
        assert_eq!(found, [(both.as_path(), Kind::OnlyRight), (Path::new("new"), Kind::OnlyLeft), (Path::new("old.txt"), Kind::NewerLeft)]);
        assert!(compare::folders(&a, &dir.join("missing"), &AtomicBool::new(false)).is_err());

        let deny = std::process::Command::new("icacls").arg(b.join("BOTH")).args(["/deny", "*S-1-1-0:(RD)"]).output().unwrap();
        assert!(deny.status.success());
        let found = compare::folders(&a, &b, &AtomicBool::new(false)).unwrap();
        let undo = std::process::Command::new("icacls").arg(b.join("BOTH")).args(["/remove:d", "*S-1-1-0"]).output().unwrap();
        assert!(undo.status.success());
        let inside: Vec<_> = found.iter().filter(|d| d.path.starts_with("both")).map(|d| (d.path.as_path(), d.kind)).collect();
        assert_eq!(inside, [(Path::new("both"), Kind::Unread)]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn space_adds_up() {
        let dir = folder("space");
        fs::create_dir_all(dir.join("in")).unwrap();
        fs::write(dir.join("in").join("big.bin"), vec![0u8; 1 << 20]).unwrap();
        fs::write(dir.join("small.txt"), "small").unwrap();
        let root = space::scan(&dir, "root".into(), &AtomicBool::new(false), &AtomicU64::new(0));
        assert_eq!(root.size, (1 << 20) + 5);
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].children[0].name, "big.bin");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn git_marks_a_real_repository() {
        let dir = folder("git");
        let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&dir).output().unwrap();
        git(&["init", "-b", "main"]);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src").join("a.txt"), "a").unwrap();
        fs::write(dir.join("done.txt"), "a").unwrap();
        git(&["add", "."]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-m", "x"]);
        fs::write(dir.join("src").join("a.txt"), "changed").unwrap();
        fs::write(dir.join("new.txt"), "n").unwrap();
        let state = git::state(&dir).unwrap();
        assert_eq!(state.branch, "main");
        assert_eq!(state.marks.get("src"), Some(&git::Mark::Changed));
        assert_eq!(state.marks.get("new.txt"), Some(&git::Mark::New));
        assert_eq!(state.marks.len(), 2);
        assert_eq!(git::state(&dir.join("src")).unwrap().marks.get("a.txt"), Some(&git::Mark::Changed));
        fs::remove_dir_all(dir).unwrap();
    }
}
