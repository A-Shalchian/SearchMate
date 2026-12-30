//! What is known about the computer: its parts, and how busy they are.

use crate::list::{self, rate, size};
use crate::program::{Line, duration, line, text, text_at};
use crate::wide;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_ANY, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::GetActiveProcessorCount;

/// What only the Windows counters know. Reading them takes a moment, so a thread of its own does it.
#[derive(Clone, Default)]
pub struct Live {
    pub gpu: f32,
    pub gpu_of: HashMap<u32, f32>,
    pub gpu_memory_of: HashMap<u32, u64>,
    pub disk_read: u64,
    pub disk_written: u64,
    /// In percent of the normal speed.
    pub speed: f32,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
pub static WATCHED: AtomicBool = AtomicBool::new(true);

pub fn live() -> Live {
    LIVE.lock().unwrap().clone().unwrap_or_default()
}

pub fn watch() {
    std::thread::spawn(|| {
        let Some(counters) = Counters::open() else { return };
        loop {
            if WATCHED.load(SeqCst) {
                let now = counters.read();
                *LIVE.lock().unwrap() = Some(now);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

pub struct Counters {
    query: PDH_HQUERY,
    gpu: PDH_HCOUNTER,
    gpu_memory: PDH_HCOUNTER,
    read: PDH_HCOUNTER,
    written: PDH_HCOUNTER,
    speed: PDH_HCOUNTER,
}

impl Counters {
    pub fn open() -> Option<Counters> {
        let mut query = null_mut();
        if unsafe { PdhOpenQueryW(null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: &str| {
            let mut counter = null_mut();
            unsafe { PdhAddEnglishCounterW(query, wide(path).as_ptr(), 0, &mut counter) };
            counter
        };
        let counters = Counters {
            query,
            gpu: add("\\GPU Engine(*)\\Utilization Percentage"),
            gpu_memory: add("\\GPU Process Memory(*)\\Dedicated Usage"),
            read: add("\\PhysicalDisk(_Total)\\Disk Read Bytes/sec"),
            written: add("\\PhysicalDisk(_Total)\\Disk Write Bytes/sec"),
            speed: add("\\Processor Information(_Total)\\% Processor Performance"),
        };
        unsafe { PdhCollectQueryData(query) };
        Some(counters)
    }

    pub fn read(&self) -> Live {
        unsafe { PdhCollectQueryData(self.query) };
        let one = |counter| values(counter).first().map_or(0.0, |v| v.1);
        let mut live = Live {
            disk_read: one(self.read) as u64,
            disk_written: one(self.written) as u64,
            speed: one(self.speed) as f32,
            ..Live::default()
        };
        (live.gpu, live.gpu_of) = busiest_engines(&values(self.gpu));
        for (name, value) in values(self.gpu_memory) {
            if let Some(pid) = pid_in(&name) {
                *live.gpu_memory_of.entry(pid).or_default() += value as u64;
            }
        }
        live
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn values(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
    let (mut bytes, mut count) = (0, 0);
    unsafe {
        if counter.is_null() || PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, null_mut()) != PDH_MORE_DATA {
            return Vec::new();
        }
        let mut buffer = vec![0u64; bytes as usize / 8 + 1];
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, buffer.as_mut_ptr().cast()) != 0 {
            return Vec::new();
        }
        let items = std::slice::from_raw_parts(buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize);
        items.iter().filter(|i| i.FmtValue.CStatus <= 1).map(|i| (text_at(i.szName), i.FmtValue.Anonymous.doubleValue)).collect()
    }
}

fn pid_in(name: &str) -> Option<u32> {
    name.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

/// A graphics card has several engines that work side by side, so adding them up would go over 100%. The busiest one counts, as in Windows.
pub fn busiest_engines(values: &[(String, f64)]) -> (f32, HashMap<u32, f32>) {
    let mut engines: HashMap<&str, f64> = HashMap::new();
    let mut programs: HashMap<u32, f32> = HashMap::new();
    for (name, value) in values {
        let Some(pid) = pid_in(name) else { continue };
        let engine = name.splitn(3, '_').nth(2).unwrap_or_default();
        *engines.entry(engine).or_default() += value;
        let most = programs.entry(pid).or_default();
        *most = most.max(*value as f32);
    }
    (engines.values().fold(0.0, |a: f64, b| a.max(*b)).min(100.0) as f32, programs)
}

fn registry(key: &str, name: &str) -> Vec<u8> {
    let mut data = vec![0u8; 1024];
    let mut len = data.len() as u32;
    let result = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_ANY, null_mut(), data.as_mut_ptr().cast(), &mut len) };
    data.truncate(if result == 0 { len as usize } else { 0 });
    data
}

fn registry_text(key: &str, name: &str) -> String {
    let units: Vec<u16> = registry(key, name).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    text(&units).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn registry_number(key: &str, name: &str) -> u64 {
    registry(key, name).iter().take(8).rev().fold(0, |n, b| n << 8 | *b as u64)
}

/// The parts of the computer, which do not change while it runs.
pub struct Parts {
    system: Vec<Line>,
    processor: Vec<Line>,
    memory: Vec<Line>,
    graphics: Vec<(String, Vec<Line>)>,
    mhz: u64,
}

impl Parts {
    pub fn read() -> Parts {
        const WINDOWS: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
        const BOARD: &str = "HARDWARE\\DESCRIPTION\\System\\BIOS";
        const PROCESSOR: &str = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";
        let build = registry_text(WINDOWS, "CurrentBuildNumber");
        let name = if build.parse::<u32>().unwrap_or(0) >= 22000 { "Windows 11" } else { "Windows 10" };
        let mhz = registry_number(PROCESSOR, "~MHz");
        let mut graphics = Vec::new();
        for i in 0..16 {
            let key = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e968-e325-11ce-bfc1-08002be10318}}\\{i:04}");
            let name = registry_text(&key, "DriverDesc");
            let memory = registry_number(&key, "HardwareInformation.qwMemorySize");
            if name.is_empty() || registry(&key, "HardwareInformation.AdapterString").is_empty() || graphics.iter().any(|g: &(String, _)| g.0 == name) {
                continue;
            }
            let mut lines = vec![line("Driver", registry_text(&key, "DriverVersion"))];
            if memory > 0 {
                lines.push(line("Own memory", size(memory)));
            }
            graphics.push((name, lines));
        }
        let known = |lines: Vec<Line>| lines.into_iter().filter(|l| !l.1.is_empty()).collect::<Vec<_>>();
        Parts {
            system: known(vec![
                line("Maker", registry_text(BOARD, "SystemManufacturer")),
                line("Model", registry_text(BOARD, "SystemProductName")),
                line("Main board", registry_text(BOARD, "BaseBoardProduct")),
                line("BIOS", registry_text(BOARD, "BIOSVersion")),
                line("Windows", format!("{name} {} ({build}.{})", registry_text(WINDOWS, "DisplayVersion"), registry_number(WINDOWS, "UBR"))),
            ]),
            processor: vec![
                line("Name", registry_text(PROCESSOR, "ProcessorNameString")),
                line("Cores", cores().to_string()),
                line("Threads at once", unsafe { GetActiveProcessorCount(u16::MAX) }.to_string()),
                line("Normal speed", ghz(mhz as f64)),
            ],
            memory: memory_sticks(&firmware()),
            graphics,
            mhz,
        }
    }
}

fn ghz(mhz: f64) -> String {
    format!("{:.2} GHz", mhz / 1000.0)
}

fn cores() -> usize {
    let mut bytes = 0;
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &mut bytes);
        let mut buffer = vec![0u64; bytes as usize / 8 + 1];
        if GetLogicalProcessorInformationEx(RelationProcessorCore, buffer.as_mut_ptr().cast(), &mut bytes) == 0 {
            return 0;
        }
        let (mut at, mut count) = (0, 0);
        while at < bytes as usize {
            at += (*((buffer.as_ptr() as *const u8).add(at) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX)).Size as usize;
            count += 1;
        }
        count
    }
}

fn firmware() -> Vec<u8> {
    unsafe {
        let len = GetSystemFirmwareTable(RSMB, 0, null_mut(), 0);
        let mut data = vec![0u8; len as usize];
        GetSystemFirmwareTable(RSMB, 0, data.as_mut_ptr(), len);
        data
    }
}

/// Reads the memory sticks from the table that the main board keeps (SMBIOS, entries of type 17).
pub fn memory_sticks(table: &[u8]) -> Vec<Line> {
    const HEADER: usize = 8;
    let mut lines = Vec::new();
    let mut rest = table.get(HEADER..).unwrap_or_default();
    while let [kind, len, ..] = *rest {
        let Some((entry, after)) = rest.split_at_checked(len as usize).filter(|_| len >= 4) else { break };
        let end = after.windows(2).position(|w| w == [0, 0]).map_or(after.len(), |i| i + 2);
        let texts: Vec<_> = after[..end].split(|&b| b == 0).map(|t| String::from_utf8_lossy(t).trim().to_owned()).collect();
        rest = &after[end..];
        if kind != 17 {
            continue;
        }
        let number = |at: usize| entry.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        let words = |at: usize| entry.get(at).and_then(|&i| texts.get((i as usize).checked_sub(1)?)).cloned().unwrap_or_default();
        let bytes = match number(0x0C) {
            0 | 0xFFFF => {
                lines.push(line(&words(0x10), "Empty"));
                continue;
            }
            0x7FFF => entry.get(0x1C..0x20).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64) << 20,
            n if n & 0x8000 != 0 => ((n & 0x7FFF) as u64) << 10,
            n => (n as u64) << 20,
        };
        let kind = match entry.get(0x12) {
            Some(24) => "DDR3",
            Some(26) => "DDR4",
            Some(30) => "LPDDR4",
            Some(34) => "DDR5",
            Some(35) => "LPDDR5",
            _ => "",
        };
        let speed = [number(0x20), number(0x15)].into_iter().find(|&s| s != 0).map_or(String::new(), |s| format!("{s} MT/s"));
        let what = [size(bytes), kind.into(), speed, words(0x17), words(0x1A)];
        lines.push(line(&words(0x10), what.into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")));
    }
    lines
}

#[derive(Default)]
pub struct Computer {
    parts: Option<Parts>,
    /// One bit for each letter that had a drive.
    letters: u32,
    drives: Vec<(String, String)>,
    traffic: HashMap<u32, (u64, u64)>,
    taken: Option<Instant>,
}

impl Computer {
    pub fn lines(&mut self, cpu: f32, live: &Live) -> Vec<Line> {
        if self.parts.is_none() {
            self.parts = Some(Parts::read());
        }
        let mut all = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        unsafe { K32GetPerformanceInfo(&mut all, all.cb) };
        let pages = |n: usize| size((n * all.PageSize) as u64);
        let mut lines = vec![line("This computer", "")];
        let network = self.network();
        let drives = self.drives();
        let parts = self.parts.as_ref().unwrap();
        lines.extend(parts.system.iter().cloned());
        lines.push(line("On for", duration(unsafe { GetTickCount64() } / 1000)));
        lines.extend(battery());
        lines.push(line("Processor", ""));
        lines.extend(parts.processor.iter().cloned());
        if live.speed > 0.0 {
            lines.push(line("Speed now", ghz(parts.mhz as f64 * live.speed as f64 / 100.0)));
        }
        lines.push(line("In use", format!("{:.0}%", cpu.min(100.0))));
        lines.push(line("Running", format!("{} processes, {} threads, {} handles", all.ProcessCount, all.ThreadCount, all.HandleCount)));
        lines.push(line("Memory", ""));
        let (used, total) = list::memory();
        lines.push(line("In use", format!("{} of {} ({:.0}%)", size(used), size(total), used as f64 * 100.0 / total.max(1) as f64)));
        lines.push(line("Free", size(total - used)));
        lines.push(line("Kept for speed", pages(all.SystemCache)));
        lines.push(line("Reserved", format!("{} of {}", pages(all.CommitTotal), pages(all.CommitLimit))));
        lines.extend(parts.memory.iter().cloned());
        lines.push(line("Graphics", ""));
        lines.push(line("In use", format!("{:.0}%", live.gpu)));
        for (name, more) in &parts.graphics {
            lines.push(line("Name", name));
            lines.extend(more.iter().cloned());
        }
        lines.push(line("Drives", ""));
        lines.push(line("Reading", rate(live.disk_read)));
        lines.push(line("Writing", rate(live.disk_written)));
        lines.extend(drives);
        if !network.is_empty() {
            lines.push(line("Network", ""));
            lines.extend(network);
        }
        lines
    }

    fn drives(&mut self) -> Vec<Line> {
        let there = unsafe { GetLogicalDrives() };
        if self.letters != there {
            self.letters = there;
            self.drives.clear();
            for letter in (0..26u8).filter(|i| there >> i & 1 != 0).map(|i| (b'A' + i) as char) {
                const FIXED: u32 = 3;
                if unsafe { GetDriveTypeW(wide(&format!("{letter}:\\")).as_ptr()) } == FIXED {
                    self.drives.push((format!("{letter}:"), model(letter)));
                }
            }
        }
        let mut lines = Vec::new();
        for (drive, model) in &self.drives {
            let root = wide(&format!("{drive}\\"));
            let (mut free, mut total, mut system) = (0, 0, [0u16; 32]);
            unsafe {
                if GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, null_mut()) == 0 {
                    continue;
                }
                GetVolumeInformationW(root.as_ptr(), null_mut(), 0, null_mut(), null_mut(), null_mut(), system.as_mut_ptr(), 32);
            }
            lines.push(line(drive, format!("{} free of {}, {}", size(free), size(total), text(&system))));
            if !model.is_empty() {
                lines.push(line("", model));
            }
        }
        lines
    }

    fn network(&mut self) -> Vec<Line> {
        const UP: i32 = 1;
        let seconds = self.taken.replace(Instant::now()).map_or(0.0, |t| t.elapsed().as_secs_f64());
        let addresses = addresses();
        let mut lines = Vec::new();
        unsafe {
            let mut table: *mut MIB_IF_TABLE2 = null_mut();
            if GetIfTable2(&mut table) != 0 {
                return lines;
            }
            for card in std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) {
                let flags = card.InterfaceAndOperStatusFlags._bitfield;
                let (hardware, filter) = (flags & 1 != 0, flags & 2 != 0);
                if card.OperStatus != UP || !hardware || filter {
                    continue;
                }
                let now = (card.InOctets, card.OutOctets);
                let before = self.traffic.insert(card.InterfaceIndex, now).unwrap_or(now);
                let speed = |now: u64, before: u64| rate(if seconds > 0.0 { (now.saturating_sub(before) as f64 / seconds) as u64 } else { 0 });
                lines.push(line(&text(&card.Alias), text(&card.Description)));
                lines.push(line("Receiving", speed(now.0, before.0)));
                lines.push(line("Sending", speed(now.1, before.1)));
                lines.push(line("Link speed", format!("{} Mbit/s", card.ReceiveLinkSpeed / 1_000_000)));
                lines.extend(addresses.get(&card.InterfaceIndex).map(|a| line("Address", a)));
            }
            FreeMibTable(table.cast());
        }
        lines
    }
}

fn addresses() -> HashMap<u32, String> {
    let mut bytes = 0;
    unsafe {
        GetIpAddrTable(null_mut(), &mut bytes, 0);
        let mut buffer = vec![0u64; bytes as usize / 8 + 1];
        if GetIpAddrTable(buffer.as_mut_ptr().cast(), &mut bytes, 0) != 0 {
            return HashMap::new();
        }
        let table = buffer.as_ptr() as *const MIB_IPADDRTABLE;
        let rows = std::slice::from_raw_parts((*table).table.as_ptr(), (*table).dwNumEntries as usize);
        rows.iter().map(|r| (r.dwIndex, std::net::Ipv4Addr::from(r.dwAddr.to_le_bytes()).to_string())).collect()
    }
}

fn battery() -> Option<Line> {
    let mut power = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut power) };
    let plugged = if power.ACLineStatus == 1 { "plugged in" } else { "on battery" };
    (power.BatteryLifePercent <= 100 && power.BatteryFlag & 128 == 0).then(|| line("Battery", format!("{}%, {plugged}", power.BatteryLifePercent)))
}

/// The name of the drive that a letter is on. The answer is a `STORAGE_DEVICE_DESCRIPTOR`.
fn model(letter: char) -> String {
    const QUERY_PROPERTY: u32 = 0x002D_1400;
    let mut data = [0u8; 1024];
    unsafe {
        let drive = CreateFileW(wide(&format!("\\\\.\\{letter}:")).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if drive == INVALID_HANDLE_VALUE {
            return String::new();
        }
        let ok = DeviceIoControl(drive, QUERY_PROPERTY, [0u32; 3].as_ptr().cast(), 12, data.as_mut_ptr().cast(), 1024, &mut 0, null_mut());
        CloseHandle(drive);
        if ok == 0 {
            return String::new();
        }
    }
    let number = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let words = |at: usize| match number(at) as usize {
        0 => String::new(),
        from => String::from_utf8_lossy(data.get(from..).unwrap_or_default().split(|&b| b == 0).next().unwrap_or_default()).trim().to_owned(),
    };
    let bus = match number(28) {
        7 => "USB",
        11 => "SATA",
        17 => "NVMe",
        _ => "",
    };
    [words(12), words(16), bus.into()].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}
