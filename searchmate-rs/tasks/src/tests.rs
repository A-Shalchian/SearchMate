use crate::list::*;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn raw(pid: u32, name: &str, memory: u64) -> Raw {
    Raw { pid, name: name.into(), memory, started: pid as u64, cpu: 0 }
}

#[test]
fn reads_this_process_and_its_work() {
    let mut sampler = Sampler::default();
    sampler.sample();
    let started = Instant::now();
    let mut n = 0u64;
    while started.elapsed() < Duration::from_millis(600) {
        n = std::hint::black_box(n.wrapping_mul(31).wrapping_add(7));
    }
    let all = sampler.sample();
    let (me, cpu) = all.iter().find(|r| r.0.pid == std::process::id()).unwrap();
    let one_core = 100.0 / std::thread::available_parallelism().unwrap().get() as f32;
    assert!(*cpu > one_core * 0.5 && *cpu < one_core * 3.0, "{cpu} of {one_core}");
    assert!(me.memory > 100_000 && me.memory < 2_000_000_000, "{}", me.memory);
    assert!(me.name.starts_with("searchmate_tasks"));
    let total: f32 = all.iter().map(|r| r.1).sum();
    assert!(total <= 101.0, "{total}");
}

#[test]
fn groups_finds_and_sorts() {
    let all = [(raw(1, "b.exe", 5), 1.0), (raw(2, "A.exe", 50), 0.0), (raw(3, "B.exe", 7), 2.0), (raw(4, "System", 1), 0.5)];
    let mut rows = group(&all, "");
    sort(&mut rows, Sort::Cpu, false);
    assert_eq!((&rows[0].name[..], rows[0].cpu, rows[0].memory, &rows[0].pids[..]), ("b", 3.0, 12, &[1, 3][..]));
    sort(&mut rows, Sort::Name, true);
    assert_eq!(rows.iter().map(|r| &r.name[..]).collect::<Vec<_>>(), ["System", "b", "A"]);
    assert_eq!(group(&all, "SYS").len(), 1);
    assert_eq!(group(&all, "2")[0].name, "A");
}

#[test]
fn ends_the_right_program_only() {
    let mut child = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
    let mine = |started: Option<u64>| {
        let all = read(&mut Vec::new());
        let r = all.iter().find(|r| r.pid == child.id()).unwrap();
        Row { name: "ping".into(), pids: vec![r.pid], started: vec![started.unwrap_or(r.started)], ..Row::default() }
    };
    assert_eq!(end(&mine(Some(1))), Ended::All);
    let row = mine(None);
    assert!(child.try_wait().unwrap().is_none(), "another program with the same number stays");
    assert_eq!(end(&row), Ended::All);
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert_eq!(end(&row), Ended::All, "it is already gone");
}

#[test]
fn never_ends_a_part_of_windows() {
    let row = Row { name: "csrss".into(), pids: vec![std::process::id()], started: vec![0], ..Row::default() };
    assert_eq!(end(&row), Ended::NotAllowed);
}
