use crate::computer::*;
use crate::list::*;
use crate::program::*;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn raw(pid: u32, name: &str, memory: u64) -> Raw {
    Raw { pid, name: name.into(), memory, started: pid as u64, ..Raw::default() }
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
    assert_eq!(end(&row), Ended::Vital);
}

fn value<'a>(lines: &'a [Line], label: &str) -> &'a str {
    lines.iter().find(|l| l.0 == label && !l.1.is_empty()).map_or("", |l| &l.1)
}

#[test]
fn tells_about_a_program() {
    let mut child = Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mut sampler = Sampler::default();
    let all = sampler.sample();
    let rows = group(&all, &child.id().to_string());
    let main = main_process(&rows[0], &all).unwrap().clone();
    let lines = About::read(&rows[0], &main, &all).lines(&rows[0], &main, &all, &Default::default());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(value(&lines, "File").to_lowercase().ends_with("\\ping.exe"), "{lines:?}");
    assert_eq!(value(&lines, "Made by"), "Microsoft Corporation");
    assert!(value(&lines, "Command").ends_with("-n 60 127.0.0.1"));
    assert!(value(&lines, "Started by").starts_with("searchmate_tasks"));
    assert_eq!((value(&lines, "State"), value(&lines, "Kind"), value(&lines, "Processes")), ("Running", "64-bit", "1"));
    assert!(value(&lines, "Threads").parse::<u32>().unwrap() >= 1 && value(&lines, "Handles").parse::<u32>().unwrap() > 10);
}

#[test]
fn tells_about_the_computer() {
    let lines = Computer::default().lines(12.0, &Live::default());
    for label in ["Windows", "Name", "Cores", "On for", "Free", "C:"] {
        assert!(!value(&lines, label).is_empty(), "{label}: {lines:?}");
    }
    assert!(value(&lines, "Cores").parse::<usize>().unwrap() > 0);
}

#[test]
fn reads_memory_sticks() {
    let mut table = vec![0; 8];
    let mut stick = vec![0u8; 0x22];
    (stick[0], stick[1], stick[0x10], stick[0x12], stick[0x17]) = (17, 0x22, 1, 34, 2);
    stick[0x0C..0x0E].copy_from_slice(&16384u16.to_le_bytes());
    stick[0x20..0x22].copy_from_slice(&5600u16.to_le_bytes());
    table.extend([1, 4, 0, 0, 0, 0]);
    table.extend(&stick);
    table.extend(b"DIMM 1\0Maker\0\0");
    table.extend([17, 200, 0]);
    assert_eq!(memory_sticks(&table), [line("DIMM 1", "16.0 GB DDR5 5600 MT/s Maker")]);
    assert!(memory_sticks(&[]).is_empty());
}

#[test]
fn takes_the_busiest_graphics_engine() {
    let engine = |pid, engine, value| (format!("pid_{pid}_luid_0x0_0x1_phys_0_eng_{engine}_engtype_3D"), value);
    let (total, programs) = busiest_engines(&[engine(10, 0, 30.0), engine(11, 0, 25.0), engine(10, 1, 40.0), ("odd".into(), 99.0)]);
    assert_eq!((total, programs[&10], programs[&11]), (55.0, 40.0, 25.0));
}

#[test]
fn letters_go_to_the_next_program_with_them() {
    let rows = ["Chrome", "Paint", "code", "Zoom"].map(|name| Row { name: name.into(), ..Row::default() });
    assert_eq!(starting_with(&rows, "c", 0), Some(0));
    assert_eq!(starting_with(&rows, "C", 1), Some(2));
    assert_eq!(starting_with(&rows, "c", 3), Some(0));
    assert_eq!((starting_with(&rows, "x", 0), starting_with(&[], "c", 5)), (None, None));
}

#[test]
fn the_window_stays_on_the_screen() {
    let screen = windows_sys::Win32::Foundation::RECT { left: -1366, top: 0, right: 0, bottom: 728 };
    assert_eq!(crate::fit([-1000, 100, 1275, 825], screen), [-1275, 0, 1275, 728]);
    assert_eq!(crate::fit([-1300, 20, 500, 400], screen), [-1300, 20, 500, 400]);
}

#[test]
fn windows_gets_back_what_it_started_before() {
    use crate::takeover::*;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
    let key = format!("Software\\SearchMateTasksTest{}", std::process::id());
    let now = || read(HKEY_CURRENT_USER, &key, "Debugger");
    let ours = std::path::Path::new("C:\\a b\\SearchMateTasks.exe");
    put_back(HKEY_CURRENT_USER, &key).unwrap();
    for _ in 0..2 {
        point_at(HKEY_CURRENT_USER, &key, ours).unwrap();
        assert_eq!(now().unwrap(), "\"C:\\a b\\SearchMateTasks.exe\"");
    }
    put_back(HKEY_CURRENT_USER, &key).unwrap();
    assert_eq!(now(), None);

    write(HKEY_CURRENT_USER, &key, "Debugger", "other.exe").unwrap();
    put_back(HKEY_CURRENT_USER, &key).unwrap();
    assert_eq!(now().unwrap(), "other.exe", "a setting that is not ours stays");
    for _ in 0..2 {
        point_at(HKEY_CURRENT_USER, &key, ours).unwrap();
    }
    put_back(HKEY_CURRENT_USER, &key).unwrap();
    assert_eq!((now().unwrap().as_str(), read(HKEY_CURRENT_USER, &key, "BeforeSearchMate")), ("other.exe", None));
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, crate::wide(&key).as_ptr()) };
}
