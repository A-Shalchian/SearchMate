use searchmate_core::index::Record;
use searchmate_core::{Index, idle, search};
use std::time::Instant;

fn main() {
    const FILES: u64 = 1_500_000;
    const FOLDERS: u64 = 200_000;
    let mut records: Vec<Record> = (0..FOLDERS)
        .map(|i| Record { id: 100 + i, parent: if i < 50 { 5 } else { 100 + i / 8 }, is_dir: true, name: format!("Folder {i}").into() })
        .collect();
    records.extend((0..FILES).map(|i| Record {
        id: 1_000_000 + i,
        parent: 100 + i * 7919 % FOLDERS,
        is_dir: false,
        name: format!("Report_{}_{i:x}.{}", i * 31 % 9973, ["txt", "dll", "jpg", "json"][i as usize % 4]).into(),
    }));
    let started = Instant::now();
    let index = Index::from_records("C:\\", 5, &records);
    println!("{} entries built in {} ms", index.entries.len(), started.elapsed().as_millis());
    drop(records);
    for query in ["r", "report 42", "folder 199", "zzz"] {
        let mut times: Vec<f64> = (0..9)
            .map(|_| {
                let started = Instant::now();
                std::hint::black_box(search(&index, query, 500));
                started.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!("{query:?}: {:.1} ms", times[4]);
    }
    idle::enter();
    println!("private memory {:.0} MB", idle::process_memory_mb().1);
}
