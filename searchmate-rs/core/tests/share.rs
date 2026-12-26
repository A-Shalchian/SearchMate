use searchmate_core::{IndexHandle, share};
use std::time::{Duration, Instant};

#[test]
fn another_program_can_ask_the_index() {
    let root = std::env::temp_dir().join(format!("sm-share-{}", std::process::id()));
    std::fs::create_dir_all(root.join("in")).unwrap();
    for name in ["report.pdf", "report.txt", "in\\Repört 2.pdf", "photo.png"] {
        std::fs::write(root.join(name), "x").unwrap();
    }
    unsafe {
        std::env::set_var("SEARCHMATE_ROOTS", &root);
        std::env::set_var("SEARCHMATE_CONFIG", &root);
    }
    assert!(share::ask("report").is_err(), "nobody answers yet");
    let index = IndexHandle::default();
    share::serve(index.clone(), || {});
    index.build_in_background(|_| {});
    let started = Instant::now();
    let found = loop {
        match share::ask("type:pdf") {
            Ok(found) => break found,
            Err(e) if started.elapsed() > Duration::from_secs(10) => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut paths: Vec<String> = found.entries.iter().map(|e| found.path(e)).collect();
    paths.sort();
    let path = |name: &str| root.join(name).to_string_lossy().into_owned();
    assert_eq!(paths, [path("in\\Repört 2.pdf"), path("report.pdf")]);
    assert_eq!(found.files(), 5, "says how many were searched");
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| assert_eq!(share::ask("photo").unwrap().entries.len(), 1));
        }
    });
    let pipe = format!("\\\\.\\pipe\\{}", searchmate_core::single::name("searchmate-files"));
    let silent = || std::fs::OpenOptions::new().read(true).write(true).open(&pipe);
    let first = (0..100).find_map(|_| silent().map_err(|_| std::thread::sleep(Duration::from_millis(10))).ok());
    let mut stuck = vec![first.expect("a free pipe")];
    assert_eq!(share::ask("photo").unwrap().entries.len(), 1, "one silent program does not block the others");
    while let Ok(one) = silent() {
        stuck.push(one);
    }
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(share::ask("photo").unwrap().entries.len(), 1, "silent programs are dropped");
    drop(stuck);
    assert_eq!(share::ask("nothing like this").unwrap().entries.len(), 0);
    let _ = std::fs::remove_dir_all(&root);
}
