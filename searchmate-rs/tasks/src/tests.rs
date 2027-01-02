use crate::computer::*;
use crate::hardware::*;
use crate::limits;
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
    let board = Board::read(&table);
    assert_eq!(board.sticks.iter().map(Stick::line).collect::<Vec<_>>(), [line("DIMM 1", "16.0 GB DDR5 5600 MT/s Maker")]);
    assert_eq!(board.most, 0);
    assert_eq!(Board::read(&[]), Board::default());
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

const GB: u64 = 1 << 30;

fn stick(gb: u64, kind: u8, form: u8) -> Stick {
    Stick { bytes: gb * GB, kind, form, speed: 3200, ..Stick::default() }
}

fn laptop(processor: &str, most: u64, sticks: &[Stick]) -> Found {
    let board = Board { chassis: 10, most: most * GB, sticks: sticks.to_vec(), ..Board::default() };
    Found { board, processor: processor.into(), is_portable: true, drives: vec![Drive { bus: 17, bytes: 1, ..Drive::default() }], ..Found::default() }
}

const DDR4: u8 = 0x1A;
const DDR5: u8 = 0x22;
const LPDDR5: u8 = 0x23;
const SO_DIMM: u8 = 0x0D;
const CHIPS: u8 = 0x0B;

#[test]
fn reads_what_the_main_board_takes() {
    let mut table = vec![0; 8];
    table.extend([3, 6, 0, 0, 0, 0x80 | 10, 0, 0]);
    let board = [0x10, 0x17, 0x3B, 0, 3, 3, 3, 0, 0, 0, 4, 0xFE, 0xFF, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    table.extend(board);
    table.extend([0, 0]);
    let mut other = board;
    (other[2], other[5]) = (0x3C, 5);
    table.extend(other);
    table.extend([0, 0]);
    for (array, at) in [(0x3B, 0), (0x3C, 0), (0x3B, 0)] {
        let mut stick = [0u8; 0x15];
        (stick[0], stick[1], stick[4], stick[0x0D]) = (17, 0x15, array, 0x20 + at);
        table.extend(stick);
        table.extend([0, 0]);
    }
    table.extend([9, 8, 0, 0, 0, 0xB6, 0, 3, 0, 0]);
    let board = Board::read(&table);
    assert_eq!((board.chassis, board.most, board.sticks.len()), (10, 64 * GB, 2), "the memory of another part of the computer does not count");
    assert_eq!(board.slots, [(0xB6, true)]);

    let mut big = vec![0; 8];
    let mut array = [0u8; 0x17];
    (array[0], array[1], array[5], array[10]) = (16, 0x17, 3, 0x80);
    array[0x0F..].copy_from_slice(&(4096 * GB).to_le_bytes());
    big.extend(array);
    big.extend([0, 0]);
    assert_eq!(Board::read(&big).most, 4096 * GB);
}

#[test]
fn says_how_much_memory_fits() {
    let says = |found: &Found| {
        let lines = advice(found);
        [value(&lines, "Memory"), value(&lines, "Sizes that fit"), value(&lines, "Places for sticks")].map(str::to_owned)
    };
    let i7 = "12th Gen Intel(R) Core(TM) i7-12700H";
    let mine = [stick(8, DDR4, SO_DIMM), stick(8, DDR4, SO_DIMM)];
    let full = "2, all full, so old sticks have to come out";
    assert_eq!(says(&laptop(i7, 64, &mine)), ["Yes, up to 64 GB. You have 16 GB now.", "32 GB (2 x 16 GB), 64 GB (2 x 32 GB)", full]);
    assert_eq!(says(&laptop(i7, 32, &mine))[1], "32 GB (2 x 16 GB)", "the smaller of the two counts");
    assert_eq!(says(&laptop(i7, 128, &mine))[1], "32 GB (2 x 16 GB), 64 GB (2 x 32 GB)");
    assert_eq!(says(&laptop("Unknown", 0, &mine))[0], "Yes, but the main board does not say how much. You have 16 GB.");
    assert_eq!(says(&laptop("Unknown", 1024, &mine))[0], "Yes, up to 64 GB. You have 16 GB now.", "no shop has bigger sticks");
    assert_eq!(says(&laptop(i7, 16, &mine))[0], "No need. 16 GB is the most it takes.");
    assert_eq!(says(&laptop(i7, 8, &mine))[0], "Yes, up to 64 GB. You have 16 GB now.", "a board that takes less than it has is wrong");
    let half = [stick(8, DDR4, CHIPS), stick(0, 0, 0)];
    assert_eq!(says(&laptop(i7, 40, &half)), ["Yes, up to 40 GB. You have 8 GB now.", "12 GB (soldered + 1 x 4 GB), 16 GB (soldered + 1 x 8 GB), 24 GB (soldered + 1 x 16 GB), 40 GB (soldered + 1 x 32 GB)", "1, 1 free"]);
    let ultra = "Intel(R) Core(TM) Ultra 7 155H";
    assert_eq!(says(&laptop(ultra, 96, &[stick(16, DDR5, SO_DIMM), stick(0, 0, 0)]))[1], "32 GB (2 x 16 GB), 48 GB (2 x 24 GB), 64 GB (2 x 32 GB), 96 GB (2 x 48 GB)");
    for form in [CHIPS, SO_DIMM] {
        let chips = [stick(8, LPDDR5, form), stick(8, LPDDR5, form), stick(0, 0, 0)];
        assert_eq!(says(&laptop(ultra, 96, &chips))[0], "No. The 16 GB are soldered to the main board.");
    }
    assert_eq!(says(&laptop(i7, 64, &[]))[0], "The main board does not say.");
}

#[test]
fn says_what_else_can_change() {
    let mut found = laptop("Intel(R) Core(TM) i5-7200U CPU @ 2.50GHz", 32, &[stick(8, DDR4, SO_DIMM)]);
    found.drives = vec![Drive { bus: 11, spins: Some(true), bytes: 1, ..Drive::default() }, Drive { bus: 7, spins: Some(false), bytes: 1, ..Drive::default() }];
    found.battery = Some(Battery { new: 50_000, now: 20_000, ..Battery::default() });
    let lines = advice(&found);
    assert!(value(&lines, "Graphics").starts_with("No") && value(&lines, "Processor").starts_with("No"));
    assert!(value(&lines, "Battery").contains("40%"));
    assert!(value(&lines, "Made for Windows 11").starts_with("No"));
    let from = lines.iter().position(|l| l.0 == "Worth changing").unwrap();
    assert_eq!(lines[from..].len(), 4, "{lines:?}");

    let mut full = laptop("12th Gen Intel(R) Core(TM) i7-12700H", 64, &[stick(16, DDR4, SO_DIMM)]);
    assert_eq!(value(&advice(&full), "Worth changing"), "Nothing has to be changed.");
    full.memory_used = 83;
    assert!(value(&advice(&full), "Worth changing").contains("83%"));

    found.is_portable = false;
    (found.board.chassis, found.board.socket, found.board.slots) = (3, 0x31, vec![(0xB6, false)]);
    let lines = advice(&found);
    assert!(value(&lines, "Graphics").starts_with("Yes") && value(&lines, "Processor").contains("AM4"));
    found.drives = vec![Drive { bus: 13, bytes: 1, ..Drive::default() }];
    assert!(value(&advice(&found), "Drive").starts_with("No"));
    found.is_virtual = true;
    assert_eq!(advice(&found).len(), 2);
}

#[test]
fn knows_the_processors() {
    let gb = |name: &str| limits::of(name).map(|l| (l.gb, l.year, l.eleven));
    for (name, limit) in [
        ("12th Gen Intel(R) Core(TM) i7-12700H", (64, 2022, true)),
        ("12th Gen Intel(R) Core(TM) i7-12800HX", (128, 2022, true)),
        ("12th Gen Intel(R) Core(TM) i5-1235U", (64, 2022, true)),
        ("12th Gen Intel(R) Core(TM) i5-12400F", (128, 2021, true)),
        ("Intel(R) Core(TM) i7-8550U CPU @ 1.80GHz", (32, 2017, true)),
        ("Intel(R) Core(TM) i7-8565U CPU @ 1.80GHz", (64, 2018, true)),
        ("Intel(R) Core(TM) i7-4770K CPU @ 3.50GHz", (32, 2013, false)),
        ("Intel(R) Core(TM) i5-1035G1 CPU @ 1.00GHz", (64, 2019, true)),
        ("11th Gen Intel(R) Core(TM) i7-11370H @ 3.30GHz", (64, 2021, true)),
        ("11th Gen Intel(R) Core(TM) i7-11800H @ 2.30GHz", (128, 2021, true)),
        ("Intel(R) Core(TM) Ultra 7 155H", (96, 2023, true)),
        ("Intel(R) Core(TM) Ultra 7 258V", (32, 2024, true)),
        ("Intel(R) Core(TM) Ultra 9 285K", (256, 2024, true)),
        ("Intel(R) Core(TM) 7 150U", (96, 2024, true)),
        ("Intel(R) N100", (16, 2023, true)),
        ("Intel(R) Celeron(R) CPU  N3060  @ 1.60GHz", (8, 2013, false)),
        ("Intel(R) Celeron(R) N4020 CPU @ 1.10GHz", (8, 2017, true)),
        ("AMD Ryzen 5 PRO 5675U with Radeon Graphics", (64, 2022, true)),
        ("AMD Ryzen 7 5800H with Radeon Graphics", (0, 2021, true)),
        ("AMD Ryzen 5 5600X 6-Core Processor", (128, 2020, true)),
        ("AMD Ryzen 7 7735HS with Radeon Graphics", (64, 2023, true)),
        ("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", (256, 2023, true)),
        ("AMD Ryzen 9 7945HX with Radeon Graphics", (64, 2023, true)),
        ("AMD Ryzen 7 7800X3D 8-Core Processor", (128, 2022, true)),
        ("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", (256, 2024, true)),
        ("AMD RYZEN AI MAX+ 395 w/ Radeon 8060S", (128, 2025, true)),
        ("AMD Ryzen 5 2500U with Radeon Vega Mobile Gfx", (0, 2017, false)),
        ("Snapdragon(R) X Elite - X1E80100 - Qualcomm(R) Oryon(TM) CPU", (64, 2024, true)),
    ] {
        assert_eq!(gb(name), Some(limit), "{name}");
    }
    assert_eq!(gb("Intel(R) Core(TM) i7-12700TE"), None);
    let list = include_str!("limits.txt");
    assert_eq!(limits::rows(list).count(), list.lines().filter(|l| !l.starts_with('#')).count(), "each line can be read");
}

#[test]
fn reads_the_name_of_a_screen() {
    let mut data = vec![0u8; 128];
    (data[21], data[22], data[75]) = (34, 19, 0xFC);
    data[77..82].copy_from_slice(b"Dell\n");
    let (name, inches) = about_screen(&data);
    assert_eq!((name.as_str(), inches.map(f64::round)), ("Dell", Some(15.0)));
    (data[66], data[67], data[68]) = (88, 194, 0x10);
    assert_eq!(about_screen(&data).1.map(|i| (i * 10.0).round()), Some(155.0));
    assert_eq!(about_screen(&[]), (String::new(), None));
}

#[test]
fn tells_about_the_parts() {
    let hardware = Hardware::read();
    for line in &hardware.lines {
        println!("{:22} {}", line.0, line.1);
    }
    let place = |label: &str| hardware.lines.iter().position(|l| l.0 == label).unwrap();
    assert!(place("Computer") == 0 && place("Size") < place("What you can change"));
    assert_eq!(for_address("A b&c"), "A%20b%26c");
}

#[test]
fn copies_only_what_is_selected() {
    let lines = [line("Memory", ""), line("Together", "16 GB"), line("Place 1", "8 GB"), line("Drives", ""), line("Name", "WD")];
    assert_eq!(as_text(&lines, &[2]), "8 GB");
    assert_eq!(as_text(&lines, &[2, 4]), "Place 1: 8 GB\r\nName: WD");
    assert_eq!(as_text(&lines, &[0]), "Memory\r\nTogether: 16 GB\r\nPlace 1: 8 GB");
    assert_eq!(as_text(&lines, &[0, 1]), as_text(&lines, &[0]));
    assert_eq!(as_text(&lines, &[]), "");
    assert!(all_as_text(&lines).ends_with("Drives\r\nName: WD"));
}
