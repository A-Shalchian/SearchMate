use searchmate_core::{IndexHandle, search};
use std::sync::mpsc::channel;
use std::time::Duration;

const LONG: Duration = Duration::from_secs(10);

#[test]
fn a_new_file_is_found_after_the_index_says_it_is_outdated() {
    let root = std::env::temp_dir().join(format!("sm-fresh-{}", std::process::id()));
    std::fs::create_dir_all(root.join("sub")).unwrap();
    unsafe { std::env::set_var("SEARCHMATE_ROOTS", &root) };
    let index = IndexHandle::default();
    let (outdated, told) = channel();
    index.on_outdated(move || outdated.send(()).unwrap());
    let build = || {
        let (send, done) = channel();
        index.build_in_background(move |_| send.send(()).unwrap());
        done.recv_timeout(LONG).unwrap();
    };
    build();
    std::thread::sleep(Duration::from_millis(300));
    assert!(index.rebuild_in().is_none());

    std::fs::write(root.join("sub").join("setup.exe"), "x").unwrap();
    assert!(told.recv_timeout(Duration::from_millis(500)).is_err(), "programs are not in the index");
    std::fs::write(root.join("sub").join("brand new.txt"), "x").unwrap();
    told.recv_timeout(LONG).unwrap();
    assert!(index.rebuild_in().is_some());
    assert!(search(&index.get(), "brand", 5).is_empty());
    build();
    assert_eq!(search(&index.get(), "brand", 5).len(), 1);
    std::fs::remove_dir_all(root).unwrap();
}
